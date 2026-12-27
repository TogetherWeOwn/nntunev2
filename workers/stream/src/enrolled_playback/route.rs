use std::{
    future::{poll_fn, Future},
    io,
    pin::{pin, Pin},
    task::{Context, Poll},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use nntune_core::{
    digest_geometry::DigestGeometry,
    digest_read_snapshot::DigestReadSnapshot,
    digest_readback::{ReadbackBody, ReadbackPin},
    original_source::SourceError,
};

use super::{EnrolledMedia, EnrolledPlayback, S3Get, S3GetReply};
use crate::{
    api_error::ApiError,
    delivered::DeliveredInterval,
    grant::{self, Grant},
    original_play::OriginalWriter,
    play_route::PlayRouteRequest,
    r2_play::Delivery,
    range::{self, RangeOutcome},
};

pub mod reuse;
#[cfg(target_arch = "wasm32")]
pub(crate) mod worker;

pub struct CatalogueMedia<'a> {
    pub reference: [u8; 16],
    pub pins: DigestReadSnapshot<'a>,
    pub media: EnrolledMedia<'a>,
}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait PrivateSource {
    type Body: ReadbackBody;

    async fn resolve(&self, grant: &Grant) -> Option<CatalogueMedia<'_>>;
    async fn lease_live(&self, grant: &Grant) -> bool;
    async fn lease_state(&self, grant: &Grant) -> Option<bool> {
        Some(self.lease_live(grant).await)
    }
    fn pipelined(&self) -> bool {
        false
    }
    async fn media(&self, request: S3Get<'_>) -> io::Result<S3GetReply<Self::Body>>;
    async fn page(
        &self,
        bucket: &str,
        pin: ReadbackPin<'_>,
        length: u32,
        until: SystemTime,
    ) -> io::Result<(String, Vec<u8>)>;
}

pub struct ResponseRange {
    pub status: u16,
    pub len: u64,
    pub content_range: Option<String>,
}

pub async fn serve<S: PrivateSource, W: OriginalWriter>(
    request: &PlayRouteRequest,
    secret: &[u8],
    source: Option<&S>,
    now: impl Fn() -> SystemTime,
    start: impl FnOnce(ResponseRange) -> Result<Option<W>, ApiError>,
    report: impl FnOnce(DeliveredInterval),
) -> Result<(), ApiError> {
    let now_unix = now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| ApiError::unauthorized())?;
    let verified = grant::verify_private(
        request.token.as_deref().unwrap_or(""),
        secret,
        now_unix.as_secs(),
    )
    .map_err(|_| ApiError::unauthorized())?;
    let range = async |_, _| Ok(request.range.clone());
    serve_verified(request, verified, source, now, range, start, report).await
}

pub fn catalogue_track_id(reference: [u8; 16]) -> String {
    let id = format!("{:032x}", u128::from_be_bytes(reference));
    format!(
        "{}-{}-{}-{}-{}",
        &id[..8],
        &id[8..12],
        &id[12..16],
        &id[16..20],
        &id[20..]
    )
}

async fn serve_verified<S: PrivateSource, W: OriginalWriter>(
    request: &PlayRouteRequest,
    (grant, digest): (Grant, String),
    source: Option<&S>,
    now: impl Fn() -> SystemTime,
    range: impl AsyncFnOnce(u64, [u8; 16]) -> Result<Option<String>, ApiError>,
    start: impl FnOnce(ResponseRange) -> Result<Option<W>, ApiError>,
    report: impl FnOnce(DeliveredInterval),
) -> Result<(), ApiError> {
    let unavailable = ApiError::upstream_unavailable;
    let cutoff = UNIX_EPOCH
        .checked_add(Duration::from_secs(grant.exp_unix))
        .ok_or_else(ApiError::unauthorized)?;
    if now() >= cutoff {
        return Err(ApiError::unauthorized());
    }
    if grant.track_id != request.track_id {
        return Err(ApiError::forbidden());
    }
    let source = source.ok_or_else(ApiError::not_found)?;
    let pipelined = source.pipelined();
    let CatalogueMedia {
        reference,
        mut pins,
        media,
    } = source
        .resolve(&grant)
        .await
        .ok_or_else(ApiError::not_found)?;
    pins.usable_until = pins.usable_until.min(cutoff);
    let until = pins.usable_until;
    let len = pins.plaintext_len;
    let resolved_digest: String = pins
        .plaintext_sha256
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    if reference != pins.reference_id
        || digest != resolved_digest
        || len == 0
        || now() >= until
        || (!pipelined && !source.lease_live(&grant).await)
    {
        return Err(ApiError::not_found());
    }
    let range = range(len, reference).await?;
    let locator = media.media.locator();
    let page_versions = pins.page_versions;
    let configuration = pins.provider_configuration;
    let map = u128::from_be_bytes(pins.map_id);
    let (outcome, play) =
        EnrolledPlayback::start(range.as_deref(), pins, media, now()).map_err(|_| unavailable())?;
    let (offset, size, status, content_range) = match outcome {
        RangeOutcome::Full => (0, len, 200, None),
        RangeOutcome::Partial(slice) => (
            slice.start,
            slice.len(),
            206,
            Some(range::content_range_value(slice, len)),
        ),
        RangeOutcome::Unsatisfiable => {
            if pipelined && !source.lease_live(&grant).await {
                return Err(ApiError::not_found());
            }
            start(ResponseRange {
                status: 416,
                len: 0,
                content_range: Some(format!("bytes */{len}")),
            })?;
            return Ok(());
        }
    };
    let geometry = DigestGeometry::new(len).ok_or_else(unavailable)?;
    let object = locator
        .key()
        .strip_prefix("media/")
        .ok_or_else(unavailable)?;
    let load_page = async |index: u32| {
        let version = &page_versions[index as usize];
        if matches!(version.as_str(), "" | "null")
            || version.len() > 1024
            || !version
                .bytes()
                .all(|byte| byte.is_ascii_graphic() && byte != b',')
        {
            return Err(unavailable());
        }
        let key = format!("media-digests/{object}/{map:032x}/{index:08x}");
        let size = geometry.page(index).ok_or_else(unavailable)?.encoded_len;
        let pin = ReadbackPin {
            configuration,
            object_key: &key,
            version: Some(version),
        };
        let (observed, bytes) = source
            .page(locator.bucket(), pin, size, until)
            .await
            .map_err(|_| unavailable())?;
        if &observed != version || bytes.len() != size as usize {
            return Err(unavailable());
        }
        Ok((index, observed, bytes))
    };
    let mut play = play.ok_or_else(unavailable)?;
    let first_page = if pipelined {
        play.first_page(now()).map_err(|_| unavailable())?
    } else {
        None
    };
    let open = async {
        play.open_s3(&now, async |get| source.media(get).await)
            .await
            .map_err(|_| unavailable())
    };
    let prefetch = async {
        match first_page {
            Some(index) => load_page(index).await.map(Some),
            None => Ok(None),
        }
    };
    let displaced = async |error: ApiError| {
        if pipelined && error.status != 404 && source.lease_state(&grant).await == Some(false) {
            ApiError::not_found()
        } else {
            error
        }
    };
    let early_check = async {
        Ok(if pipelined {
            Some(source.lease_live(&grant).await)
        } else {
            None
        })
    };
    let ((mut play, mut cached), mut early_live) =
        match try_join(try_join(open, prefetch), early_check).await {
            Ok(opened) => opened,
            Err(error) => return Err(displaced(error).await),
        };
    let mut start = Some(|| {
        start(ResponseRange {
            status,
            len: size,
            content_range,
        })
    });
    let mut writer: Option<W> = None;
    let mut delivery = Delivery::new(size, |served| {
        report(DeliveredInterval {
            user_id: grant.user_id.clone(),
            play_id: grant.play_id.clone().expect("v4 has a play id"),
            track_id: catalogue_track_id(reference),
            start: offset,
            end: offset + served,
            file_bytes: Some(len),
        })
    });
    let mut lease = pin!(None);
    let result = async {
        while let Some(index) = play.next_page(now()).map_err(|_| unavailable())? {
            let started = writer.is_some();
            if started && lease.is_none() {
                lease.set(Some(source.lease_live(&grant)));
            }
            let next = async {
                let open = async {
                    if cached
                        .as_ref()
                        .is_none_or(|(loaded, _, _)| *loaded != index)
                    {
                        cached = Some(load_page(index).await?);
                    }
                    let (_, version, page) = cached.as_ref().expect("selected page");
                    play.next((version, page), &now)
                        .await
                        .map_err(|_| unavailable())?
                        .ok_or_else(unavailable)
                };
                let part = open.await?;
                if !started {
                    let live = match early_live.take() {
                        Some(live) => live,
                        None => source.lease_live(&grant).await,
                    };
                    if !live {
                        return Err(ApiError::not_found());
                    }
                }
                if now() >= until {
                    return Err(unavailable());
                }
                Ok(part)
            };
            let part = {
                let mut next = pin!(next);
                poll_fn(|cx| {
                    if writer
                        .as_mut()
                        .is_some_and(|w| w.poll_cancel(cx).is_ready())
                    {
                        return Poll::Ready(Err(unavailable()));
                    }
                    if denied(lease.as_mut(), cx) {
                        return Poll::Ready(Err(ApiError::not_found()));
                    }
                    next.as_mut().poll(cx)
                })
                .await?
            };
            if let Some(start) = start.take() {
                writer = start()?;
            }
            let writer = writer.as_mut().ok_or_else(ApiError::internal_error)?;
            let mut remaining = part.as_slice();
            while !remaining.is_empty() {
                let accepted = poll_fn(|cx| {
                    if now() >= until || writer.poll_cancel(cx).is_ready() {
                        return Poll::Ready(Err(unavailable()));
                    }
                    if denied(lease.as_mut(), cx) {
                        return Poll::Ready(Err(ApiError::not_found()));
                    }
                    writer.poll_write(cx, remaining).map_err(|_| unavailable())
                })
                .await?;
                if accepted == 0 {
                    return Err(unavailable());
                }
                play.written(accepted).map_err(|_| unavailable())?;
                delivery.record(accepted);
                remaining = &remaining[accepted..];
            }
        }
        play.finish().map_err(|_| unavailable())?;
        let writer = writer.as_mut().ok_or_else(ApiError::internal_error)?;
        poll_fn(|cx| {
            if now() >= until || writer.poll_cancel(cx).is_ready() {
                return Poll::Ready(Err(SourceError::Cancelled));
            }
            writer.poll_close(cx)
        })
        .await
        .map_err(|_| unavailable())
    }
    .await;
    match (writer.as_mut(), result) {
        (_, Ok(())) => Ok(()),
        (Some(writer), Err(error)) => {
            writer.abort();
            Err(error)
        }
        (None, Err(error)) => Err(displaced(error).await),
    }
}

fn denied<F: Future<Output = bool>>(mut check: Pin<&mut Option<F>>, cx: &mut Context<'_>) -> bool {
    let answer = check.as_mut().as_pin_mut().map(|check| check.poll(cx));
    let Some(Poll::Ready(live)) = answer else {
        return false;
    };
    check.set(None);
    !live
}

async fn try_join<T, U, E>(
    a: impl Future<Output = Result<T, E>>,
    b: impl Future<Output = Result<U, E>>,
) -> Result<(T, U), E> {
    let (mut a, mut b) = (pin!(a), pin!(b));
    let (mut left, mut right) = (None, None);
    poll_fn(|cx| {
        if left.is_none() {
            if let Poll::Ready(value) = a.as_mut().poll(cx) {
                left = Some(value?);
            }
        }
        if right.is_none() {
            if let Poll::Ready(value) = b.as_mut().poll(cx) {
                right = Some(value?);
            }
        }
        match (left.take(), right.take()) {
            (Some(l), Some(r)) => Poll::Ready(Ok((l, r))),
            (l, r) => {
                left = l;
                right = r;
                Poll::Pending
            }
        }
    })
    .await
}
