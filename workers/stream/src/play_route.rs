use std::collections::HashMap;
use std::net::SocketAddr;
use std::task::{ready, Poll};

use serde::{Deserialize, Serialize};

use crate::api_error::ApiError;
use crate::cache::ContentCache;
use crate::delivered::{DeliveredInterval, DeliveredSink};
use crate::grant;
use crate::meter::Meter;
use crate::play::{self, PlayError, PlayInput, PlayStream, StreamPool};
use crate::r2_play::Delivery;

pub const TRACK_MANIFEST_SUFFIX: &str = "/manifest.json";

pub const PLAY_CONTENT_TYPE: &str = "audio/flac";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackManifest {
    pub segments: Vec<String>,
    pub segment_ranges: Option<Vec<(u64, u64)>>,
    pub cipher_key: u8,
}

impl TrackManifest {
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

pub trait ManifestStore {
    fn manifest(&self, track_id: &str) -> Option<TrackManifest>;
}

#[derive(Debug, Default, Clone)]
pub struct MemoryManifestStore {
    manifests: HashMap<String, TrackManifest>,
}

impl MemoryManifestStore {
    pub fn insert(&mut self, track_id: impl Into<String>, manifest: TrackManifest) {
        self.manifests.insert(track_id.into(), manifest);
    }
}

impl ManifestStore for MemoryManifestStore {
    fn manifest(&self, track_id: &str) -> Option<TrackManifest> {
        self.manifests.get(track_id).cloned()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayRouteRequest {
    pub track_id: String,
    pub token: Option<String>,
    pub range: Option<String>,
    pub trace_id: Option<String>,
}

pub fn bearer_token(header: Option<&str>) -> Option<&str> {
    let header = header?;
    let (scheme, token) = header.split_once(' ')?;
    if !scheme.eq_ignore_ascii_case("bearer")
        || token.is_empty()
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return None;
    }
    Some(token)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlayRouteRefusal {
    pub status: u16,
    pub api_error: ApiError,
    pub retry_after: Option<String>,
    pub content_range: Option<String>,
}

impl From<&PlayError> for PlayRouteRefusal {
    fn from(error: &PlayError) -> Self {
        Self {
            retry_after: error.retry_after_header(),
            ..Self::from(error.api_error())
        }
    }
}

impl From<ApiError> for PlayRouteRefusal {
    fn from(api_error: ApiError) -> Self {
        Self {
            status: api_error.status,
            api_error,
            retry_after: None,
            content_range: None,
        }
    }
}

pub struct PlayRouteServe {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body_len: u64,
    pub needs_revalidate: bool,
    pub play: RoutePlay,
}

pub enum PlayRouteOutcome {
    Serve(PlayRouteServe),
    Refuse(PlayRouteRefusal),
}

pub struct RoutePlay {
    stream: PlayStream,
    user_id: String,
    play_id: String,
    track_id: String,
}

impl Iterator for RoutePlay {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        self.stream.next()
    }
}

impl RoutePlay {
    pub fn served_bytes(&self) -> u64 {
        self.stream.served_bytes()
    }

    pub fn error(&self) -> Option<&PlayError> {
        self.stream.error()
    }

    fn interval(&self) -> Option<DeliveredInterval> {
        let (start, end) = self.stream.delivered_span();
        if end <= start {
            return None;
        }
        Some(DeliveredInterval {
            user_id: self.user_id.clone(),
            play_id: self.play_id.clone(),
            track_id: self.track_id.clone(),
            start,
            end,
            file_bytes: None,
        })
    }

    pub fn finish(
        self,
        pool: &mut StreamPool,
        cache: &mut ContentCache,
        meter: &mut dyn Meter,
        sink: &mut dyn DeliveredSink,
    ) -> Result<(), PlayError> {
        let interval = self.interval();
        let result = self.stream.finalize(pool, cache, meter);
        if let Some(interval) = interval {
            sink.delivered(interval);
        }
        result
    }

    pub fn abort(self, pool: &mut StreamPool, sink: &mut dyn DeliveredSink) {
        let interval = self.interval();
        self.stream.abort(pool);
        if let Some(interval) = interval {
            sink.delivered(interval);
        }
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "public play route entrypoint accepts explicit runtime dependencies for deterministic tests"
)]
pub fn serve_play(
    pool: &mut StreamPool,
    cache: &mut ContentCache,
    meter: &mut dyn Meter,
    secret: &[u8],
    manifests: &dyn ManifestStore,
    server_addr: SocketAddr,
    now_unix: u64,
    request: &PlayRouteRequest,
) -> PlayRouteOutcome {
    let token = request.token.as_deref().unwrap_or("");
    let mut play_id: Option<String> = None;
    let mut user_id: Option<String> = None;
    let mut authorized = false;
    if let Ok(grant) = grant::verify(token, secret, now_unix) {
        match grant.play_id {
            Some(id) => {
                authorized = grant.track_id == request.track_id;
                play_id = Some(id);
                user_id = Some(grant.user_id);
            }
            None => {
                return PlayRouteOutcome::Refuse(ApiError::unauthorized().into());
            }
        }
    }

    let manifest = if authorized {
        manifests.manifest(&request.track_id)
    } else {
        None
    };
    let (segments, segment_ranges, cipher_key) = match &manifest {
        Some(manifest) => (
            manifest.segments.clone(),
            manifest.segment_ranges.clone(),
            manifest.cipher_key,
        ),
        None => (Vec::new(), None, 0),
    };
    let input = PlayInput {
        token,
        track_id: &request.track_id,
        range: request.range.as_deref(),
        server_addr,
        segments: &segments,
        segment_ranges: segment_ranges.as_deref(),
        cipher_key,
        now_unix,
        up_next: None,
        trace_id: request.trace_id.as_deref(),
    };
    match play::play(pool, cache, meter, secret, &input) {
        Ok(response) => {
            let (play_id, user_id) = match (play_id, user_id) {
                (Some(play_id), Some(user_id)) => (play_id, user_id),
                _ => unreachable!("play authorized a grant the route could not verify"),
            };
            let mut headers = vec![
                ("content-type".to_string(), PLAY_CONTENT_TYPE.to_string()),
                ("accept-ranges".to_string(), "bytes".to_string()),
                ("content-length".to_string(), response.body_len.to_string()),
            ];
            if let Some(content_range) = &response.content_range {
                headers.push(("content-range".to_string(), content_range.clone()));
            }
            headers.extend(response.cache_headers());
            PlayRouteOutcome::Serve(PlayRouteServe {
                status: response.status,
                headers,
                body_len: response.body_len,
                needs_revalidate: response.needs_revalidate,
                play: RoutePlay {
                    stream: response.stream,
                    user_id,
                    play_id,
                    track_id: request.track_id.clone(),
                },
            })
        }
        Err(error) => {
            if manifest.is_none() && matches!(error, PlayError::InvalidSegment(_)) {
                return PlayRouteOutcome::Refuse(ApiError::not_found().into());
            }
            PlayRouteOutcome::Refuse(PlayRouteRefusal::from(&error))
        }
    }
}

pub struct MeteredBody<S, F: FnOnce(u64)> {
    reader: Option<S>,
    remaining: u64,
    delivery: Delivery<F>,
}

impl<S, F: FnOnce(u64)> MeteredBody<S, F> {
    pub fn new(reader: S, expected: u64, report: F) -> Self {
        Self {
            reader: Some(reader),
            remaining: expected,
            delivery: Delivery::new(expected, report),
        }
    }

    pub fn poll_chunk<E>(
        &mut self,
        poll: impl FnOnce(&mut S) -> Poll<Option<Result<Vec<u8>, E>>>,
        length_error: impl FnOnce() -> E,
    ) -> Poll<Option<Result<Vec<u8>, E>>> {
        let Some(reader) = self.reader.as_mut() else {
            return Poll::Ready(None);
        };
        let outcome = match ready!(poll(reader)) {
            Some(Ok(chunk)) if chunk.len() as u64 <= self.remaining => {
                self.remaining -= chunk.len() as u64;
                self.delivery.record(chunk.len());
                return Poll::Ready(Some(Ok(chunk)));
            }
            Some(Err(error)) => Some(Err(error)),
            None if self.remaining == 0 => None,
            _ => Some(Err(length_error())),
        };
        self.reader = None;
        Poll::Ready(outcome)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bearer_token_accepts_only_the_bearer_scheme() {
        assert_eq!(bearer_token(Some("Bearer v2.a.b")), Some("v2.a.b"));
        assert_eq!(bearer_token(Some("bearer v2.a.b")), Some("v2.a.b"));
        assert_eq!(bearer_token(Some("BEARER v2.a.b")), Some("v2.a.b"));
        for bad in [
            None,
            Some(""),
            Some("Bearer"),
            Some("Bearer "),
            Some("Basic v2.a.b"),
            Some("v2.a.b"),
            Some("Bearer two tokens"),
        ] {
            assert_eq!(bearer_token(bad), None, "{bad:?}");
        }
    }
}
