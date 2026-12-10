//! Private playback for the stream route, with an injected committed source.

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

#[cfg(target_arch = "wasm32")]
pub(crate) mod worker;

pub struct CatalogueMedia<'a> {
    /// The reference from the member's catalogue, independent of the snapshot.
    pub reference: [u8; 16],
    pub pins: DigestReadSnapshot<'a>,
    pub media: EnrolledMedia<'a>,
}

/// Resolve the exact signed member, track, play and epoch. Confirm the
/// protected read commit and independently resolve the manifest, envelope
/// and configured bucket. GET operations use read-only credentials and the
/// exact version, with strict HTTP framing, no redirects or decoding, and
/// cancellation on drop or at the supplied deadline.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait PrivateSource {
    type Body: ReadbackBody;

    async fn resolve(&self, grant: &Grant) -> Option<CatalogueMedia<'_>>;
    async fn lease_live(&self, grant: &Grant) -> bool;
    /// `Some(false)` only for an authoritative lease denial; `None` when the
    /// lease could not be checked.
    async fn lease_state(&self, grant: &Grant) -> Option<bool> {
        Some(self.lease_live(grant).await)
    }
    /// Overlap independent round trips before the first byte: the first
    /// sidecar page and the first byte's one lease check with the media GET.
    /// That check is sent after resolve and the response waits for it, so its
    /// answer can be one storage read old when the first byte goes out.
    fn pipelined(&self) -> bool {
        false
    }
    async fn media(&self, request: S3Get<'_>) -> io::Result<S3GetReply<Self::Body>>;
    /// Return the observed version and exactly `length` bytes from a 200 with
    /// unambiguous Content-Length, no Content-Range and no Content-Encoding.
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

/// Render errors before `start` at the HTTP boundary. For a 416, the start
/// callback renders the refusal and returns no writer. The caller cancels
/// this future on expiry or disconnect and its writer aborts on drop.
/// Only the sink-acknowledged prefix is reported, including on drop.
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

/// The catalogue reference as the uuid the meter keys a track by.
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

/// The Worker verifies the bearer before setting up request cancellation.
/// Check the clock again when the pump starts without redoing the signature.
/// `range` picks the `Range` to serve once the plaintext length and the
/// catalogue reference are known; the play route passes the request's own.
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
            // A 416 discloses the length, so confirm the lease after resolve.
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
    // Pipelined mode reads storage before any lease answer. Until the response
    // starts, a failure under an authoritatively denied lease answers 404 as
    // the serial path would; an unavailable recheck keeps the original error.
    let displaced = async |error: ApiError| {
        if pipelined && error.status != 404 && source.lease_state(&grant).await == Some(false) {
            ApiError::not_found()
        } else {
            error
        }
    };
    // Serial mode leaves this to the first part, after its read.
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
        // The signed URL can name a recording MBID. Settlement uses the
        // verified publication reference, which also keys the privacy mark.
        report(DeliveredInterval {
            user_id: grant.user_id.clone(),
            play_id: grant.play_id.clone().expect("v4 has a play id"),
            track_id: catalogue_track_id(reference),
            start: offset,
            end: offset + served,
            file_bytes: Some(len),
        })
    });
    // A check per chunk, awaited, caps throughput at one chunk per round trip.
    // Once headers are out, one check at a time runs alongside delivery.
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
                    // A cancelled response must wake the pump even while a
                    // read is its only outstanding operation.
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
                    // A check left unpolled behind a blocked write would pass
                    // its request deadline and read as denied.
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

/// Poll the in-flight lease check, if any, and clear it once it answers.
fn denied<F: Future<Output = bool>>(mut check: Pin<&mut Option<F>>, cx: &mut Context<'_>) -> bool {
    let answer = check.as_mut().as_pin_mut().map(|check| check.poll(cx));
    let Some(Poll::Ready(live)) = answer else {
        return false;
    };
    check.set(None);
    !live
}

/// Poll both futures on the same task. Return the first error at once and
/// drop the other future, which cancels its pending I/O.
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
        if left.is_some() && right.is_some() {
            return Poll::Ready(Ok((left.take().unwrap(), right.take().unwrap())));
        }
        Poll::Pending
    })
    .await
}
