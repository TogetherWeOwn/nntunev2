use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use nntune_core::pinned_transport::TransportRejection;

use crate::api_error::ApiError;
use crate::cache::{CacheServe, CacheStatus, ContentCache, MultipartUpload};
use crate::grant::{self, GrantError};
use crate::meter::{stream_seconds_for_bytes, Meter, MeterEvent, MeterKind};
use crate::nntp::{NntpClient, NntpDeadline, NntpError, UpstreamTimeouts};
use crate::observability::{CacheObserveEvent, CacheStatus as ObserveStatus};
use crate::pool::{Lane, Lease, OrphanedPlay, Pool, PoolError};
use crate::prefetch::should_prefetch;
use crate::range::{self, RangeOutcome};
use crate::yenc::{self, Decoded, YencError};

const CHUNK: usize = 16 * 1024;

pub const PROVIDER_AUTH_EXPIRED_CODE: &str = "provider_auth_expired";

#[derive(Debug, PartialEq, Eq)]
pub enum PlayError {
    Unauthorized(GrantError),
    WrongTrack,
    RangeUnsatisfiable,
    PoolExhausted,
    ProviderAuthExpired,
    PoolQuarantined { retry_after_ms: u64 },
    ArticleMissing(String),
    InvalidSegment(String),
    Upstream(String),
    ArticleTooLarge(String),
    TransportPortNotAllowed(u16),
    Decode(YencError),
}

impl PlayError {
    pub fn api_error(&self) -> ApiError {
        match self {
            PlayError::Unauthorized(_) => ApiError::unauthorized(),
            PlayError::ProviderAuthExpired => ApiError::provider_auth_expired(),
            PlayError::WrongTrack => ApiError::forbidden(),
            PlayError::RangeUnsatisfiable => ApiError::range_not_satisfiable(),
            PlayError::PoolExhausted => ApiError::rate_limited(),
            PlayError::PoolQuarantined { .. } => ApiError::upstream_circuit_open(),
            PlayError::ArticleMissing(_) => ApiError::not_found(),
            PlayError::InvalidSegment(_) => ApiError::invalid_request(),
            PlayError::Upstream(_) => ApiError::upstream_unavailable(),
            PlayError::TransportPortNotAllowed(_) => ApiError::transport_port_not_allowed(),
            PlayError::ArticleTooLarge(_) | PlayError::Decode(_) => ApiError::corrupt_content(),
        }
    }

    pub fn pool_error_code(&self) -> Option<&'static str> {
        match self {
            PlayError::PoolQuarantined { .. } => Some("POOL_QUARANTINED"),
            PlayError::PoolExhausted => Some("POOL_EXHAUSTED"),
            _ => None,
        }
    }

    pub fn http_status(&self) -> u16 {
        match self {
            PlayError::Unauthorized(_) | PlayError::ProviderAuthExpired => 401,
            PlayError::WrongTrack => 403,
            PlayError::RangeUnsatisfiable => 416,
            PlayError::PoolExhausted => 429,
            PlayError::PoolQuarantined { .. } => 503,
            PlayError::ArticleMissing(_) => 404,
            PlayError::InvalidSegment(_) => 400,
            PlayError::Upstream(_)
            | PlayError::ArticleTooLarge(_)
            | PlayError::TransportPortNotAllowed(_)
            | PlayError::Decode(_) => 502,
        }
    }

    pub fn retry_after_header(&self) -> Option<String> {
        match self {
            PlayError::PoolQuarantined { retry_after_ms } => {
                Some(retry_after_secs(*retry_after_ms).to_string())
            }
            _ => None,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            PlayError::ProviderAuthExpired => PROVIDER_AUTH_EXPIRED_CODE,
            PlayError::TransportPortNotAllowed(port) => {
                TransportRejection::PortNotAllowed(*port).code()
            }
            _ => "request_failed",
        }
    }
}

fn retry_after_secs(retry_after_ms: u64) -> u64 {
    retry_after_ms.div_ceil(1000)
}
pub struct PlayInput<'a> {
    pub token: &'a str,
    pub track_id: &'a str,
    pub range: Option<&'a str>,
    pub server_addr: SocketAddr,
    pub segments: &'a [String],
    pub segment_ranges: Option<&'a [(u64, u64)]>,
    pub cipher_key: u8,
    pub now_unix: u64,
    pub up_next: Option<&'a str>,
    pub trace_id: Option<&'a str>,
}

pub struct PlayResponse {
    pub status: u16,
    pub content_range: Option<String>,
    pub body_len: u64,
    pub cache_hit: bool,
    pub cache_status: CacheStatus,
    pub age_secs: u64,
    pub needs_revalidate: bool,
    pub stream: PlayStream,
    pub trace_id: Option<String>,
}

impl PlayResponse {
    pub fn cache_headers(&self) -> [(String, String); 2] {
        [
            (
                "Cache-Status".to_string(),
                self.cache_status.header_value().to_string(),
            ),
            ("Age".to_string(), self.age_secs.to_string()),
        ]
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Conn {
    KeepWarm,
    Drop,
    ProviderFailure,
}

type Failure = (PlayError, Conn);

pub type StreamPool = Pool<NntpClient>;

pub struct PlayStream {
    user_id: String,
    track_id: String,
    observe_status: ObserveStatus,
    pos: u64,
    end: u64,
    served: u64,
    trace_id: Option<String>,
    source: Option<Source>,
    orphans: Arc<Mutex<Vec<OrphanedPlay>>>,
}

impl Drop for PlayStream {
    fn drop(&mut self) {
        if self.source.take().is_some() && self.served > 0 {
            if let Ok(mut orphaned) = self.orphans.lock() {
                orphaned.push(OrphanedPlay {
                    user_id: self.user_id.clone(),
                    track_id: self.track_id.clone(),
                    bytes: self.served,
                    trace_id: self.trace_id.clone(),
                });
            }
        }
    }
}

enum Source {
    Cached(Arc<[u8]>),
    Live(Box<Live>),
}

struct Live {
    client: NntpClient,
    lease: Lease,
    segments: Vec<String>,
    next_seg: usize,
    seg_done: Vec<bool>,
    seg_placed: Vec<Option<(u64, u64)>>,
    cipher_key: u8,
    started_at: u64,
    total: u64,
    prefetched: Option<(usize, Decoded)>,
    buf: Arc<[u8]>,
    buf_start: u64,
    pending: BTreeMap<usize, Arc<[u8]>>,
    staged_seg: usize,
    staged_bytes: u64,
    upload: MultipartUpload,
    failed: Option<Failure>,
    provider_error_epoch: Arc<AtomicU64>,
    last_success_epoch: Option<u64>,
}

pub struct ObservedPlayAttempt {
    pub result: Result<PlayResponse, PlayError>,
    pub error_event: Option<CacheObserveEvent>,
}

pub fn play(
    pool: &mut StreamPool,
    cache: &mut ContentCache,
    meter: &mut dyn Meter,
    secret: &[u8],
    input: &PlayInput<'_>,
) -> Result<PlayResponse, PlayError> {
    play_with_timeouts(
        pool,
        cache,
        meter,
        secret,
        input,
        UpstreamTimeouts::default(),
    )
}

pub fn play_with_timeouts(
    pool: &mut StreamPool,
    cache: &mut ContentCache,
    meter: &mut dyn Meter,
    secret: &[u8],
    input: &PlayInput<'_>,
    timeouts: UpstreamTimeouts,
) -> Result<PlayResponse, PlayError> {
    let user = authorized_user(secret, input, meter)?;
    play_authorized(pool, cache, meter, input, &user, timeouts)
}

pub fn play_with_observe_event(
    pool: &mut StreamPool,
    cache: &mut ContentCache,
    meter: &mut dyn Meter,
    secret: &[u8],
    input: &PlayInput<'_>,
    request_id: impl Into<String>,
) -> ObservedPlayAttempt {
    let request_id = request_id.into();
    let user = match authorized_user(secret, input, meter) {
        Ok(user) => user,
        Err(error) => {
            return ObservedPlayAttempt {
                result: Err(error),
                error_event: None,
            }
        }
    };
    let result = play_authorized(
        pool,
        cache,
        meter,
        input,
        &user,
        UpstreamTimeouts::default(),
    );
    let error_event = result.as_ref().err().and_then(|error| {
        error.pool_error_code().map(|_| {
            CacheObserveEvent::from_play(request_id, &user, ObserveStatus::Miss, 0, 0, Some(error))
        })
    });
    ObservedPlayAttempt {
        result,
        error_event,
    }
}

fn authorized_user(
    secret: &[u8],
    input: &PlayInput<'_>,
    meter: &mut dyn Meter,
) -> Result<String, PlayError> {
    let grant = match grant::verify_with_user(input.token, secret, input.now_unix) {
        Ok(grant) => grant,
        Err((err, signed_user)) => {
            let kind = match err {
                GrantError::Expired => Some(MeterKind::GrantRejectedExpired),
                GrantError::TtlTooLong => Some(MeterKind::GrantRejectedExcessiveExpiry),
                GrantError::Malformed | GrantError::BadSignature => None,
            };
            if let Some(kind) = kind {
                meter.emit(ev(
                    kind,
                    signed_user.as_deref().unwrap_or_default(),
                    input.track_id,
                    0,
                ));
            }
            return Err(PlayError::Unauthorized(err));
        }
    };
    if grant.track_id != input.track_id {
        meter.emit(ev(
            MeterKind::GrantRejectedWrongTrack,
            &grant.user_id,
            input.track_id,
            0,
        ));
        return Err(PlayError::WrongTrack);
    }
    Ok(grant.user_id)
}

fn play_authorized(
    pool: &mut StreamPool,
    cache: &mut ContentCache,
    meter: &mut dyn Meter,
    input: &PlayInput<'_>,
    user: &str,
    timeouts: UpstreamTimeouts,
) -> Result<PlayResponse, PlayError> {
    let trace_id = crate::trace::normalize_trace_id(input.trace_id);
    flush_orphaned(pool, meter);
    meter.emit(ev(MeterKind::PlayStart, user, input.track_id, 0));

    if let Some((full, serve)) = cache.get_track_at(input.track_id, input.now_unix) {
        meter.emit(ev(MeterKind::CacheHit, user, input.track_id, 0));
        let window = resolve_range(full.len() as u64, input.range)?;
        let needs_revalidate =
            serve.needs_revalidate() && cache.try_begin_revalidate(input.track_id, input.now_unix);
        return Ok(respond(
            window,
            true,
            Some(serve),
            needs_revalidate,
            user,
            input.track_id,
            Source::Cached(full),
            pool.orphan_sink(),
            trace_id,
        ));
    }

    meter.emit(ev(MeterKind::CacheMiss, user, input.track_id, 0));
    if input.segments.is_empty() {
        return Err(PlayError::InvalidSegment("track has no segments".into()));
    }
    if let Some(bad) = input
        .segments
        .iter()
        .find(|s| !nntune_core::segment_identity::valid_segment_id(s))
    {
        return Err(PlayError::InvalidSegment(bad.clone()));
    }
    let mut ranges = valid_ranges(input.segment_ranges, input.segments.len());
    let mut first_seg = 0;
    if let Some(r) = ranges {
        match resolve_range(r[r.len() - 1].1, input.range) {
            Ok((_, _, start, _)) => first_seg = covering_segment(r, start),
            Err(_) => ranges = None,
        }
    }
    let lease = pool.try_acquire(Lane::Playback).map_err(|e| match e {
        PoolError::Quarantined { retry_after_ms } => PlayError::PoolQuarantined { retry_after_ms },
        PoolError::Exhausted => PlayError::PoolExhausted,
    })?;

    let (mut client, mut first, redialed) = match open_and_fetch(pool, input, first_seg, timeouts) {
        Ok(result) => result,
        Err((client, failure)) => {
            return Err(settle(
                pool,
                meter,
                lease,
                client,
                failure,
                user,
                input.track_id,
            ))
        }
    };
    let mut prefetched: Option<(usize, Decoded)> = None;
    if let Some(r) = ranges {
        let agrees = first.file_size == r[r.len() - 1].1
            && first.offset == r[first_seg].0
            && first.data.len() as u64 == r[first_seg].1 - r[first_seg].0;
        if !agrees && first_seg != 0 {
            match fetch_segment(&mut client, &input.segments[0]) {
                Ok(decoded) => {
                    first = decoded;
                    first_seg = 0;
                }
                Err(SegmentError::Nntp(e)) => {
                    let failure = nntp_failure(e, &input.segments[0]);
                    let keep = if failure.1 == Conn::KeepWarm {
                        Some(client)
                    } else {
                        None
                    };
                    return Err(settle(
                        pool,
                        meter,
                        lease,
                        keep,
                        failure,
                        user,
                        input.track_id,
                    ));
                }
                Err(SegmentError::Decode(e)) => {
                    return Err(settle(
                        pool,
                        meter,
                        lease,
                        Some(client),
                        (PlayError::Decode(e), Conn::KeepWarm),
                        user,
                        input.track_id,
                    ));
                }
            }
        } else if !agrees && first_seg == 0 && input.segments.len() > 1 {
            match fetch_segment(&mut client, &input.segments[0]) {
                Ok(decoded) => {
                    first = decoded;
                }
                Err(SegmentError::Nntp(e)) => {
                    let failure = nntp_failure(e, &input.segments[0]);
                    let keep = if failure.1 == Conn::KeepWarm {
                        Some(client)
                    } else {
                        None
                    };
                    return Err(settle(
                        pool,
                        meter,
                        lease,
                        keep,
                        failure,
                        user,
                        input.track_id,
                    ));
                }
                Err(SegmentError::Decode(e)) => {
                    return Err(settle(
                        pool,
                        meter,
                        lease,
                        Some(client),
                        (PlayError::Decode(e), Conn::KeepWarm),
                        user,
                        input.track_id,
                    ));
                }
            }
            let ranges_total = r[r.len() - 1].1;
            match fetch_segment(&mut client, &input.segments[1]) {
                Ok(second) => {
                    let first_size = first.file_size;
                    if second.file_size == ranges_total && first_size != ranges_total {
                        first.file_size = ranges_total;
                    }
                    if second.file_size == ranges_total || second.file_size == first_size {
                        prefetched = Some((1, second));
                    }
                }
                Err(SegmentError::Nntp(e)) => {
                    let failure = nntp_failure(e, &input.segments[1]);
                    if failure.1 != Conn::KeepWarm {
                        return Err(settle(
                            pool,
                            meter,
                            lease,
                            None,
                            failure,
                            user,
                            input.track_id,
                        ));
                    }
                }
                Err(SegmentError::Decode(_)) => {}
            }
            first_seg = 0;
        }
    }
    if redialed {
        meter.emit(ev_pool(
            MeterKind::WarmRedial,
            user,
            input.track_id,
            lease.lane,
            0,
        ));
    }
    if pool.record_probe_success_for(lease.id) {
        meter.emit(ev_pool(
            MeterKind::QuarantineExited,
            user,
            input.track_id,
            lease.lane,
            0,
        ));
    }
    let mut live = Live {
        client,
        lease,
        segments: input.segments.to_vec(),
        seg_placed: vec![None; input.segments.len()],
        next_seg: first_seg,
        seg_done: vec![false; input.segments.len()],
        cipher_key: input.cipher_key,
        started_at: input.now_unix,
        total: first.file_size,
        prefetched,
        buf: Arc::from([]),
        buf_start: 0,
        pending: BTreeMap::new(),
        staged_seg: 0,
        staged_bytes: 0,
        upload: MultipartUpload::begin(input.track_id),
        failed: None,
        provider_error_epoch: pool.provider_error_epoch_source(),
        last_success_epoch: Some(pool.provider_error_epoch()),
    };
    if let Err(failure) = live.ingest(first_seg, first) {
        return Err(live.settle(pool, meter, Some(failure), user, input.track_id));
    }
    live.next_seg = first_seg + 1;
    let window = match resolve_range(live.total, input.range) {
        Ok(window) => window,
        Err(e) => {
            pool.release(live.lease, Some(live.client));
            return Err(e);
        }
    };
    if let Some(next) = input.up_next {
        if should_prefetch(pool) {
            meter.emit(ev(MeterKind::PrefetchEnqueued, user, next, 0));
        }
    }
    Ok(respond(
        window,
        false,
        None,
        false,
        user,
        input.track_id,
        Source::Live(Box::new(live)),
        pool.orphan_sink(),
        trace_id,
    ))
}

fn valid_ranges(ranges: Option<&[(u64, u64)]>, segments: usize) -> Option<&[(u64, u64)]> {
    let ranges = ranges?;
    if ranges.len() != segments || ranges.first().map(|r| r.0) != Some(0) {
        return None;
    }
    if ranges.iter().any(|(start, end)| end <= start) || ranges.windows(2).any(|w| w[0].1 != w[1].0)
    {
        return None;
    }
    Some(ranges)
}

fn covering_segment(ranges: &[(u64, u64)], start: u64) -> usize {
    ranges.partition_point(|&(_, end)| end <= start)
}

fn open_and_fetch(
    pool: &mut StreamPool,
    input: &PlayInput<'_>,
    idx: usize,
    timeouts: UpstreamTimeouts,
) -> Result<(NntpClient, Decoded, bool), (Option<NntpClient>, Failure)> {
    let mid = &input.segments[idx];
    let deadline = NntpDeadline::new(timeouts.connect.saturating_add(timeouts.read));
    let mut warm = pool.take_idle();
    if let Some(client) = warm.as_mut() {
        if !client
            .prepare_for_reuse(&input.server_addr, timeouts.read)
            .unwrap_or(false)
        {
            warm = None;
        }
    }
    let was_warm = warm.is_some();
    let mut redialed = false;
    for attempt in 0..2 {
        let mut client = match warm.take() {
            Some(client) => client,
            None => {
                match NntpClient::connect_with_deadline(&input.server_addr, timeouts, &deadline) {
                    Ok(client) => {
                        pool.record_connect();
                        client
                    }
                    Err(e) => return Err((None, nntp_failure(e, mid))),
                }
            }
        };
        match fetch_segment_with_deadline(&mut client, mid, &deadline) {
            Ok(decoded) => {
                if was_warm && attempt == 0 {
                    pool.record_reuse();
                }
                return Ok((client, decoded, redialed));
            }
            Err(SegmentError::Nntp(e))
                if was_warm
                    && attempt == 0
                    && (e.is_provider_failure() || matches!(e, NntpError::AuthExpired)) =>
            {
                redialed = true;
                continue;
            }
            Err(SegmentError::Nntp(e)) => {
                let failure = nntp_failure(e, mid);
                let keep = if failure.1 == Conn::KeepWarm {
                    Some(client)
                } else {
                    None
                };
                return Err((keep, failure));
            }
            Err(SegmentError::Decode(e)) => {
                return Err((Some(client), (PlayError::Decode(e), Conn::KeepWarm)));
            }
        }
    }
    unreachable!("second attempt always returns")
}

enum SegmentError {
    Nntp(NntpError),
    Decode(YencError),
}

fn fetch_segment(client: &mut NntpClient, message_id: &str) -> Result<Decoded, SegmentError> {
    let raw = client.article(message_id).map_err(SegmentError::Nntp)?;
    yenc::decode_part(&raw).map_err(SegmentError::Decode)
}

fn fetch_segment_with_deadline(
    client: &mut NntpClient,
    message_id: &str,
    deadline: &NntpDeadline,
) -> Result<Decoded, SegmentError> {
    let raw = client
        .article_with_deadline(message_id, deadline)
        .map_err(SegmentError::Nntp)?;
    yenc::decode_part(&raw).map_err(SegmentError::Decode)
}

fn nntp_failure(e: NntpError, message_id: &str) -> Failure {
    let conn = match e {
        NntpError::AuthExpired => Conn::Drop,
        NntpError::ArticleTooLarge => Conn::Drop,
        NntpError::PortNotAllowed(_) => Conn::Drop,
        ref other if other.is_provider_failure() => Conn::ProviderFailure,
        _ => Conn::KeepWarm,
    };
    let err = match e {
        NntpError::NoSuchArticle(_) => PlayError::ArticleMissing(message_id.to_string()),
        NntpError::AuthExpired => PlayError::ProviderAuthExpired,
        NntpError::ArticleTooLarge => PlayError::ArticleTooLarge(message_id.to_string()),
        NntpError::PortNotAllowed(port) => PlayError::TransportPortNotAllowed(port),
        NntpError::InvalidMessageId(id) => PlayError::InvalidSegment(id),
        other => PlayError::Upstream(format!("{other:?}")),
    };
    (err, conn)
}

fn settle(
    pool: &mut StreamPool,
    meter: &mut dyn Meter,
    lease: Lease,
    client: Option<NntpClient>,
    (err, conn): Failure,
    user: &str,
    track: &str,
) -> PlayError {
    let lane = lease.lane;
    match &err {
        PlayError::ArticleMissing(_) => {
            meter.emit(ev(MeterKind::ArticleMissing, user, track, 0));
        }
        PlayError::Decode(_) => {
            meter.emit(ev(MeterKind::DecodeFailed, user, track, 0));
        }
        _ => {}
    }
    if conn == Conn::ProviderFailure {
        let was_quarantined = pool.quarantined();
        pool.record_provider_error_for(lease.id);
        meter.emit(ev(MeterKind::ProviderError, user, track, 0));
        if !was_quarantined && pool.quarantined() {
            meter.emit(ev_pool(
                MeterKind::QuarantineEntered,
                user,
                track,
                lane,
                crate::pool::CIRCUIT_OPEN_MS,
            ));
        }
    } else if !matches!(err, PlayError::TransportPortNotAllowed(_)) {
        if matches!(err, PlayError::ArticleTooLarge(_)) {
            meter.emit(ev(MeterKind::SizeRefused, user, track, 0));
        }
        if pool.record_non_provider_result_for(lease.id) {
            meter.emit(ev_pool(MeterKind::QuarantineExited, user, track, lane, 0));
        }
    }
    pool.release(lease, if conn == Conn::KeepWarm { client } else { None });
    err
}

impl Live {
    fn ingest(&mut self, idx: usize, mut d: Decoded) -> Result<(), Failure> {
        let multi_segment = self.segments.len() > 1;
        let len = d.data.len() as u64;
        let prev_end = idx
            .checked_sub(1)
            .and_then(|p| self.seg_placed[p].map(|(off, l)| off + l));
        let next_start = self
            .seg_placed
            .get(idx + 1)
            .and_then(|next| next.map(|(off, _)| off));
        let unchained = (idx == 0 && d.offset != 0)
            || (idx + 1 == self.segments.len() && d.offset + len != self.total)
            || prev_end.is_some_and(|end| d.offset != end)
            || next_start.is_some_and(|start| d.offset + len != start)
            || d.offset + len > self.total;
        let misplaced = unchained || d.file_size != self.total || (multi_segment && !d.multipart);
        if misplaced {
            return Err((PlayError::Decode(YencError::BadPart), Conn::KeepWarm));
        }
        for b in d.data.iter_mut() {
            *b ^= self.cipher_key;
        }
        self.buf_start = d.offset;
        self.seg_placed[idx] = Some((d.offset, len));
        let data: Arc<[u8]> = Arc::from(d.data);
        self.buf = Arc::clone(&data);
        self.seg_done[idx] = true;
        self.pending.insert(idx, data);
        while let Some(data) = self.pending.remove(&self.staged_seg) {
            self.upload.part(&data);
            self.staged_bytes += data.len() as u64;
            self.staged_seg += 1;
        }
        if self.staged_seg == self.segments.len() && self.staged_bytes != self.total {
            return Err((
                PlayError::Decode(YencError::SizeMismatch {
                    expected: self.total,
                    actual: self.staged_bytes,
                }),
                Conn::KeepWarm,
            ));
        }
        Ok(())
    }

    fn load(&mut self, idx: usize) -> Result<(), Failure> {
        if self
            .prefetched
            .as_ref()
            .is_some_and(|(pidx, _)| *pidx == idx)
        {
            let (_, decoded) = self.prefetched.take().expect("prefetch checked");
            self.ingest(idx, decoded)?;
            return Ok(());
        }
        let mid = self.segments[idx].clone();
        let fetch_epoch = self.provider_error_epoch.load(Ordering::Acquire);
        match fetch_segment(&mut self.client, &mid) {
            Ok(decoded) => {
                self.ingest(idx, decoded)?;
                self.last_success_epoch = Some(fetch_epoch);
                Ok(())
            }
            Err(SegmentError::Nntp(e)) => Err(nntp_failure(e, &mid)),
            Err(SegmentError::Decode(e)) => Err((PlayError::Decode(e), Conn::KeepWarm)),
        }
    }

    fn load_next(&mut self) -> Result<(), Failure> {
        for idx in 0..self.next_seg {
            if !self.seg_done[idx] {
                self.load(idx)?;
            }
        }
        let idx = self.next_seg;
        self.load(idx)?;
        self.next_seg += 1;
        Ok(())
    }

    fn settle(
        self,
        pool: &mut StreamPool,
        meter: &mut dyn Meter,
        failure: Option<Failure>,
        user: &str,
        track: &str,
    ) -> PlayError {
        let failure =
            failure.unwrap_or((PlayError::Upstream("play failed".into()), Conn::KeepWarm));
        settle(
            pool,
            meter,
            self.lease,
            Some(self.client),
            failure,
            user,
            track,
        )
    }
}

type Window = (u16, Option<String>, u64, u64);

fn resolve_range(len: u64, range: Option<&str>) -> Result<Window, PlayError> {
    match range::parse(range, len) {
        RangeOutcome::Full => Ok((200, None, 0, len)),
        RangeOutcome::Partial(r) => Ok((
            206,
            Some(range::content_range_value(r, len)),
            r.start,
            r.end + 1,
        )),
        RangeOutcome::Unsatisfiable => Err(PlayError::RangeUnsatisfiable),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "internal response builder groups play outcome fields"
)]
fn respond(
    (status, content_range, start, end): Window,
    cache_hit: bool,
    serve: Option<CacheServe>,
    needs_revalidate: bool,
    user: &str,
    track: &str,
    source: Source,
    orphans: Arc<Mutex<Vec<OrphanedPlay>>>,
    trace_id: Option<String>,
) -> PlayResponse {
    let (cache_status, age_secs) = match serve {
        Some(serve) => (serve.cache_status(), serve.age_secs()),
        None => (CacheStatus::Miss, 0),
    };
    let observe_status = match serve {
        Some(CacheServe::Fresh { .. }) => ObserveStatus::Hit,
        Some(CacheServe::Stale { .. }) => ObserveStatus::Stale,
        None => ObserveStatus::Miss,
    };
    PlayResponse {
        status,
        content_range,
        body_len: end - start,
        cache_hit,
        trace_id: trace_id.clone(),
        cache_status,
        age_secs,
        needs_revalidate,
        stream: PlayStream {
            user_id: user.to_string(),
            track_id: track.to_string(),
            observe_status,
            pos: start,
            end,
            served: 0,
            trace_id,
            source: Some(source),
            orphans,
        },
    }
}

fn ev(kind: MeterKind, user: &str, track: &str, bytes: u64) -> MeterEvent {
    MeterEvent {
        kind,
        user_id: user.to_string(),
        track_id: track.to_string(),
        bytes,
        seconds: stream_seconds_for_bytes(bytes),
        lane: None,
        backoff_ms: 0,
    }
}

fn ev_pool(kind: MeterKind, user: &str, track: &str, lane: Lane, backoff_ms: u64) -> MeterEvent {
    MeterEvent {
        lane: Some(lane),
        backoff_ms,
        ..ev(kind, user, track, 0)
    }
}

fn flush_orphaned(pool: &mut StreamPool, meter: &mut dyn Meter) {
    for orphan in pool.take_orphaned() {
        meter.emit(ev(
            MeterKind::BytesServed,
            &orphan.user_id,
            &orphan.track_id,
            orphan.bytes,
        ));
    }
}

impl PlayStream {
    pub fn is_writeback(&self) -> bool {
        matches!(self.source, Some(Source::Live(_)))
    }

    #[must_use]
    pub fn trace_id(&self) -> Option<&str> {
        self.trace_id.as_deref()
    }

    pub fn served_bytes(&self) -> u64 {
        self.served
    }

    pub fn delivered_span(&self) -> (u64, u64) {
        (self.pos - self.served, self.pos)
    }

    pub fn observe_event(&self, request_id: impl Into<String>, ttft_ms: u64) -> CacheObserveEvent {
        CacheObserveEvent::from_play(
            request_id,
            &self.user_id,
            self.observe_status,
            ttft_ms,
            self.served,
            self.error(),
        )
    }

    pub fn error(&self) -> Option<&PlayError> {
        match &self.source {
            Some(Source::Live(live)) => live.failed.as_ref().map(|(e, _)| e),
            _ => None,
        }
    }

    pub fn finalize(
        mut self,
        pool: &mut StreamPool,
        cache: &mut ContentCache,
        meter: &mut dyn Meter,
    ) -> Result<(), PlayError> {
        flush_orphaned(pool, meter);
        if self.served > 0 {
            meter.emit(ev(
                MeterKind::BytesServed,
                &self.user_id,
                &self.track_id,
                self.served,
            ));
        }
        let mut live = match self.source.take() {
            Some(Source::Live(live)) => live,
            _ => return Ok(()),
        };
        let serve_failed = live.failed.is_some();
        let fully_served = self.pos >= self.end;
        let mut idx = 0;
        while live.failed.is_none() && idx < live.segments.len() {
            if !live.seg_done[idx] {
                if let Err(failure) = live.load(idx) {
                    live.failed = Some(failure);
                }
            }
            idx += 1;
        }
        if live.failed.is_none()
            && live.last_success_epoch == Some(pool.provider_error_epoch())
            && pool.record_success_for(live.lease.id)
        {
            meter.emit(ev_pool(
                MeterKind::QuarantineExited,
                &self.user_id,
                &self.track_id,
                live.lease.lane,
                0,
            ));
        }
        match live.failed.take() {
            None => {
                let Live {
                    client,
                    lease,
                    upload,
                    started_at,
                    ..
                } = *live;
                pool.release(lease, Some(client));
                cache.put_track_at(&self.track_id, upload.complete(), started_at);
                Ok(())
            }
            Some((err, conn)) if !serve_failed && fully_served => {
                let live = *live;
                if conn == Conn::ProviderFailure {
                    meter.emit(ev(
                        MeterKind::ProviderError,
                        &self.user_id,
                        &self.track_id,
                        0,
                    ));
                }
                if matches!(err, PlayError::ArticleTooLarge(_)) {
                    meter.emit(ev(MeterKind::SizeRefused, &self.user_id, &self.track_id, 0));
                }
                pool.release(
                    live.lease,
                    if conn == Conn::KeepWarm {
                        Some(live.client)
                    } else {
                        None
                    },
                );
                Ok(())
            }
            Some(failure) => {
                let live = *live;
                let (client, lease) = (live.client, live.lease);
                Err(settle(
                    pool,
                    meter,
                    lease,
                    Some(client),
                    failure,
                    &self.user_id,
                    &self.track_id,
                ))
            }
        }
    }

    pub fn abort(mut self, pool: &mut StreamPool) {
        let source = self.source.take();
        if self.served > 0 {
            pool.push_orphan(OrphanedPlay {
                user_id: self.user_id.clone(),
                track_id: self.track_id.clone(),
                bytes: self.served,
                trace_id: self.trace_id.clone(),
            });
        }
        if let Some(Source::Live(live)) = source {
            let live = *live;
            let conn = live.failed.as_ref().map(|(_, conn)| *conn);
            if conn == Some(Conn::ProviderFailure) {
                pool.record_provider_error_for(live.lease.id);
            } else if let Some((err, _)) = &live.failed {
                if !matches!(err, PlayError::TransportPortNotAllowed(_)) {
                    pool.record_non_provider_result_for(live.lease.id);
                }
            } else if live.last_success_epoch == Some(pool.provider_error_epoch()) {
                pool.record_success_for(live.lease.id);
            }
            let healthy = !matches!(conn, Some(Conn::Drop | Conn::ProviderFailure));
            pool.release(live.lease, healthy.then_some(live.client));
        }
    }
}

impl Iterator for PlayStream {
    type Item = Vec<u8>;

    fn next(&mut self) -> Option<Vec<u8>> {
        if self.pos >= self.end {
            return None;
        }
        let chunk = match self.source.as_mut() {
            Some(Source::Cached(bytes)) => {
                let buf_len = bytes.len() as u64;
                let start_u64 = self.pos.min(self.end).min(buf_len);
                let end_u64 = self.end.min(buf_len).max(start_u64);
                let take = (end_u64 - start_u64).min(CHUNK as u64);
                let from = start_u64 as usize;
                let to = (start_u64 + take) as usize;
                bytes[from..to].to_vec()
            }
            Some(Source::Live(live)) => loop {
                if live.failed.is_some() {
                    return None;
                }
                let buf_len = live.buf.len() as u64;
                let buf_end = live.buf_start + buf_len;
                if self.pos >= live.buf_start && self.pos < buf_end {
                    let from_u64 = self.pos - live.buf_start;
                    let avail = buf_len - from_u64;
                    let remaining = self.end.saturating_sub(self.pos).min(avail);
                    let take = remaining.min(CHUNK as u64);
                    let from = from_u64 as usize;
                    let to = (from_u64 + take) as usize;
                    break live.buf[from..to].to_vec();
                }
                if live.next_seg >= live.segments.len() {
                    live.failed = Some((PlayError::Decode(YencError::Truncated), Conn::KeepWarm));
                    return None;
                }
                if let Err(failure) = live.load_next() {
                    live.failed = Some(failure);
                    return None;
                }
            },
            None => return None,
        };
        self.pos += chunk.len() as u64;
        self.served += chunk.len() as u64;
        Some(chunk)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::net::{TcpListener, TcpStream};
    use std::thread::{self, JoinHandle};

    const GRANT_EXP_UNIX: u64 = 901;

    fn serve_article(
        listener: TcpListener,
        article: Vec<u8>,
        accept_redial: bool,
    ) -> JoinHandle<()> {
        serve_articles(listener, vec![article], accept_redial)
    }

    fn serve_articles(
        listener: TcpListener,
        articles: Vec<Vec<u8>>,
        accept_redial: bool,
    ) -> JoinHandle<()> {
        thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept initial connection");
            serve_many_articles(stream, &articles);
            if accept_redial {
                let (stream, _) = listener.accept().expect("accept redial");
                let mut writer = stream;
                writer
                    .write_all(b"200 synthetic NNTP ready\r\n")
                    .expect("write redial greeting");
            }
        })
    }

    fn serve_many_articles(stream: TcpStream, articles: &[Vec<u8>]) {
        let mut reader = BufReader::new(stream.try_clone().expect("clone connection"));
        let mut writer = stream;
        writer
            .write_all(b"200 synthetic NNTP ready\r\n")
            .expect("write greeting");
        for article in articles {
            let mut command = String::new();
            reader.read_line(&mut command).expect("read BODY command");
            writer
                .write_all(b"222 article follows\r\n")
                .expect("write article status");
            for line in article.split(|&byte| byte == b'\n') {
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                writer.write_all(line).expect("write article line");
                writer.write_all(b"\r\n").expect("write line ending");
            }
            writer.write_all(b".\r\n").expect("end article");
        }
    }

    fn test_article() -> (Vec<u8>, Vec<u8>) {
        let plain = b"small audio payload".to_vec();
        let article = yenc::encode(&plain, "track.flac");
        (plain, article)
    }

    fn test_parts() -> (Vec<u8>, Vec<Vec<u8>>) {
        split_parts(&[b"small audio ", b"payload"])
    }

    fn split_parts(chunks: &[&[u8]]) -> (Vec<u8>, Vec<Vec<u8>>) {
        let plain = chunks.concat();
        let crc = yenc::crc32(&plain);
        let mut offset = 0;
        let articles = chunks
            .iter()
            .enumerate()
            .map(|(i, chunk)| {
                let article = yenc::encode_part(
                    chunk,
                    "track.flac",
                    yenc::PartSpec {
                        file_size: plain.len() as u64,
                        part: i as u32 + 1,
                        total: chunks.len() as u32,
                        offset,
                        file_crc: (i + 1 == chunks.len()).then_some(crc),
                    },
                );
                offset += chunk.len() as u64;
                article
            })
            .collect();
        (plain, articles)
    }

    fn closed_address() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind temporary port");
        let address = listener.local_addr().expect("temporary address");
        drop(listener);
        address
    }

    fn test_input<'a>(
        token: &'a str,
        track_id: &'a str,
        address: SocketAddr,
        segments: &'a [String],
    ) -> PlayInput<'a> {
        PlayInput {
            trace_id: None,
            token,
            track_id,
            range: None,
            server_addr: address,
            segments,
            segment_ranges: None,
            cipher_key: 0,
            now_unix: 1,
            up_next: None,
        }
    }

    #[test]
    fn play_errors_map_to_the_shared_envelope() {
        let cases: Vec<(PlayError, &'static str, u16, bool)> = vec![
            (
                PlayError::Unauthorized(GrantError::Expired),
                "unauthorized",
                401,
                false,
            ),
            (
                PlayError::ProviderAuthExpired,
                "provider_auth_expired",
                401,
                false,
            ),
            (PlayError::WrongTrack, "forbidden", 403, false),
            (
                PlayError::RangeUnsatisfiable,
                "range_not_satisfiable",
                416,
                false,
            ),
            (PlayError::PoolExhausted, "rate_limited", 429, true),
            (
                PlayError::PoolQuarantined { retry_after_ms: 5 },
                "upstream_circuit_open",
                503,
                true,
            ),
            (
                PlayError::ArticleMissing("seg@news.example".into()),
                "not_found",
                404,
                false,
            ),
            (
                PlayError::InvalidSegment("bad id".into()),
                "invalid_request",
                400,
                false,
            ),
            (
                PlayError::Upstream("502 provider detail".into()),
                "upstream_unavailable",
                502,
                true,
            ),
            (
                PlayError::ArticleTooLarge("big-seg0@synthetic.test".into()),
                "corrupt_content",
                502,
                false,
            ),
            (
                PlayError::Decode(YencError::Truncated),
                "corrupt_content",
                502,
                false,
            ),
        ];
        for (err, code, status, retryable) in cases {
            let api = err.api_error();
            assert_eq!(
                (api.code, api.status, api.retryable),
                (code, status, retryable),
                "{err:?}"
            );
            assert_eq!(err.http_status(), api.status, "status drift for {err:?}");
            assert!(!api.body_json().contains("seg@news"), "{err:?}");
            assert!(!api.body_json().contains("provider detail"), "{err:?}");
        }
        assert_eq!(
            PlayError::ProviderAuthExpired.api_error().body_json(),
            r#"{"code":"provider_auth_expired","message":"provider credentials expired","retryable":false}"#
        );
        assert_eq!(
            PlayError::WrongTrack.api_error().body_json(),
            r#"{"code":"forbidden","message":"not the owner","retryable":false}"#
        );
    }

    #[test]
    fn wrong_track_grant_is_rejected() {
        let secret = b"s";
        let token = grant::issue("u", "track-a", 1 + grant::MAX_GRANT_TTL, secret);
        let mut pool = Pool::new(1);
        let mut cache = ContentCache::new();
        let mut meter = crate::meter::MemoryMeter::default();
        let addr: SocketAddr = "127.0.0.1:119".parse().unwrap();
        let input = PlayInput {
            token: &token,
            track_id: "track-b",
            range: None,
            server_addr: addr,
            segments: &[],
            segment_ranges: None,
            cipher_key: 0,
            now_unix: 1,
            up_next: None,
            trace_id: None,
        };
        assert!(matches!(
            play(&mut pool, &mut cache, &mut meter, secret, &input),
            Err(PlayError::WrongTrack)
        ));
    }

    #[test]
    fn mismatched_warm_peer_is_discarded_without_counting_a_reuse() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let timeouts = UpstreamTimeouts::new(Duration::from_secs(1), Duration::from_secs(1));
        let old_listener = TcpListener::bind("127.0.0.1:0").expect("bind old NNTP");
        let old_addr = old_listener.local_addr().expect("old address");
        let old_server = std::thread::spawn(move || {
            let (mut stream, _) = old_listener.accept().expect("accept warm connection");
            stream.write_all(b"200 old NNTP ready\r\n").unwrap();
            let mut byte = [0];
            let _ = stream.read(&mut byte);
        });
        let warm_client =
            NntpClient::connect_with_timeouts(&old_addr, timeouts).expect("warm greeting");

        let current_listener = TcpListener::bind("127.0.0.1:0").expect("bind current NNTP");
        let current_addr = current_listener.local_addr().expect("current address");
        let current_server = std::thread::spawn(move || {
            let (mut stream, _) = current_listener
                .accept()
                .expect("accept current connection");
            stream.write_all(b"200 current NNTP ready\r\n").unwrap();
            let mut command = Vec::new();
            BufReader::new(stream.try_clone().unwrap())
                .read_until(b'\n', &mut command)
                .unwrap();
            stream.write_all(b"430 no such article\r\n").unwrap();
        });

        let mut pool = Pool::new(1);
        pool.record_connect();
        let lease = pool
            .try_acquire(Lane::Playback)
            .expect("lease for warm client");
        pool.release(lease, Some(warm_client));
        let segments = vec!["missing@synthetic.test".to_string()];
        let input = PlayInput {
            trace_id: None,
            token: "unused by first-segment fetch",
            track_id: "track",
            range: None,
            server_addr: current_addr,
            segments: &segments,
            segment_ranges: None,
            cipher_key: 0,
            now_unix: 0,
            up_next: None,
        };

        let (client, failure) = match open_and_fetch(&mut pool, &input, 0, timeouts) {
            Err(result) => result,
            Ok(_) => panic!("missing article response"),
        };
        assert!(matches!(failure.0, PlayError::ArticleMissing(_)));
        assert!(
            matches!(failure.1, Conn::KeepWarm),
            "a missing article is not a provider failure"
        );
        assert_eq!(
            (pool.connects(), pool.reuses()),
            (2, 0),
            "the changed peer requires a cold dial, not a warm reuse"
        );

        drop(client);
        current_server.join().expect("current server thread");
        old_server.join().expect("old server thread");
    }

    #[test]
    fn port_refusal_leaves_a_half_open_probe_unresolved() {
        use crate::pool::{CircuitState, CIRCUIT_FAILURE_THRESHOLD, CIRCUIT_OPEN_MS};

        let mut pool = StreamPool::new(2);
        for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
            pool.record_provider_error();
        }
        pool.advance(CIRCUIT_OPEN_MS);
        let probe = pool.try_acquire(Lane::Playback).expect("probe admitted");
        let epoch = pool.provider_error_epoch();
        let mut meter = crate::meter::MemoryMeter::default();

        let error = settle(
            &mut pool,
            &mut meter,
            probe,
            None,
            nntp_failure(NntpError::PortNotAllowed(8119), "segment"),
            "u",
            "track",
        );

        assert_eq!(error, PlayError::TransportPortNotAllowed(8119));
        assert_eq!(pool.circuit_state(), CircuitState::HalfOpen);
        assert_eq!(pool.provider_error_epoch(), epoch);
        assert_eq!(pool.in_use(), 0);
        assert_eq!(pool.idle(), 0);
        assert!(
            meter.events.is_empty(),
            "a refusal is not provider recovery"
        );
        let next = pool.try_acquire(Lane::Playback).expect("probe slot freed");
        assert!(pool.try_acquire(Lane::Playback).is_err());
        pool.release(next, None);
    }

    #[test]
    fn aborted_port_refusal_leaves_a_half_open_probe_unresolved() {
        use crate::pool::{CircuitState, CIRCUIT_FAILURE_THRESHOLD, CIRCUIT_OPEN_MS};

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind provider");
        let address = listener.local_addr().expect("provider address");
        let (_, article) = test_article();
        let server = serve_article(listener, article, false);
        let secret = b"s";
        let token = grant::issue("u", "track", GRANT_EXP_UNIX, secret);
        let segments = vec!["segment@synthetic.test".to_string()];
        let mut pool = StreamPool::new(2);
        let mut cache = ContentCache::new();
        let mut meter = crate::meter::MemoryMeter::default();
        let input = test_input(&token, "track", address, &segments);
        let mut response = play(&mut pool, &mut cache, &mut meter, secret, &input)
            .expect("initial segment fetched");
        for _ in 0..CIRCUIT_FAILURE_THRESHOLD {
            pool.record_provider_error();
        }
        pool.advance(CIRCUIT_OPEN_MS);
        let epoch = pool.provider_error_epoch();
        let probe = pool.try_acquire(Lane::Playback).expect("probe admitted");
        let Some(Source::Live(live)) = response.stream.source.as_mut() else {
            panic!("cache miss must hold a live lease");
        };
        let previous = std::mem::replace(&mut live.lease, probe);
        pool.release(previous, None);
        live.failed = Some(nntp_failure(NntpError::PortNotAllowed(8119), "segment"));
        assert_eq!(pool.circuit_state(), CircuitState::HalfOpen);
        response.stream.abort(&mut pool);

        assert_eq!(pool.circuit_state(), CircuitState::HalfOpen);
        assert_eq!(pool.provider_error_epoch(), epoch);
        assert_eq!(pool.in_use(), 0);
        assert_eq!(pool.idle(), 0);
        let next = pool.try_acquire(Lane::Playback).expect("probe slot freed");
        assert!(pool.try_acquire(Lane::Playback).is_err());
        pool.release(next, None);
        server.join().expect("provider thread");
    }

    #[test]
    fn open_breaker_maps_to_503_with_retry_after() {
        let err = PlayError::PoolQuarantined {
            retry_after_ms: 30_000,
        };
        assert_eq!(err.http_status(), 503);
        assert_eq!(err.retry_after_header().as_deref(), Some("30"));
        let probe = PlayError::PoolQuarantined {
            retry_after_ms: crate::pool::HALF_OPEN_PROBE_RETRY_MS,
        };
        assert_eq!(probe.http_status(), 503);
        assert_eq!(probe.retry_after_header().as_deref(), Some("1"));
        assert_eq!(
            PlayError::Unauthorized(GrantError::Malformed).http_status(),
            401
        );
        assert_eq!(PlayError::PoolExhausted.http_status(), 429);
        assert_eq!(PlayError::PoolExhausted.retry_after_header(), None);
        assert_eq!(PlayError::ArticleMissing("m".into()).http_status(), 404);
    }

    #[test]
    fn only_the_first_stale_serve_claims_the_revalidation() {
        use crate::cache::{CacheStatus, CACHE_FRESH_TTL_SECS, REVALIDATE_CLAIM_TTL_SECS};

        let secret = b"s";
        let now_unix = 1_000 + CACHE_FRESH_TTL_SECS + 1;
        let token = grant::issue("u", "track-swr", now_unix + 60, secret);
        let mut pool = Pool::new(1);
        let mut cache = ContentCache::new();
        let mut meter = crate::meter::MemoryMeter::default();
        cache.put_track_at("track-swr", b"0123456789".to_vec(), 1_000);

        let addr: SocketAddr = "127.0.0.1:119".parse().unwrap();
        let input = PlayInput {
            trace_id: None,
            token: &token,
            track_id: "track-swr",
            range: None,
            server_addr: addr,
            segments: &[],
            segment_ranges: None,
            cipher_key: 0,
            now_unix,
            up_next: None,
        };
        let first = play(&mut pool, &mut cache, &mut meter, secret, &input).expect("stale serves");
        assert_eq!(first.cache_status, CacheStatus::Stale);
        assert!(
            first.needs_revalidate,
            "the first stale reader claims the one background revalidation"
        );
        let second = play(&mut pool, &mut cache, &mut meter, secret, &input).expect("stale serves");
        assert_eq!(second.cache_status, CacheStatus::Stale);
        assert!(
            !second.needs_revalidate,
            "later stale readers must not each trigger a refresh"
        );

        let later_unix = now_unix + REVALIDATE_CLAIM_TTL_SECS;
        let later_token = grant::issue("u", "track-swr", later_unix + 60, secret);
        let later_input = PlayInput {
            trace_id: None,
            token: &later_token,
            track_id: "track-swr",
            range: None,
            server_addr: addr,
            segments: &[],
            segment_ranges: None,
            cipher_key: 0,
            now_unix: later_unix,
            up_next: None,
        };
        let reclaim =
            play(&mut pool, &mut cache, &mut meter, secret, &later_input).expect("stale serves");
        assert_eq!(reclaim.cache_status, CacheStatus::Stale);
        assert!(
            reclaim.needs_revalidate,
            "past the claim TTL a stale serve must re-claim the revalidation"
        );

        cache.put_track_at("track-swr", b"0123456789".to_vec(), input.now_unix);
        let third = play(&mut pool, &mut cache, &mut meter, secret, &input).expect("fresh serves");
        assert_eq!(third.cache_status, CacheStatus::Hit);
        assert!(!third.needs_revalidate);
    }

    #[test]
    fn expired_cache_entry_falls_through_to_the_miss_path() {
        use crate::cache::{CACHE_FRESH_TTL_SECS, CACHE_SWR_WINDOW_SECS};

        let secret = b"s";
        let now_unix = 1_000 + CACHE_FRESH_TTL_SECS + CACHE_SWR_WINDOW_SECS + 1;
        let token = grant::issue("u", "track-swr", now_unix + 60, secret);
        let mut pool = Pool::new(1);
        let mut cache = ContentCache::new();
        let mut meter = crate::meter::MemoryMeter::default();
        cache.put_track_at("track-swr", b"0123456789".to_vec(), 1_000);

        let addr: SocketAddr = "127.0.0.1:119".parse().unwrap();
        let input = PlayInput {
            trace_id: None,
            token: &token,
            track_id: "track-swr",
            range: None,
            server_addr: addr,
            segments: &[],
            segment_ranges: None,
            cipher_key: 0,
            now_unix,
            up_next: None,
        };
        assert!(matches!(
            play(&mut pool, &mut cache, &mut meter, secret, &input),
            Err(PlayError::InvalidSegment(_))
        ));
    }

    #[test]
    fn miss_finalize_stamps_the_cache_write_with_play_time() {
        use crate::cache::{CacheStatus, CACHE_FRESH_TTL_SECS};
        use crate::yenc::{self, PartSpec};
        use std::io::{BufRead, BufReader, Write as _};
        use std::net::TcpListener;
        use std::thread;

        let plain = b"stamp-me".to_vec();
        let mid = "t1-seg0@unit.test".to_string();
        let article = yenc::encode_part(
            &plain,
            "t1.flac",
            PartSpec {
                file_size: plain.len() as u64,
                part: 1,
                total: 1,
                offset: 0,
                file_crc: Some(yenc::crc32(&plain)),
            },
        );
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind stub NNTP");
        let addr = listener.local_addr().expect("stub addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("one play connection");
            let mut reader = BufReader::new(stream.try_clone().expect("clone stub"));
            let mut writer = stream;
            writer
                .write_all(b"200 stub NNTP ready\r\n")
                .expect("greeting");
            let mut line = String::new();
            reader.read_line(&mut line).expect("BODY line");
            assert!(line.starts_with("BODY"), "stub only serves BODY");
            writer
                .write_all(format!("222 0 <{mid}> follows\r\n").as_bytes())
                .expect("222");
            for raw_line in article.split(|&b| b == b'\n') {
                let text_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                if text_line.first() == Some(&b'.') {
                    writer.write_all(b".").expect("dot-stuff");
                }
                writer.write_all(text_line).expect("article line");
                writer.write_all(b"\r\n").expect("crlf");
            }
            writer.write_all(b".\r\n").expect("terminator");
        });

        let secret = b"s";
        let token = grant::issue("u", "track-t1", 5_000 + 60, secret);
        let mut pool = Pool::new(1);
        let mut cache = ContentCache::new();
        let mut meter = crate::meter::MemoryMeter::default();
        let segments = ["t1-seg0@unit.test".to_string()];
        let input = PlayInput {
            trace_id: None,
            token: &token,
            track_id: "track-t1",
            range: None,
            server_addr: addr,
            segments: &segments,
            segment_ranges: None,
            cipher_key: 0,
            now_unix: 5_000,
            up_next: None,
        };
        let resp = play(&mut pool, &mut cache, &mut meter, secret, &input).expect("miss play");
        assert!(!resp.cache_hit);
        assert_eq!(resp.cache_status, CacheStatus::Miss);
        assert_eq!(resp.age_secs, 0);
        assert!(!resp.needs_revalidate);
        assert_eq!(
            resp.cache_headers(),
            [
                ("Cache-Status".to_string(), "MISS".to_string()),
                ("Age".to_string(), "0".to_string()),
            ]
        );
        let mut body = Vec::new();
        let mut stream = resp.stream;
        for chunk in stream.by_ref() {
            body.extend_from_slice(&chunk);
        }
        assert_eq!(body, plain);
        stream
            .finalize(&mut pool, &mut cache, &mut meter)
            .expect("finalize");
        server.join().expect("stub served one article");

        let (_, serve) = cache
            .get_track_at("track-t1", 5_000)
            .expect("just-written entry serves");
        assert_eq!(serve, crate::cache::CacheServe::Fresh { age_secs: 0 });
        let (_, serve) = cache
            .get_track_at("track-t1", 5_000 + CACHE_FRESH_TTL_SECS + 1)
            .expect("entry goes stale on schedule");
        assert!(serve.needs_revalidate());
    }

    #[test]
    fn unauthenticated_rejections_are_silent_and_do_not_touch_the_pool() {
        let secret = b"s";
        let forged_unexpired = grant::issue("attacker", "track", 600, b"other-secret");
        let forged_expired = grant::issue("attacker", "track", 0, b"other-secret");
        for (token, expected_error) in [
            ("not-a-token", GrantError::Malformed),
            ("v1.abc.def", GrantError::Malformed),
            (forged_unexpired.as_str(), GrantError::BadSignature),
            (forged_expired.as_str(), GrantError::BadSignature),
        ] {
            let mut pool = Pool::new(1);
            let mut cache = ContentCache::new();
            let mut meter = crate::meter::MemoryMeter::default();
            let addr: SocketAddr = "127.0.0.1:119".parse().unwrap();
            let input = PlayInput {
                trace_id: None,
                token,
                track_id: "t",
                range: None,
                server_addr: addr,
                segments: &[],
                segment_ranges: None,
                cipher_key: 0,
                now_unix: 1,
                up_next: None,
            };
            assert!(
                matches!(
                    play(&mut pool, &mut cache, &mut meter, secret, &input),
                    Err(PlayError::Unauthorized(err)) if err == expected_error
                ),
                "token {token:?}"
            );
            assert!(meter.events.is_empty(), "token {token:?}");
            assert_eq!(pool.connects(), 0, "rejected plays must not dial out");
        }
    }

    #[test]
    fn late_decode_failure_after_post_error_success_does_not_clear_quarantine() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind NNTP server");
        let address = listener.local_addr().expect("server address");
        let (_, mut articles) = split_parts(&[b"small ", b"audio ", b"payload"]);
        articles[2] = b"not a yEnc article".to_vec();
        let server = serve_articles(listener, articles, false);
        let segments = vec![
            "track-seg0@synthetic.test".to_string(),
            "track-seg1@synthetic.test".to_string(),
            "track-seg2@synthetic.test".to_string(),
        ];
        let token = grant::issue("u", "track-a", GRANT_EXP_UNIX, b"s");
        let mut pool = Pool::new(2);
        let mut cache = ContentCache::new();
        let mut meter = crate::meter::MemoryMeter::default();

        let input = test_input(&token, "track-a", address, &segments);
        let response = play(&mut pool, &mut cache, &mut meter, b"s", &input).expect("play");
        let mut stream = response.stream;
        let token = grant::issue("u", "track-b", GRANT_EXP_UNIX, b"s");
        let dead = closed_address();
        let other_segment = vec!["other-seg@synthetic.test".to_string()];
        let input = test_input(&token, "track-b", dead, &other_segment);
        assert!(matches!(
            play(&mut pool, &mut cache, &mut meter, b"s", &input),
            Err(PlayError::Upstream(_))
        ));
        pool.record_provider_error();
        pool.record_provider_error();
        assert!(pool.quarantined());

        let body: Vec<u8> = stream.by_ref().flatten().collect();
        server.join().expect("server thread");
        assert_eq!(
            body, b"small audio ",
            "segment 1 must be served after the interleaved error, before segment 2 fails"
        );
        assert!(matches!(stream.error(), Some(PlayError::Decode(_))));
        assert!(stream.finalize(&mut pool, &mut cache, &mut meter).is_err());
        assert!(pool.quarantined(), "a failed play cannot clear it");
        assert!(meter
            .events
            .iter()
            .all(|event| event.kind != MeterKind::QuarantineExited));
    }

    #[test]
    fn later_interleaved_error_wins_over_earlier_streamed_success() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind NNTP server");
        let address = listener.local_addr().expect("server address");
        let (plain, articles) = test_parts();
        let server = serve_articles(listener, articles, false);
        let segments = vec![
            "track-seg0@synthetic.test".to_string(),
            "track-seg1@synthetic.test".to_string(),
        ];
        let token = grant::issue("u", "track-a", GRANT_EXP_UNIX, b"s");
        let mut pool = Pool::new(2);
        let mut cache = ContentCache::new();
        let mut meter = crate::meter::MemoryMeter::default();

        let input = test_input(&token, "track-a", address, &segments);
        let response = play(&mut pool, &mut cache, &mut meter, b"s", &input).expect("play");
        let mut stream = response.stream;
        let token = grant::issue("u", "track-b", GRANT_EXP_UNIX, b"s");
        let dead = closed_address();
        let other_segment = vec!["other-seg@synthetic.test".to_string()];
        let input = test_input(&token, "track-b", dead, &other_segment);
        assert!(matches!(
            play(&mut pool, &mut cache, &mut meter, b"s", &input),
            Err(PlayError::Upstream(_))
        ));
        pool.record_provider_error();
        pool.record_provider_error();
        assert!(pool.quarantined());

        let body: Vec<u8> = stream.by_ref().flatten().collect();
        assert_eq!(body, plain);
        server.join().expect("server thread");

        pool.advance(30_000);
        let token = grant::issue("u", "track-c", GRANT_EXP_UNIX, b"s");
        let input = test_input(&token, "track-c", closed_address(), &other_segment);
        assert!(matches!(
            play(&mut pool, &mut cache, &mut meter, b"s", &input),
            Err(PlayError::Upstream(_))
        ));
        assert!(pool.quarantined());

        stream
            .finalize(&mut pool, &mut cache, &mut meter)
            .expect("finalize streamed play");
        assert!(
            pool.quarantined(),
            "a newer provider error stays quarantined"
        );
        assert!(meter
            .events
            .iter()
            .all(|event| event.kind != MeterKind::QuarantineExited));
    }

    #[test]
    fn ranges_validate_only_in_covering_shape() {
        let good = [(0, 10), (10, 25), (25, 30)];
        assert_eq!(valid_ranges(Some(&good), 3), Some(&good[..]));
        assert_eq!(valid_ranges(None, 3), None);
        assert_eq!(valid_ranges(Some(&good), 2), None);
        assert_eq!(valid_ranges(Some(&[(1, 10)]), 1), None);
        assert_eq!(valid_ranges(Some(&[(0, 10), (11, 20)]), 2), None);
        assert_eq!(valid_ranges(Some(&[(0, 10), (10, 10)]), 2), None);
        assert_eq!(valid_ranges(Some(&[]), 0), None);
    }

    #[test]
    fn covering_segment_addresses_the_range_start() {
        let ranges = [(0, 10), (10, 25), (25, 30)];
        assert_eq!(covering_segment(&ranges, 0), 0);
        assert_eq!(covering_segment(&ranges, 9), 0);
        assert_eq!(covering_segment(&ranges, 10), 1);
        assert_eq!(covering_segment(&ranges, 29), 2);
    }

    const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";

    fn traced_input<'a>(
        token: &'a str,
        track_id: &'a str,
        addr: SocketAddr,
        segments: &'a [String],
        trace_id: Option<&'a str>,
    ) -> PlayInput<'a> {
        PlayInput {
            token,
            track_id,
            range: None,
            server_addr: addr,
            segments,
            segment_ranges: None,
            cipher_key: 0,
            now_unix: 1,
            up_next: None,
            trace_id,
        }
    }

    #[test]
    fn invalid_trace_is_dropped_never_logged() {
        let secret = b"s";
        let token = grant::issue("u", "track-a", 1 + grant::MAX_GRANT_TTL, secret);
        let mut pool = Pool::new(1);
        let mut cache = ContentCache::new();
        cache.put_track("track-a", vec![1, 2, 3, 4]);
        let mut meter = crate::meter::MemoryMeter::default();
        let addr: SocketAddr = "127.0.0.1:119".parse().unwrap();
        for bad in [
            Some("too-short"),
            Some("9F3A4C2E1B5D4F6A8C7E9D0B1A2F4E6C"),
            Some("Bearer abc123"),
        ] {
            let input = traced_input(&token, "track-a", addr, &[], bad);
            let resp = play(&mut pool, &mut cache, &mut meter, secret, &input).expect("hit play");
            assert_eq!(resp.trace_id, None, "invalid trace must not survive");
            assert_eq!(resp.stream.trace_id(), None);
            assert!(
                crate::trace::normalize_trace_id(bad).is_none(),
                "invalid trace must not normalize"
            );
        }
    }

    #[test]
    fn aborted_hit_stream_keeps_its_trace_in_the_orphan() {
        let secret = b"s";
        let token = grant::issue("u", "track-a", 1 + grant::MAX_GRANT_TTL, secret);
        let mut pool = Pool::new(1);
        let mut cache = ContentCache::new();
        cache.put_track("track-a", vec![0u8; 40_000]);
        let mut meter = crate::meter::MemoryMeter::default();
        let addr: SocketAddr = "127.0.0.1:119".parse().unwrap();
        let input = traced_input(&token, "track-a", addr, &[], Some(TRACE));
        let resp = play(&mut pool, &mut cache, &mut meter, secret, &input).expect("hit play");
        let mut stream = resp.stream;
        assert!(stream.next().is_some(), "serve at least one chunk");
        stream.abort(&mut pool);
        let orphaned = pool.take_orphaned();
        assert_eq!(orphaned.len(), 1);
        assert_eq!(orphaned[0].track_id, "track-a");
        assert_eq!(orphaned[0].trace_id.as_deref(), Some(TRACE));
        assert!(orphaned[0].bytes > 0);
    }

    #[test]
    fn background_fill_over_cap_refusal_meters_size_refused_without_quarantine() {
        use nntune_core::transport::MAX_ARTICLE_BYTES;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;

        const SEG0_LEN: usize = 100;
        const TOTAL: u64 = 200;
        const LINE: usize = 8192;
        let mut plain0 = Vec::with_capacity(SEG0_LEN);
        for i in 0..SEG0_LEN {
            plain0.push(((i * 7919 + 7) % 256) as u8);
        }
        let article0 = yenc::encode_part(
            &plain0,
            "fill-cap.flac",
            yenc::PartSpec {
                file_size: TOTAL,
                part: 1,
                total: 2,
                offset: 0,
                file_crc: None,
            },
        );
        let segments = vec![
            "fill-cap-seg0@unit.test".to_string(),
            "fill-cap-seg1@unit.test".to_string(),
        ];
        let bodies = Arc::new(AtomicUsize::new(0));
        let bodies_srv = Arc::clone(&bodies);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fill-cap stub");
        let addr = listener.local_addr().expect("fill-cap addr");
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("fill-cap accept");
            let mut reader = BufReader::new(stream.try_clone().expect("clone fill-cap"));
            let mut writer = stream;
            writer
                .write_all(b"200 fill-cap stub ready\r\n")
                .expect("greeting");
            for _ in 0..2 {
                let mut command = String::new();
                if reader.read_line(&mut command).expect("BODY line") == 0 {
                    break;
                }
                bodies_srv.fetch_add(1, Ordering::SeqCst);
                if command.contains("fill-cap-seg0") {
                    writer
                        .write_all(b"222 0 <fill-cap-seg0@unit.test> follows\r\n")
                        .expect("222 seg0");
                    for raw_line in article0.split(|&b| b == b'\n') {
                        let text_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                        if text_line.first() == Some(&b'.') {
                            let _ = writer.write_all(b".");
                        }
                        if writer.write_all(text_line).is_err() {
                            break;
                        }
                        if writer.write_all(b"\r\n").is_err() {
                            break;
                        }
                    }
                    if writer.write_all(b".\r\n").is_err() {
                        break;
                    }
                } else {
                    if writer
                        .write_all(b"222 0 <fill-cap-seg1@unit.test> follows\r\n")
                        .is_err()
                    {
                        break;
                    }
                    let counted_per_line = LINE + 1;
                    let lines = MAX_ARTICLE_BYTES / counted_per_line + 2;
                    let chunk = vec![b'A'; LINE];
                    for _ in 0..lines {
                        if writer.write_all(&chunk).is_err() {
                            break;
                        }
                        if writer.write_all(b"\r\n").is_err() {
                            break;
                        }
                    }
                    let _ = writer.write_all(b".\r\n");
                    break;
                }
            }
        });

        let secret = b"s";
        let token = grant::issue("u", "track-fill-cap-over", 1 + grant::MAX_GRANT_TTL, secret);
        let mut pool = Pool::new(4);
        let mut cache = ContentCache::new();
        let mut meter = crate::meter::MemoryMeter::default();
        let input = PlayInput {
            trace_id: None,
            token: &token,
            track_id: "track-fill-cap-over",
            range: Some("bytes=0-99"),
            server_addr: addr,
            segments: &segments,
            segment_ranges: None,
            cipher_key: 0,
            now_unix: 1,
            up_next: None,
        };
        let resp =
            play(&mut pool, &mut cache, &mut meter, secret, &input).expect("range play must start");
        assert_eq!(resp.status, 206);
        let mut body = Vec::new();
        let mut stream = resp.stream;
        for chunk in stream.by_ref() {
            body.extend_from_slice(&chunk);
        }
        assert_eq!(body, plain0, "client got its full range from segment 0");
        assert!(
            stream.error().is_none(),
            "serving completed without error; got {:?}",
            stream.error()
        );
        assert_eq!(
            bodies.load(Ordering::SeqCst),
            1,
            "only the covering segment was fetched to serve; fill has not run yet"
        );

        let result = stream.finalize(&mut pool, &mut cache, &mut meter);
        assert_eq!(
            result,
            Ok(()),
            "a fill-phase over-cap refusal must not fail a fully-served play"
        );
        assert!(
            bodies.load(Ordering::SeqCst) >= 2,
            "finalize must still attempt the post-range fill"
        );
        let refused = meter
            .events
            .iter()
            .filter(|e| e.kind == MeterKind::SizeRefused)
            .count();
        assert_eq!(refused, 1, "exactly one SizeRefused per refusal");
        assert!(
            !meter.has_kind(MeterKind::ProviderError),
            "an over-cap refusal is never a provider error"
        );
        assert!(
            !meter.has_kind(MeterKind::QuarantineEntered),
            "background fill must not touch the breaker"
        );
        assert!(!pool.quarantined(), "pool stays reusable");
        assert_eq!(pool.in_use(), 0, "the lease is returned");
        assert_eq!(
            pool.idle(),
            0,
            "a connection desynchronized mid-dot-block is dropped, never parked warm"
        );
        assert!(
            cache.get_track("track-fill-cap-over").is_none(),
            "an incomplete fill must not cache a partial track"
        );
        let served: u64 = meter
            .events
            .iter()
            .filter(|e| e.kind == MeterKind::BytesServed)
            .map(|e| e.bytes)
            .sum();
        assert_eq!(served, 100, "the served bytes are still metered");
        server.join().expect("fill-cap stub served");
    }
}
