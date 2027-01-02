use std::{ops::Range, time::SystemTime};

use nntune_core::{
    digest_readback::ReadbackBody,
    media::HEADER_SIZE,
    s3_locator::{S3Binding, S3Locator},
};

use super::{EnrolledPlayback, OpenPart, PlaybackError, S3RangeResponse, S3RangeResponseError};
use crate::s3_range_response::{
    read_exact, require_eof, valid_version, validate_s3_range_metadata,
};

pub struct S3Get<'a> {
    pub configuration: [u8; 16],
    pub locator: &'a S3Locator,
    pub range: Range<u64>,
    pub sealed_len: u64,
    pub usable_until: SystemTime,
}

pub struct S3GetReply<B> {
    pub status: u16,
    pub version: Option<String>,
    pub content_range: Option<String>,
    pub content_length: Option<u64>,
    pub has_content_encoding: bool,
    pub body: B,
}

impl From<S3RangeResponseError> for PlaybackError {
    fn from(error: S3RangeResponseError) -> Self {
        Self::Response(error)
    }
}

pub struct S3EnrolledPlayback<'a, B> {
    play: EnrolledPlayback<'a>,
    body: Option<B>,
}

impl<'a> EnrolledPlayback<'a> {
    pub fn first_page(&mut self, now: SystemTime) -> Result<Option<u32>, PlaybackError> {
        Ok(self.next_chunk(now)?.map(|chunk| chunk.selection.page))
    }

    pub async fn open_s3<B: ReadbackBody>(
        mut self,
        mut now: impl FnMut() -> SystemTime,
        get: impl AsyncFnOnce(S3Get<'_>) -> std::io::Result<S3GetReply<B>>,
    ) -> Result<S3EnrolledPlayback<'a, B>, PlaybackError> {
        let first = self.next_chunk(now())?.ok_or(PlaybackError::Stopped)?;
        let end = self
            .plan
            .ciphertext_span()
            .ok_or(PlaybackError::Binding)?
            .end;
        let start = if first.selection.index == 0 {
            0
        } else {
            first.ciphertext.start
        };
        let range = start..end;
        let locator = self.locator;
        if !valid_version(self.pins.media_version) {
            return Err(PlaybackError::Binding);
        }
        let reply = get(S3Get {
            configuration: self.pins.provider_configuration,
            locator,
            range: range.clone(),
            sealed_len: self.plan.sealed_len(),
            usable_until: self.pins.usable_until,
        })
        .await;
        if now() >= self.pins.usable_until {
            return Err(PlaybackError::Expired);
        }
        let reply = reply.map_err(|_| S3RangeResponseError::Body)?;
        if reply.has_content_encoding {
            return Err(PlaybackError::Binding);
        }
        let binding = reply
            .version
            .map(|pin| S3Binding::from_pin(locator.bucket(), pin));
        validate_s3_range_metadata(
            self.plan.sealed_len(),
            range,
            locator.binding(),
            S3RangeResponse {
                status: reply.status,
                content_range: reply.content_range.as_deref(),
                content_length: reply.content_length,
                binding: binding.as_ref(),
            },
        )?;
        Ok(S3EnrolledPlayback {
            play: self,
            body: Some(reply.body),
        })
    }
}

impl<B: ReadbackBody> S3EnrolledPlayback<'_, B> {
    pub fn next_page(&mut self, now: SystemTime) -> Result<Option<u32>, PlaybackError> {
        Ok(self.play.next_chunk(now)?.map(|chunk| chunk.selection.page))
    }

    pub async fn next(
        &mut self,
        page: (&str, &[u8]),
        mut now: impl FnMut() -> SystemTime,
    ) -> Result<Option<OpenPart>, PlaybackError> {
        let Some(chunk) = self.play.next_chunk(now())? else {
            return Ok(None);
        };
        let reader = self.play.reader.take().ok_or(PlaybackError::Stopped)?;
        let mut body = self.body.take().ok_or(PlaybackError::Stopped)?;
        let index = chunk.selection.index;
        if !self.play.matches_page(chunk.selection.page, page.0) {
            return Err(PlaybackError::Binding);
        }
        let until = self.play.pins.usable_until;
        let mut live = || now() < until;
        let header = if index == 0 {
            Some(read_exact(&mut body, HEADER_SIZE as usize, &mut live).await?)
        } else {
            None
        };
        let len = (chunk.ciphertext.end - chunk.ciphertext.start) as usize;
        let sealed = read_exact(&mut body, len, &mut live).await?;
        let last = self.play.plan.chunks().is_some_and(|(_, end)| index == end);
        if last {
            require_eof(&mut body, &mut live).await?;
        }
        let part = self
            .play
            .open_part(reader, index, page.1, sealed, header.as_deref(), now)?;
        self.body = (!last).then_some(body);
        Ok(Some(part))
    }

    pub fn written(&mut self, bytes: usize) -> Result<(), PlaybackError> {
        self.play.written(bytes)
    }

    pub fn served_bytes(&self) -> u64 {
        self.play.served_bytes()
    }

    pub fn finish(self) -> Result<(), PlaybackError> {
        self.play.finish()
    }
}

/// The SigV4 canonical request and signed header names for a storage GET. A content-addressed R2 read
/// also sends and signs `If-Match`, so storage refuses an object whose tag changed.
#[cfg(any(target_arch = "wasm32", test))]
pub(crate) fn canonical_get(
    host: &str,
    path: &str,
    query: &str,
    if_match: Option<&str>,
    range: Option<&str>,
    payload: &str,
    date: &str,
) -> (String, String) {
    use std::fmt::Write as _;
    let mut canonical = format!("GET\n{path}\n{query}\nhost:{host}\n");
    let mut signed = String::from("host");
    for (name, value) in [("if-match", if_match), ("range", range)] {
        if let Some(value) = value {
            let _ = writeln!(canonical, "{name}:{value}");
            signed.push(';');
            signed.push_str(name);
        }
    }
    signed.push_str(";x-amz-content-sha256;x-amz-date");
    let _ = write!(
        canonical,
        "x-amz-content-sha256:{payload}\nx-amz-date:{date}\n\n{signed}\n{payload}"
    );
    (canonical, signed)
}

#[cfg(test)]
mod tests {
    use super::canonical_get;
    use nntune_core::{
        s3_kofra::KofraPin, s3_locator::S3Binding, s3_r2_preview::R2PreviewPin,
        s3_storage_prefix::PREVIEW_BUCKET,
    };

    const HOST: &str = "account.r2.cloudflarestorage.com";
    const EMPTY: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
    const DATE: &str = "20261215T000000Z";
    const ETAG: &str = "\"abc-2\"";

    #[test]
    fn versioned_and_kofra_reads_sign_exactly_what_they_did() {
        let address = "a".repeat(64);
        let kofra = S3Binding::from_pin(
            "nntune-prod",
            KofraPin::encode(&address, ETAG, None).unwrap(),
        );
        let versioned = S3Binding::from_pin("nntunev2-private", "v1".into());
        for binding in [kofra, versioned] {
            assert_eq!(binding.if_match(), None);
            assert_eq!(
                canonical_get(HOST, "/b/k", "versionId=v1", binding.if_match(), Some("bytes=0-9"), EMPTY, DATE),
                (
                    format!("GET\n/b/k\nversionId=v1\nhost:{HOST}\nrange:bytes=0-9\nx-amz-content-sha256:{EMPTY}\nx-amz-date:{DATE}\n\nhost;range;x-amz-content-sha256;x-amz-date\n{EMPTY}"),
                    "host;range;x-amz-content-sha256;x-amz-date".into()
                )
            );
            assert_eq!(
                canonical_get(HOST, "/b/k", "", binding.if_match(), None, EMPTY, DATE).1,
                "host;x-amz-content-sha256;x-amz-date"
            );
        }
    }

    #[test]
    fn r2_preview_reads_and_seeks_are_conditional_on_the_pinned_tag() {
        let pin = R2PreviewPin::encode(&"a".repeat(64), ETAG, None).unwrap();
        let binding = S3Binding::from_pin(PREVIEW_BUCKET, pin);
        for range in [None, Some("bytes=0-65535"), Some("bytes=1048576-1114111")] {
            let (canonical, signed) =
                canonical_get(HOST, "/b/pr7/k", "", binding.if_match(), range, EMPTY, DATE);
            assert!(canonical.contains(&format!("\nif-match:{ETAG}\n")));
            assert!(signed.starts_with("host;if-match;"));
            assert_eq!(signed.contains(";range;"), range.is_some());
        }
    }
}
