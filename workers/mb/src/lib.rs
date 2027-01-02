use nntune_logging::{finish_worker_request, Level, LogRecord, Worker as LogWorker, TRACE_HEADER};
use serde::Serialize;
use std::future::Future;

mod api_error;
pub mod art;
use api_error::ApiError;

mod compact;
pub mod replication;

const LOOKUP_CACHE_TTL_S: u32 = 86_400;
const SEARCH_CACHE_TTL_S: u32 = 300;

const RELEASE_RECORDINGS_LIMIT: usize = 1000;

const GROUP_RELEASES_LIMIT: usize = 1000;

const ARTIST_URLS_LIMIT: usize = 100;

const RECORDING_VIDEOS_LIMIT: usize = 500;

const RECORDING_ISRCS_LIMIT: usize = 100;

pub const MAX_PAGE_SIZE: usize = 25;

pub const MAX_SEARCH_OFFSET: u32 = 1_000;

const MAX_QUERY_CHARS: usize = 100;

const MB_DB_BINDING: &str = "MB_DB";
const MB_CACHE_BINDING: &str = "MB_CACHE";

pub const ART_BUCKET_STAGING: &str = "nntunev2-art-staging";
pub const ART_BUCKET_PROD: &str = "nntunev2-art-prod";

pub fn art_bucket_for_env(env: &str) -> Option<&'static str> {
    match env {
        "staging" => Some(ART_BUCKET_STAGING),
        "prod" | "production" => Some(ART_BUCKET_PROD),
        _ => None,
    }
}

pub fn caa_url_for_art(bucket: &str, key: &str) -> String {
    let key = key.trim_start_matches('/');
    format!("r2://{bucket}/{key}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Artist,
    Release,
    Recording,
}

impl Kind {
    pub fn parse(raw: Option<String>) -> Option<Kind> {
        match raw.as_deref() {
            Some("artist") => Some(Kind::Artist),
            Some("release") => Some(Kind::Release),
            Some("recording") => Some(Kind::Recording),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Artist => "artist",
            Kind::Release => "release",
            Kind::Recording => "recording",
        }
    }
}

/// Lookup statement per kind. `$1` is the validated MBID, cast in SQL so
/// the driver only ever binds a string. The parameter is typed `text`
/// (`$1::text::uuid`): a bare `$1::uuid` would make Postgres infer the
/// parameter as `uuid`, which tokio-postgres cannot bind from `&str`
/// ("error serializing parameter 0", every lookup 500s). Casting through
/// `text` keeps the `&str` binding working while the final `::uuid` cast
/// still hits the primary-key index. Selected ids are cast to `text`
/// to keep row decoding free of uuid/timestamp types.
fn lookup_sql(kind: Kind) -> &'static str {
    match kind {
        Kind::Artist => {
            "SELECT mbid::text AS mbid, name, sort_name, type, country::text AS country \
             FROM mb_artist WHERE mbid = $1::text::uuid"
        }
        Kind::Release => {
            "SELECT mbid::text AS mbid, artist_mbid::text AS artist_mbid, title, \
             release_type, year, caa_url \
             FROM mb_release WHERE mbid = $1::text::uuid"
        }
        Kind::Recording => {
            "SELECT r.mbid::text AS mbid, p.mbid::text AS release_mbid, r.title, \
             CASE WHEN p.mbid IS NULL THEN NULL ELSE r.track_no END AS track_no, \
             r.duration_ms, NULL::smallint AS medium_no \
             FROM mb_recording r LEFT JOIN mb_release p ON p.mbid = r.release_mbid \
             WHERE r.mbid = $1::text::uuid"
        }
    }
}

const RELEASE_EXISTS_SQL: &str = "SELECT 1 FROM mb_release WHERE mbid = $1::text::uuid";

const RELEASE_RECORDINGS_SQL: &str = include_str!("release_recordings.sql");

const STATE_READABLE_SQL: &str = "SELECT coalesce(has_table_privilege(\
     to_regclass('mb_cc0_refresh_state'), 'SELECT'), false)";

/// The checkpoint and revision of a mirror whose state row (0121) vouches for its track titles.
const PRINTED_TITLES_SQL: &str = "SELECT s.sequence, (j ->> 'revision')::bigint \
     FROM mb_cc0_refresh_state s, to_jsonb(s) j \
     WHERE s.singleton AND j ->> 'titles_sequence' = s.sequence::text \
       AND j ->> 'revision' IS NOT NULL";

const GROUP_EXISTS_SQL: &str = "SELECT 1 FROM mb_release_group WHERE mbid = $1::text::uuid";

const GROUP_LOOKUP_SQL: &str =
    "SELECT mbid::text AS mbid, name, artist_mbid::text AS artist_mbid, \
     \"type\" AS release_group_type \
     FROM mb_release_group WHERE mbid = $1::text::uuid";

const RELEASE_GROUP_OF_SQL: &str =
    "SELECT release_group_mbid::text AS group_mbid FROM mb_release WHERE mbid = $1::text::uuid";

const GROUP_RELEASES_SQL: &str =
    "SELECT mbid::text AS mbid, artist_mbid::text AS artist_mbid, title, \
     release_type, year, caa_url \
     FROM mb_release WHERE release_group_mbid = $1::text::uuid \
     ORDER BY year NULLS LAST, title ASC, mbid ASC LIMIT 1000";

const ARTIST_EXISTS_SQL: &str = "SELECT 1 FROM mb_artist WHERE mbid = $1::text::uuid";

const ARTIST_URLS_SQL: &str =
    "SELECT u.mbid::text AS url_mbid, u.url AS url, au.link_name AS link_name \
     FROM mb_artist_url au JOIN mb_url u ON u.mbid = au.url_mbid \
     WHERE au.artist_mbid = $1::text::uuid \
     ORDER BY u.url ASC, au.link_name ASC LIMIT 100";

const RECORDING_EXISTS_SQL: &str = "SELECT 1 FROM mb_recording WHERE mbid = $1::text::uuid";

const RECORDING_VIDEOS_SQL: &str =
    "SELECT recording_mbid, url, link_name FROM ( \
     SELECT ru.recording_mbid::text AS recording_mbid, u.url AS url, ru.link_name AS link_name \
     FROM mb_recording_url ru JOIN mb_url u ON u.mbid = ru.url_mbid \
     WHERE ru.recording_mbid = $1::text::uuid AND ru.is_video \
     UNION \
     SELECT CASE WHEN mv.recording_a_mbid = $1::text::uuid THEN mv.recording_b_mbid::text \
     ELSE mv.recording_a_mbid::text END AS recording_mbid, \
     u.url AS url, ru.link_name AS link_name \
     FROM mb_recording_music_video mv \
     JOIN mb_recording_url ru ON ru.recording_mbid = CASE WHEN mv.recording_a_mbid = $1::text::uuid \
     THEN mv.recording_b_mbid ELSE mv.recording_a_mbid END \
     JOIN mb_url u ON u.mbid = ru.url_mbid \
     WHERE (mv.recording_a_mbid = $1::text::uuid OR mv.recording_b_mbid = $1::text::uuid) \
     AND ru.is_video) AS videos \
     ORDER BY recording_mbid ASC, url ASC, link_name ASC LIMIT 500";

const RECORDING_ISRCS_SQL: &str =
    "SELECT isrc FROM mb_recording_isrc WHERE recording_mbid = $1::text::uuid \
     ORDER BY isrc ASC LIMIT 100";

fn search_sql(kind: Kind, limit: u32, offset: u32) -> String {
    let base = match kind {
        Kind::Artist => {
            "SELECT mbid::text AS mbid, name AS label, similarity(name, $1) AS score, \
             NULL::text AS artist_mbid, NULL::text AS artist_name \
             FROM mb_artist WHERE name % $1 \
             ORDER BY score DESC, label ASC, mbid ASC"
        }
        Kind::Release => include_str!("release_search.sql").trim_end(),
        Kind::Recording => {
            "SELECT mbid::text AS mbid, title AS label, similarity(title, $1) AS score, \
             NULL::text AS artist_mbid, NULL::text AS artist_name \
             FROM mb_recording WHERE title % $1 \
             ORDER BY score DESC, label ASC, mbid ASC"
        }
    };
    format!("{base} LIMIT {limit} OFFSET {offset}")
}

pub const SEARCH_SIMILARITY_TIERS: [&str; 4] = ["0.7", "0.5", "0.4", "0.3"];

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait SearchTier {
    async fn page_at(&mut self, floor: &'static str) -> Result<Vec<SearchHit>, RepoError>;
}

pub async fn search_by_tiers<T: SearchTier>(
    tier: &mut T,
    limit: u32,
) -> Result<Vec<SearchHit>, RepoError> {
    let (last, higher) = SEARCH_SIMILARITY_TIERS
        .split_last()
        .expect("SEARCH_SIMILARITY_TIERS is non-empty");
    for floor in higher {
        let hits = tier.page_at(floor).await?;
        if hits.len() >= limit as usize {
            return Ok(hits);
        }
    }
    tier.page_at(last).await
}

/// Server-side bound for the search transaction. Hyperdrive resets the
/// backend between transactions, so the connect-time `statement_timeout`
/// does not reach these statements; a tier outliving the Worker deadline
/// would otherwise hold its pooled backend.
fn search_tx_timeout_sql() -> String {
    format!("SET LOCAL statement_timeout = {DB_OPERATION_DEADLINE_MS}")
}

fn search_floor_sql(floor: &'static str) -> String {
    format!("SET LOCAL pg_trgm.similarity_threshold = {floor}")
}

fn is_valid_mbid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &byte) in bytes.iter().enumerate() {
        match i {
            8 | 13 | 18 | 23 => {
                if byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}

fn normalize_query(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

fn form_decode_component(raw: &str) -> Option<String> {
    fn hex_val(byte: u8) -> Option<u8> {
        match byte {
            b'0'..=b'9' => Some(byte - b'0'),
            b'a'..=b'f' => Some(byte - b'a' + 10),
            b'A'..=b'F' => Some(byte - b'A' + 10),
            _ => None,
        }
    }
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => match (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                (Some(hi), Some(lo)) => {
                    out.push((hi << 4) | lo);
                    i += 3;
                }
                _ => {
                    out.push(b'%');
                    i += 1;
                }
            },
            b'%' => {
                out.push(b'%');
                i += 1;
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8(out).ok()
}

fn form_encode_component(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'*' | b'.' | b'_' | b'-' => {
                out.push(byte as char);
            }
            b' ' => out.push('+'),
            _ => {
                out.push('%');
                out.push(HEX[(byte >> 4) as usize] as char);
                out.push(HEX[(byte & 0x0F) as usize] as char);
            }
        }
    }
    out
}

pub fn canonical_edge_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let scheme = &url[..scheme_end];
    if scheme.is_empty() {
        return url.to_string();
    }
    let rest = &url[scheme_end + 3..];
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..auth_end];
    if authority.is_empty() {
        return url.to_string();
    }
    let remainder = &rest[auth_end..];
    let path_end = remainder.find(['?', '#']).unwrap_or(remainder.len());
    if &remainder[..path_end] != "/v1/mb/search" {
        return url.to_string();
    }
    let after_path = &remainder[path_end..];
    if !after_path.starts_with('?') {
        return url.to_string();
    }
    let query_end = after_path.find('#').unwrap_or(after_path.len());
    let query = &after_path[1..query_end];
    if query.is_empty() {
        return url.to_string();
    }
    let mut params = std::collections::HashMap::new();
    for pair in query.split('&') {
        let (raw_key, raw_value) = match pair.find('=') {
            Some(eq) => (&pair[..eq], &pair[eq + 1..]),
            None => (pair, ""),
        };
        let (Some(key), Some(value)) = (
            form_decode_component(raw_key),
            form_decode_component(raw_value),
        ) else {
            return url.to_string();
        };
        let served = matches!(key.as_str(), "q" | "type" | "limit" | "offset");
        if params.insert(key, value).is_some() && served {
            return url.to_string();
        }
    }
    let Some(raw_q) = params.get("q") else {
        return url.to_string();
    };
    if raw_q.trim().is_empty() {
        return url.to_string();
    }
    let trimmed = raw_q.trim();
    let q_chars = trimmed.chars().count();
    if !(2..=MAX_QUERY_CHARS).contains(&q_chars) {
        return url.to_string();
    }
    if trimmed.chars().any(char::is_control) {
        return url.to_string();
    }
    let Some(kind_str) = params.get("type").map(String::as_str) else {
        return url.to_string();
    };
    if kind_str != "artist" && kind_str != "release" && kind_str != "recording" {
        return url.to_string();
    }
    let effective_limit = match params.get("limit") {
        None => MAX_PAGE_SIZE as u32,
        Some(spelling) => match spelling.parse::<u32>() {
            Ok(0) => return url.to_string(),
            Ok(n) => n.min(MAX_PAGE_SIZE as u32),
            Err(_) => MAX_PAGE_SIZE as u32,
        },
    };
    let effective_offset = match params.get("offset") {
        None => 0,
        Some(spelling) => match spelling.parse::<u32>() {
            Ok(n) => {
                if n > MAX_SEARCH_OFFSET {
                    return url.to_string();
                }
                n
            }
            Err(_) => 0,
        },
    };
    let normalized_q = normalize_query(raw_q);
    format!(
        "{}://{}/v1/mb/search?q={}&type={}&limit={}&offset={}",
        scheme,
        authority,
        form_encode_component(&normalized_q),
        kind_str,
        effective_limit,
        effective_offset
    )
}

fn lookup_cache_key(kind: Kind, mbid: &str) -> String {
    format!("mb:lookup:{}:{}", kind.as_str(), mbid.to_lowercase())
}

fn release_recordings_cache_key(release_mbid: &str, titles: TrackTitles) -> String {
    let key = format!("mb:release-recordings:{}", release_mbid.to_lowercase());
    match titles {
        TrackTitles::Recorded => key,
        TrackTitles::Printed { sequence, revision } => {
            format!("{key}:printed:{sequence}.{revision}")
        }
    }
}

fn release_group_cache_key(mbid: &str) -> String {
    format!("mb:lookup:release-group:{}", mbid.to_lowercase())
}

fn group_releases_cache_key(group_mbid: &str) -> String {
    format!("mb:group-releases:{}", group_mbid.to_lowercase())
}

fn artist_urls_cache_key(artist_mbid: &str) -> String {
    format!("mb:artist-urls:{}", artist_mbid.to_lowercase())
}

fn recording_videos_cache_key(recording_mbid: &str) -> String {
    format!("mb:recording-videos:{}", recording_mbid.to_lowercase())
}

fn recording_isrcs_cache_key(recording_mbid: &str) -> String {
    format!("mb:recording-isrcs:{}", recording_mbid.to_lowercase())
}

fn cache_control(ttl_s: u32) -> String {
    format!("public, max-age={ttl_s}")
}

type WidthCheck = fn(&serde_json::Number) -> bool;

fn number_fits_i16(n: &serde_json::Number) -> bool {
    n.as_i64()
        .is_some_and(|v| v >= i64::from(i16::MIN) && v <= i64::from(i16::MAX))
}

fn number_fits_i32(n: &serde_json::Number) -> bool {
    n.as_i64()
        .is_some_and(|v| v >= i64::from(i32::MIN) && v <= i64::from(i32::MAX))
}

fn cached_lookup_body_is_fresh_shape(kind: Kind, mbid: &str, body: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return false,
    };
    match obj.get("kind") {
        Some(serde_json::Value::String(cached)) if cached == kind.as_str() => {}
        _ => return false,
    }
    match obj.get("mbid") {
        Some(serde_json::Value::String(cached)) if cached.to_lowercase() == mbid.to_lowercase() => {
        }
        _ => return false,
    }
    fn required_str(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> bool {
        matches!(obj.get(key), Some(serde_json::Value::String(_)))
    }
    fn optional_str(obj: &serde_json::Map<String, serde_json::Value>, key: &str) -> bool {
        matches!(
            obj.get(key),
            Some(serde_json::Value::String(_)) | Some(serde_json::Value::Null)
        )
    }
    fn optional_int(
        obj: &serde_json::Map<String, serde_json::Value>,
        key: &str,
        fits: WidthCheck,
    ) -> bool {
        match obj.get(key) {
            Some(serde_json::Value::Number(n)) if fits(n) => true,
            Some(serde_json::Value::Null) => true,
            _ => false,
        }
    }
    match kind {
        Kind::Artist => {
            required_str(obj, "name")
                && required_str(obj, "sort_name")
                && optional_str(obj, "type")
                && optional_str(obj, "country")
        }
        Kind::Release => {
            required_str(obj, "title")
                && optional_str(obj, "artist_mbid")
                && optional_str(obj, "release_type")
                && optional_int(obj, "year", number_fits_i16)
                && optional_str(obj, "caa_url")
        }
        Kind::Recording => {
            required_str(obj, "title")
                && optional_str(obj, "release_mbid")
                && optional_int(obj, "track_no", number_fits_i16)
                && optional_int(obj, "duration_ms", number_fits_i32)
                && optional_int(obj, "medium_no", number_fits_i16)
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Artist {
    pub mbid: String,
    pub name: String,
    pub sort_name: String,
    #[serde(rename = "type")]
    pub artist_type: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Release {
    pub mbid: String,
    pub artist_mbid: Option<String>,
    pub title: String,
    pub release_type: Option<String>,
    pub year: Option<i16>,
    pub caa_url: Option<String>,
}

/// Use printed track titles only when `titles_sequence` matches the checkpoint.
/// Missing or unreadable state falls back to recording titles.
/// Cache by checkpoint and revision so a rename invalidates the list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackTitles {
    Recorded,
    Printed { sequence: i64, revision: i64 },
}

#[derive(Debug, Clone, Serialize)]
pub struct Recording {
    pub mbid: String,
    pub release_mbid: Option<String>,
    pub title: String,
    pub track_no: Option<i16>,
    pub duration_ms: Option<i32>,
    pub medium_no: Option<i16>,
}

#[derive(Debug, Clone)]
pub enum Entity {
    Artist(Artist),
    Release(Release),
    Recording(Recording),
}

impl Entity {
    fn to_json(&self, kind: Kind) -> serde_json::Value {
        let mut value = match self {
            Entity::Artist(a) => serde_json::to_value(a),
            Entity::Release(r) => serde_json::to_value(r),
            Entity::Recording(r) => serde_json::to_value(r),
        }
        .unwrap_or(serde_json::Value::Null);
        if let serde_json::Value::Object(map) = &mut value {
            map.insert(
                "kind".to_string(),
                serde_json::Value::String(kind.as_str().to_string()),
            );
        }
        value
    }
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub mbid: String,
    pub label: String,
    pub score: f32,
    pub artist_mbid: Option<String>,
    pub artist_name: Option<String>,
}

impl SearchHit {
    fn to_json(&self, kind: Kind) -> serde_json::Value {
        let label_key = match kind {
            Kind::Artist => "name",
            Kind::Release | Kind::Recording => "title",
        };
        let mut value = serde_json::json!({
            "mbid": self.mbid,
            label_key: self.label,
            "score": self.score,
        });
        if kind == Kind::Release {
            if let serde_json::Value::Object(map) = &mut value {
                map.insert(
                    "artist_mbid".to_string(),
                    serde_json::json!(self.artist_mbid),
                );
                map.insert(
                    "artist_name".to_string(),
                    serde_json::json!(self.artist_name),
                );
            }
        }
        value
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ReleaseGroup {
    pub mbid: String,
    pub name: String,
    pub artist_mbid: Option<String>,
    #[serde(rename = "type")]
    pub release_group_type: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ArtistUrl {
    pub url_mbid: String,
    pub url: String,
    pub link_name: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct RecordingVideo {
    pub recording_mbid: String,
    pub url: String,
    pub link_name: String,
}

fn release_group_from_row(row: &tokio_postgres::Row) -> Result<ReleaseGroup, RepoError> {
    Ok(ReleaseGroup {
        mbid: row.try_get("mbid").map_err(decode_failed)?,
        name: row.try_get("name").map_err(decode_failed)?,
        artist_mbid: row.try_get("artist_mbid").map_err(decode_failed)?,
        release_group_type: row.try_get("release_group_type").map_err(decode_failed)?,
    })
}

fn artist_url_from_row(row: &tokio_postgres::Row) -> Result<ArtistUrl, RepoError> {
    Ok(ArtistUrl {
        url_mbid: row.try_get("url_mbid").map_err(decode_failed)?,
        url: row.try_get("url").map_err(decode_failed)?,
        link_name: row.try_get("link_name").map_err(decode_failed)?,
    })
}

fn recording_video_from_row(row: &tokio_postgres::Row) -> Result<RecordingVideo, RepoError> {
    Ok(RecordingVideo {
        recording_mbid: row.try_get("recording_mbid").map_err(decode_failed)?,
        url: row.try_get("url").map_err(decode_failed)?,
        link_name: row.try_get("link_name").map_err(decode_failed)?,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RepoStage {
    Connect,
    Query,
    Decode,
    Timeout,
}

impl RepoStage {
    pub fn as_str(self) -> &'static str {
        match self {
            RepoStage::Connect => "connect",
            RepoStage::Query => "query",
            RepoStage::Decode => "decode",
            RepoStage::Timeout => "timeout",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RepoError {
    stage: RepoStage,
}

impl RepoError {
    pub fn new(stage: RepoStage) -> Self {
        RepoError { stage }
    }

    pub fn stage(&self) -> RepoStage {
        self.stage
    }
}

pub const DB_OPERATION_DEADLINE_MS: u64 = 1_500;

pub async fn with_db_deadline<T>(
    budget: std::time::Duration,
    op: impl std::future::Future<Output = Result<T, RepoError>>,
) -> Result<T, RepoError> {
    #[cfg(target_arch = "wasm32")]
    let deadline = worker::Delay::from(budget);
    #[cfg(not(target_arch = "wasm32"))]
    let deadline = futures_timer::Delay::new(budget);
    let mut deadline = std::pin::pin!(deadline);
    let mut op = std::pin::pin!(op);
    std::future::poll_fn(|cx| {
        // A Worker Delay arms on first poll, so poll it before starting
        // I/O. Expiry wins if both become ready together; there is no
        // late completion — the abandoned operation drops below.
        if deadline.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(Err(RepoError::new(RepoStage::Timeout)));
        }
        op.as_mut().poll(cx)
    })
    .await
}

pub async fn budgeted<T>(
    op: impl std::future::Future<Output = Result<T, RepoError>>,
) -> Result<T, RepoError> {
    with_db_deadline(
        std::time::Duration::from_millis(DB_OPERATION_DEADLINE_MS),
        op,
    )
    .await
}

fn query_failed<E>(_: E) -> RepoError {
    RepoError::new(RepoStage::Query)
}

fn decode_failed<E>(_: E) -> RepoError {
    RepoError::new(RepoStage::Decode)
}

pub const DB_FAILED_EVENT: &str = "mb.db.failed";

pub fn db_failed_fields(stage: RepoStage, build_sha: &str) -> serde_json::Value {
    serde_json::json!({"stage": stage.as_str(), "build_sha": build_sha})
}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait MbRepo {
    async fn lookup(&self, kind: Kind, mbid: &str) -> Result<Option<Entity>, RepoError>;
    async fn search(
        &self,
        kind: Kind,
        normalized_q: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SearchHit>, RepoError>;
    /// Read before a release's track list, so its cache key names the titles it holds.
    async fn track_titles(&self) -> TrackTitles {
        TrackTitles::Recorded
    }
    async fn release_recordings(
        &self,
        release_mbid: &str,
        titles: TrackTitles,
    ) -> Result<Option<Vec<Recording>>, RepoError>;
    async fn release_group(&self, mbid: &str) -> Result<Option<ReleaseGroup>, RepoError> {
        let _ = mbid;
        Ok(None)
    }
    async fn group_releases(&self, group_mbid: &str) -> Result<Option<Vec<Release>>, RepoError> {
        let _ = group_mbid;
        Ok(None)
    }
    async fn release_group_of(&self, release_mbid: &str) -> Result<Option<String>, RepoError> {
        let _ = release_mbid;
        Ok(None)
    }
    async fn artist_urls(&self, artist_mbid: &str) -> Result<Option<Vec<ArtistUrl>>, RepoError> {
        let _ = artist_mbid;
        Ok(None)
    }
    async fn recording_videos(
        &self,
        recording_mbid: &str,
    ) -> Result<Option<Vec<RecordingVideo>>, RepoError> {
        let _ = recording_mbid;
        Ok(None)
    }
    async fn recording_isrcs(
        &self,
        recording_mbid: &str,
    ) -> Result<Option<Vec<String>>, RepoError> {
        let _ = recording_mbid;
        Ok(None)
    }
}

#[allow(
    async_fn_in_trait,
    reason = "single-threaded Workers runtime needs no Send bound"
)]
pub trait SuccessCache {
    async fn get(&self, key: &str) -> Option<String>;
    async fn put(&self, key: &str, body: &str, ttl_s: u32);
}

#[derive(Debug, PartialEq, Eq)]
pub struct ApiResponse {
    pub status: u16,
    pub body: String,
    pub cache_ttl: Option<u32>,
}

fn error_response(err: ApiError) -> ApiResponse {
    ApiResponse {
        status: err.status,
        body: err.body_json(),
        cache_ttl: None,
    }
}

fn repo_error_response(err: RepoError) -> ApiResponse {
    match err.stage() {
        RepoStage::Timeout | RepoStage::Connect => error_response(ApiError::service_unavailable()),
        RepoStage::Query | RepoStage::Decode => error_response(ApiError::internal_error()),
    }
}

fn success_response(body: String, ttl_s: u32) -> ApiResponse {
    ApiResponse {
        status: 200,
        body,
        cache_ttl: Some(ttl_s),
    }
}

async fn validated_edge_response<T, E>(
    response: T,
    status: u16,
    body: impl std::future::Future<Output = Result<String, E>>,
    validate: impl FnOnce(&str) -> bool,
) -> Option<T> {
    if status != 200 {
        return None;
    }
    let body = body.await.ok()?;
    validate(&body).then_some(response)
}

fn health_response() -> http::Response<Vec<u8>> {
    http::Response::builder()
        .status(http::StatusCode::OK)
        .header(http::header::CONTENT_TYPE, "application/json")
        .header(http::header::CACHE_CONTROL, "no-store")
        .body(r#"{"ok":true}"#.as_bytes().to_vec())
        .expect("static health response is valid")
}

struct HealthResponseParts {
    status: u16,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn health_response_parts() -> HealthResponseParts {
    let response = health_response();
    HealthResponseParts {
        status: response.status().as_u16(),
        headers: response
            .headers()
            .iter()
            .map(|(name, value)| {
                (
                    name.as_str().to_owned(),
                    value
                        .to_str()
                        .expect("static health header is valid")
                        .to_owned(),
                )
            })
            .collect(),
        body: response.into_body(),
    }
}

pub async fn handle_lookup<R: MbRepo, C: SuccessCache>(
    repo: &R,
    cache: &C,
    kind: Kind,
    mbid: &str,
) -> ApiResponse {
    if !is_valid_mbid(mbid) {
        return error_response(ApiError::invalid_request("invalid mbid (must be UUID)"));
    }
    let key = lookup_cache_key(kind, mbid);
    if let Some(body) = cache.get(&key).await {
        if cached_lookup_body_is_fresh_shape(kind, mbid, &body) {
            return success_response(body, LOOKUP_CACHE_TTL_S);
        }
    }
    match repo.lookup(kind, &mbid.to_lowercase()).await {
        Ok(Some(entity)) => {
            let body = entity.to_json(kind).to_string();
            cache.put(&key, &body, LOOKUP_CACHE_TTL_S).await;
            success_response(body, LOOKUP_CACHE_TTL_S)
        }
        Ok(None) => error_response(ApiError::not_found("not found")),
        Err(err) => repo_error_response(err),
    }
}

fn is_valid_cached_recordings(body: &str, release_mbid: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return false,
    };
    let cached_mbid = match obj.get("release_mbid").and_then(|v| v.as_str()) {
        Some(mbid) => mbid,
        None => return false,
    };
    if !cached_mbid.eq_ignore_ascii_case(release_mbid) {
        return false;
    }
    let recordings = match obj.get("recordings").and_then(|v| v.as_array()) {
        Some(recordings) => recordings,
        None => return false,
    };
    if recordings.len() > RELEASE_RECORDINGS_LIMIT {
        return false;
    }
    for row in recordings {
        let map = match row.as_object() {
            Some(map) => map,
            None => return false,
        };
        match map.get("mbid").and_then(|v| v.as_str()) {
            Some(mbid) if is_valid_mbid(mbid) => {}
            _ => return false,
        }
        if map.get("title").and_then(|v| v.as_str()).is_none() {
            return false;
        }
        if let Some(v) = map.get("release_mbid") {
            if !v.is_null() {
                match v.as_str() {
                    Some(mbid) if is_valid_mbid(mbid) => {}
                    _ => return false,
                }
            }
        }
        let numeric_fields: [(&str, WidthCheck); 3] = [
            ("track_no", number_fits_i16),
            ("duration_ms", number_fits_i32),
            ("medium_no", number_fits_i16),
        ];
        for (key, fits) in numeric_fields {
            match map.get(key) {
                None | Some(serde_json::Value::Null) => {}
                Some(serde_json::Value::Number(n)) if fits(n) => {}
                _ => return false,
            }
        }
    }
    true
}

fn is_valid_isrc_shape(isrc: &str) -> bool {
    let bytes = isrc.as_bytes();
    if bytes.len() != 12 {
        return false;
    }
    bytes[..2].iter().all(|b| b.is_ascii_uppercase())
        && bytes[2..5]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && bytes[5..].iter().all(|b| b.is_ascii_digit())
}

fn cached_group_body_is_fresh_shape(mbid: &str, body: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return false,
    };
    match obj.get("kind") {
        Some(serde_json::Value::String(cached)) if cached == "release_group" => {}
        _ => return false,
    }
    match obj.get("mbid") {
        Some(serde_json::Value::String(cached)) if cached.to_lowercase() == mbid.to_lowercase() => {
        }
        _ => return false,
    }
    if obj.get("name").and_then(|v| v.as_str()).is_none() {
        return false;
    }
    for key in ["artist_mbid", "type"] {
        match obj.get(key) {
            Some(serde_json::Value::String(_)) | Some(serde_json::Value::Null) => {}
            _ => return false,
        }
    }
    true
}

fn is_valid_cached_group_releases(body: &str, group_mbid: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return false,
    };
    match obj.get("release_group_mbid").and_then(|v| v.as_str()) {
        Some(cached) if cached.eq_ignore_ascii_case(group_mbid) => {}
        _ => return false,
    }
    let releases = match obj.get("releases").and_then(|v| v.as_array()) {
        Some(releases) => releases,
        None => return false,
    };
    if releases.len() > GROUP_RELEASES_LIMIT {
        return false;
    }
    for row in releases {
        let map = match row.as_object() {
            Some(map) => map,
            None => return false,
        };
        match map.get("mbid").and_then(|v| v.as_str()) {
            Some(mbid) if is_valid_mbid(mbid) => {}
            _ => return false,
        }
        if map.get("title").and_then(|v| v.as_str()).is_none() {
            return false;
        }
        for key in ["artist_mbid", "release_type", "caa_url"] {
            match map.get(key) {
                None | Some(serde_json::Value::Null) | Some(serde_json::Value::String(_)) => {}
                _ => return false,
            }
        }
        match map.get("year") {
            None | Some(serde_json::Value::Null) => {}
            Some(serde_json::Value::Number(n)) if number_fits_i16(n) => {}
            _ => return false,
        }
    }
    true
}

fn is_valid_cached_artist_urls(body: &str, artist_mbid: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return false,
    };
    match obj.get("artist_mbid").and_then(|v| v.as_str()) {
        Some(cached) if cached.eq_ignore_ascii_case(artist_mbid) => {}
        _ => return false,
    }
    let urls = match obj.get("urls").and_then(|v| v.as_array()) {
        Some(urls) => urls,
        None => return false,
    };
    if urls.len() > ARTIST_URLS_LIMIT {
        return false;
    }
    for row in urls {
        let map = match row.as_object() {
            Some(map) => map,
            None => return false,
        };
        match map.get("url_mbid").and_then(|v| v.as_str()) {
            Some(mbid) if is_valid_mbid(mbid) => {}
            _ => return false,
        }
        for key in ["url", "link_name"] {
            if map.get(key).and_then(|v| v.as_str()).is_none() {
                return false;
            }
        }
    }
    true
}

fn is_valid_cached_recording_videos(body: &str, recording_mbid: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return false,
    };
    match obj.get("recording_mbid").and_then(|v| v.as_str()) {
        Some(cached) if cached.eq_ignore_ascii_case(recording_mbid) => {}
        _ => return false,
    }
    let videos = match obj.get("videos").and_then(|v| v.as_array()) {
        Some(videos) => videos,
        None => return false,
    };
    if videos.len() > RECORDING_VIDEOS_LIMIT {
        return false;
    }
    for row in videos {
        let map = match row.as_object() {
            Some(map) => map,
            None => return false,
        };
        match map.get("recording_mbid").and_then(|v| v.as_str()) {
            Some(mbid) if is_valid_mbid(mbid) => {}
            _ => return false,
        }
        for key in ["url", "link_name"] {
            if map.get(key).and_then(|v| v.as_str()).is_none() {
                return false;
            }
        }
    }
    true
}

fn is_valid_cached_recording_isrcs(body: &str, recording_mbid: &str) -> bool {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return false,
    };
    match obj.get("recording_mbid").and_then(|v| v.as_str()) {
        Some(cached) if cached.eq_ignore_ascii_case(recording_mbid) => {}
        _ => return false,
    }
    let isrcs = match obj.get("isrcs").and_then(|v| v.as_array()) {
        Some(isrcs) => isrcs,
        None => return false,
    };
    if isrcs.len() > RECORDING_ISRCS_LIMIT {
        return false;
    }
    for row in isrcs {
        match row.as_str() {
            Some(isrc) if is_valid_isrc_shape(isrc) => {}
            _ => return false,
        }
    }
    true
}

pub async fn handle_release_recordings<R: MbRepo, C: SuccessCache>(
    repo: &R,
    cache: &C,
    release_mbid: &str,
) -> ApiResponse {
    if !is_valid_mbid(release_mbid) {
        return error_response(ApiError::invalid_request("invalid mbid (must be UUID)"));
    }
    let titles = repo.track_titles().await;
    let key = release_recordings_cache_key(release_mbid, titles);
    if let Some(body) = cache.get(&key).await {
        if is_valid_cached_recordings(&body, release_mbid) {
            return success_response(body, LOOKUP_CACHE_TTL_S);
        }
    }
    let release_mbid = release_mbid.to_lowercase();
    match repo.release_recordings(&release_mbid, titles).await {
        Ok(Some(mut recordings)) => {
            recordings.truncate(RELEASE_RECORDINGS_LIMIT);
            let body = serde_json::json!({
                "release_mbid": release_mbid,
                "recordings": recordings,
            })
            .to_string();
            cache.put(&key, &body, LOOKUP_CACHE_TTL_S).await;
            success_response(body, LOOKUP_CACHE_TTL_S)
        }
        Ok(None) => error_response(ApiError::not_found("not found")),
        Err(err) => repo_error_response(err),
    }
}

pub async fn handle_release_group<R: MbRepo, C: SuccessCache>(
    repo: &R,
    cache: &C,
    mbid: &str,
) -> ApiResponse {
    if !is_valid_mbid(mbid) {
        return error_response(ApiError::invalid_request("invalid mbid (must be UUID)"));
    }
    let key = release_group_cache_key(mbid);
    if let Some(body) = cache.get(&key).await {
        if cached_group_body_is_fresh_shape(mbid, &body) {
            return success_response(body, LOOKUP_CACHE_TTL_S);
        }
    }
    match repo.release_group(&mbid.to_lowercase()).await {
        Ok(Some(group)) => {
            let mut value = serde_json::to_value(&group).unwrap_or(serde_json::Value::Null);
            if let serde_json::Value::Object(map) = &mut value {
                map.insert(
                    "kind".to_string(),
                    serde_json::Value::String("release_group".to_string()),
                );
            }
            let body = value.to_string();
            cache.put(&key, &body, LOOKUP_CACHE_TTL_S).await;
            success_response(body, LOOKUP_CACHE_TTL_S)
        }
        Ok(None) => error_response(ApiError::not_found("not found")),
        Err(err) => repo_error_response(err),
    }
}

pub async fn handle_group_releases<R: MbRepo, C: SuccessCache>(
    repo: &R,
    cache: &C,
    group_mbid: &str,
) -> ApiResponse {
    if !is_valid_mbid(group_mbid) {
        return error_response(ApiError::invalid_request("invalid mbid (must be UUID)"));
    }
    let key = group_releases_cache_key(group_mbid);
    if let Some(body) = cache.get(&key).await {
        if is_valid_cached_group_releases(&body, group_mbid) {
            return success_response(body, LOOKUP_CACHE_TTL_S);
        }
    }
    let group_mbid = group_mbid.to_lowercase();
    match repo.group_releases(&group_mbid).await {
        Ok(Some(mut releases)) => {
            releases.truncate(GROUP_RELEASES_LIMIT);
            let body = serde_json::json!({
                "release_group_mbid": group_mbid,
                "releases": releases,
            })
            .to_string();
            cache.put(&key, &body, LOOKUP_CACHE_TTL_S).await;
            success_response(body, LOOKUP_CACHE_TTL_S)
        }
        Ok(None) => error_response(ApiError::not_found("not found")),
        Err(err) => repo_error_response(err),
    }
}

pub async fn handle_artist_urls<R: MbRepo, C: SuccessCache>(
    repo: &R,
    cache: &C,
    artist_mbid: &str,
) -> ApiResponse {
    if !is_valid_mbid(artist_mbid) {
        return error_response(ApiError::invalid_request("invalid mbid (must be UUID)"));
    }
    let key = artist_urls_cache_key(artist_mbid);
    if let Some(body) = cache.get(&key).await {
        if is_valid_cached_artist_urls(&body, artist_mbid) {
            return success_response(body, LOOKUP_CACHE_TTL_S);
        }
    }
    let artist_mbid = artist_mbid.to_lowercase();
    match repo.artist_urls(&artist_mbid).await {
        Ok(Some(mut urls)) => {
            urls.truncate(ARTIST_URLS_LIMIT);
            let body = serde_json::json!({
                "artist_mbid": artist_mbid,
                "urls": urls,
            })
            .to_string();
            cache.put(&key, &body, LOOKUP_CACHE_TTL_S).await;
            success_response(body, LOOKUP_CACHE_TTL_S)
        }
        Ok(None) => error_response(ApiError::not_found("not found")),
        Err(err) => repo_error_response(err),
    }
}

pub async fn handle_recording_videos<R: MbRepo, C: SuccessCache>(
    repo: &R,
    cache: &C,
    recording_mbid: &str,
) -> ApiResponse {
    if !is_valid_mbid(recording_mbid) {
        return error_response(ApiError::invalid_request("invalid mbid (must be UUID)"));
    }
    let key = recording_videos_cache_key(recording_mbid);
    if let Some(body) = cache.get(&key).await {
        if is_valid_cached_recording_videos(&body, recording_mbid) {
            return success_response(body, LOOKUP_CACHE_TTL_S);
        }
    }
    let recording_mbid = recording_mbid.to_lowercase();
    match repo.recording_videos(&recording_mbid).await {
        Ok(Some(mut videos)) => {
            videos.truncate(RECORDING_VIDEOS_LIMIT);
            let body = serde_json::json!({
                "recording_mbid": recording_mbid,
                "videos": videos,
            })
            .to_string();
            cache.put(&key, &body, LOOKUP_CACHE_TTL_S).await;
            success_response(body, LOOKUP_CACHE_TTL_S)
        }
        Ok(None) => error_response(ApiError::not_found("not found")),
        Err(err) => repo_error_response(err),
    }
}

pub async fn handle_recording_isrcs<R: MbRepo, C: SuccessCache>(
    repo: &R,
    cache: &C,
    recording_mbid: &str,
) -> ApiResponse {
    if !is_valid_mbid(recording_mbid) {
        return error_response(ApiError::invalid_request("invalid mbid (must be UUID)"));
    }
    let key = recording_isrcs_cache_key(recording_mbid);
    if let Some(body) = cache.get(&key).await {
        if is_valid_cached_recording_isrcs(&body, recording_mbid) {
            return success_response(body, LOOKUP_CACHE_TTL_S);
        }
    }
    let recording_mbid = recording_mbid.to_lowercase();
    match repo.recording_isrcs(&recording_mbid).await {
        Ok(Some(mut isrcs)) => {
            isrcs.truncate(RECORDING_ISRCS_LIMIT);
            let body = serde_json::json!({
                "recording_mbid": recording_mbid,
                "isrcs": isrcs,
            })
            .to_string();
            cache.put(&key, &body, LOOKUP_CACHE_TTL_S).await;
            success_response(body, LOOKUP_CACHE_TTL_S)
        }
        Ok(None) => error_response(ApiError::not_found("not found")),
        Err(err) => repo_error_response(err),
    }
}

fn empty_query_response() -> ApiResponse {
    error_response(ApiError::by_code(
        "MB_SEARCH_EMPTY_QUERY",
        "search query must not be empty",
    ))
}

fn search_paged_cache_key(kind: Kind, normalized_q: &str, limit: u32, offset: u32) -> String {
    format!(
        "mb:search:{}:{normalized_q}:{limit}:{offset}",
        kind.as_str()
    )
}

fn is_valid_cached_search(
    body: &str,
    kind: Kind,
    normalized_q: &str,
    effective_limit: u32,
    effective_offset: u32,
) -> bool {
    let value: serde_json::Value = match serde_json::from_str(body) {
        Ok(value) => value,
        Err(_) => return false,
    };
    let obj = match value.as_object() {
        Some(obj) => obj,
        None => return false,
    };
    if obj.get("q").and_then(|v| v.as_str()) != Some(normalized_q) {
        return false;
    }
    if obj.get("type").and_then(|v| v.as_str()) != Some(kind.as_str()) {
        return false;
    }
    if obj.get("limit").and_then(|v| v.as_u64()) != Some(u64::from(effective_limit)) {
        return false;
    }
    if obj.get("offset").and_then(|v| v.as_u64()) != Some(u64::from(effective_offset)) {
        return false;
    }
    let results = match obj.get("results").and_then(|v| v.as_array()) {
        Some(results) => results,
        None => return false,
    };
    if results.len() > effective_limit as usize {
        return false;
    }
    let label_key = match kind {
        Kind::Artist => "name",
        Kind::Release | Kind::Recording => "title",
    };
    for hit in results {
        let map = match hit.as_object() {
            Some(map) => map,
            None => return false,
        };
        match map.get("mbid").and_then(|v| v.as_str()) {
            Some(mbid) if is_valid_mbid(mbid) => {}
            _ => return false,
        }
        if map.get("score").is_none_or(|v| !v.is_number()) {
            return false;
        }
        if map.get(label_key).and_then(|v| v.as_str()).is_none() {
            return false;
        }
        if kind == Kind::Release {
            for key in ["artist_mbid", "artist_name"] {
                match map.get(key) {
                    None | Some(serde_json::Value::Null) | Some(serde_json::Value::String(_)) => {}
                    _ => return false,
                }
            }
        }
    }
    true
}

pub async fn handle_search_paged<R: MbRepo, C: SuccessCache>(
    repo: &R,
    cache: &C,
    raw_kind: Option<String>,
    raw_q: &str,
    limit: Option<u32>,
    offset: Option<u32>,
) -> ApiResponse {
    if raw_q.trim().is_empty() {
        return empty_query_response();
    }
    let q = raw_q.trim();
    let q_chars = q.chars().count();
    if q_chars < 2 {
        return error_response(ApiError::invalid_request("query too short (min 2 chars)"));
    }
    if q_chars > MAX_QUERY_CHARS {
        return error_response(ApiError::invalid_request("query too long (max 100 chars)"));
    }
    if q.chars().any(char::is_control) {
        return error_response(ApiError::invalid_request(
            "query contains control characters",
        ));
    }
    let kind = match Kind::parse(raw_kind) {
        Some(kind) => kind,
        None => {
            return error_response(ApiError::invalid_request(
                "type must be one of artist|release|recording",
            ))
        }
    };
    let effective_limit = match limit {
        None => MAX_PAGE_SIZE as u32,
        Some(0) => return error_response(ApiError::invalid_request("limit must be 1..=25")),
        Some(n) => n.min(MAX_PAGE_SIZE as u32),
    };
    let effective_offset = offset.unwrap_or(0);
    let normalized_q = normalize_query(q);
    if effective_offset > MAX_SEARCH_OFFSET {
        let body = serde_json::json!({
            "q": normalized_q,
            "type": kind.as_str(),
            "limit": effective_limit,
            "offset": effective_offset,
            "results": [],
        })
        .to_string();
        return success_response(body, SEARCH_CACHE_TTL_S);
    }
    let key = search_paged_cache_key(kind, &normalized_q, effective_limit, effective_offset);
    if let Some(body) = cache.get(&key).await {
        if is_valid_cached_search(
            &body,
            kind,
            &normalized_q,
            effective_limit,
            effective_offset,
        ) {
            return success_response(body, SEARCH_CACHE_TTL_S);
        }
    }
    match repo
        .search(kind, &normalized_q, effective_limit, effective_offset)
        .await
    {
        Ok(mut hits) => {
            hits.truncate(effective_limit as usize);
            let results: Vec<serde_json::Value> =
                hits.iter().map(|hit| hit.to_json(kind)).collect();
            let body = serde_json::json!({
                "q": normalized_q,
                "type": kind.as_str(),
                "limit": effective_limit,
                "offset": effective_offset,
                "results": results,
            })
            .to_string();
            cache.put(&key, &body, SEARCH_CACHE_TTL_S).await;
            success_response(body, SEARCH_CACHE_TTL_S)
        }
        Err(err) => repo_error_response(err),
    }
}

mod http_layer {
    use super::*;
    use worker::kv::KvStore;
    use worker::{
        console_log, Cache, Env, Headers, Request, Response, ResponseBody, Result as WorkerResult,
        RouteContext,
    };

    pub(super) fn inbound_trace_id(req: &Request) -> String {
        if !req
            .url()
            .is_ok_and(|url| url.host_str() == Some("mb-api.invalid"))
        {
            let ray = req.headers().get("cf-ray").ok().flatten();
            return nntune_logging::resolve_request_trace(ray.as_deref(), None);
        }
        let header = req
            .headers()
            .get(nntune_logging::TRACE_HEADER)
            .ok()
            .flatten();
        nntune_logging::resolve_trace_id(header.as_deref())
    }

    fn env_string(env: &Env, name: &str) -> Option<String> {
        env.secret(name)
            .ok()
            .map(|s| s.to_string())
            .or_else(|| env.var(name).ok().map(|s| s.to_string()))
            .filter(|s| !s.is_empty())
    }

    pub(super) fn build_sha_from_env(env: &Env) -> String {
        nntune_logging::parse_build_sha(env_string(env, "BUILD_SHA").as_deref())
    }

    fn emit(level: Level, trace_id: &str, event: &str, fields: serde_json::Value) {
        let ts_millis = worker::Date::now().as_millis();
        let Ok(field_map) = nntune_logging::fields_from_json(fields) else {
            return;
        };
        let Ok(record) =
            LogRecord::new(LogWorker::Mb, level, trace_id, event, field_map, ts_millis)
        else {
            return;
        };
        console_log!("{}", record.to_json_line());
    }

    pub(crate) fn outcome_level(status: u16) -> Level {
        match status {
            200 => Level::Info,
            400 | 404 => Level::Warn,
            _ => Level::Error,
        }
    }

    fn with_trace(response: Response, trace_id: &str) -> Response {
        let headers = response.headers().clone();
        let _ = headers.append(nntune_logging::TRACE_HEADER, trace_id);
        response.with_headers(headers)
    }

    enum EdgeCache {
        Kv(KvStore),
        Noop,
    }

    impl EdgeCache {
        fn from_env(env: &Env) -> Self {
            match env.kv(MB_CACHE_BINDING) {
                Ok(kv) => EdgeCache::Kv(kv),
                Err(_) => EdgeCache::Noop,
            }
        }
    }

    impl SuccessCache for EdgeCache {
        async fn get(&self, key: &str) -> Option<String> {
            match self {
                EdgeCache::Kv(kv) => kv.get(key).text().await.ok().flatten(),
                EdgeCache::Noop => None,
            }
        }

        async fn put(&self, key: &str, body: &str, ttl_s: u32) {
            if let EdgeCache::Kv(kv) = self {
                // KV expiration_ttl minimum is 60s; both TTLs exceed it.
                let _ = match kv.put(key, body) {
                    Ok(builder) => builder.expiration_ttl(u64::from(ttl_s)).execute().await,
                    Err(_) => return,
                };
            }
        }
    }

    pub(super) struct PgRepo {
        env: Env,
        trace_id: String,
    }

    impl PgRepo {
        fn db_budget() -> std::time::Duration {
            std::time::Duration::from_millis(DB_OPERATION_DEADLINE_MS)
        }

        fn emit_db_failed(&self, stage: RepoStage) {
            emit(
                Level::Error,
                &self.trace_id,
                DB_FAILED_EVENT,
                db_failed_fields(stage, &build_sha_from_env(&self.env)),
            );
        }

        async fn connect(&self) -> Result<compact::Mirror, RepoError> {
            let hyperdrive = self
                .env
                .hyperdrive(MB_DB_BINDING)
                .map_err(|_| RepoError::new(RepoStage::Connect))?;
            let socket = worker::Socket::builder()
                .secure_transport(worker::SecureTransport::StartTls)
                .connect(hyperdrive.host(), hyperdrive.port())
                .map_err(|_| RepoError::new(RepoStage::Connect))?;
            let config: tokio_postgres::Config = hyperdrive
                .connection_string()
                .parse()
                .map_err(|_| RepoError::new(RepoStage::Connect))?;
            let trace_id = self.trace_id.clone();
            let build_sha = build_sha_from_env(&self.env);
            let raw = async {
                let (client, connection) = config
                    .connect_raw(socket, worker::postgres_tls::PassthroughTls)
                    .await
                    .map_err(|_| RepoError::new(RepoStage::Connect))?;
                wasm_bindgen_futures::spawn_local(async move {
                    if connection.await.is_err() {
                        emit(
                            Level::Error,
                            &trace_id,
                            "mb.db.connect_failed",
                            serde_json::json!({"stage": "connect", "build_sha": build_sha}),
                        );
                    }
                });
                client
                    .batch_execute(&format!(
                        "SET statement_timeout = {}",
                        DB_OPERATION_DEADLINE_MS
                    ))
                    .await
                    .map_err(|_| RepoError::new(RepoStage::Connect))?;
                compact::Mirror::open(client)
                    .await
                    .map_err(|_| RepoError::new(RepoStage::Connect))
            };
            with_db_deadline(Self::db_budget(), raw).await
        }
        pub(super) async fn track_titles(client: &compact::Mirror) -> TrackTitles {
            let state = async {
                if !client.checkpoint_readable().await.ok()? {
                    return None;
                }
                let row = client
                    .query_opt(compact::PRINTED_TITLES, &[])
                    .await
                    .ok()??;
                Some(TrackTitles::Printed {
                    sequence: row.try_get(0).ok()?,
                    revision: row.try_get(1).ok()?,
                })
            };
            let state = with_db_deadline(Self::db_budget(), async { Ok(state.await) }).await;
            state.ok().flatten().unwrap_or(TrackTitles::Recorded)
        }

        pub(super) async fn release_recordings_mirror(
            client: &compact::Mirror,
            release_mbid: &str,
            titles: TrackTitles,
        ) -> Result<Option<Vec<Recording>>, RepoError> {
            let printed = matches!(titles, TrackTitles::Printed { .. });
            let exists = with_db_deadline(Self::db_budget(), async {
                client
                    .query_opt(compact::RELEASE_EXISTS, &[&release_mbid])
                    .await
                    .map_err(|_| RepoError::new(RepoStage::Query))
            })
            .await?;
            if exists.is_none() {
                return Ok(None);
            }
            let rows = with_db_deadline(Self::db_budget(), async {
                client
                    .query(compact::RELEASE_RECORDINGS, &[&release_mbid, &printed])
                    .await
                    .map_err(|_| RepoError::new(RepoStage::Query))
            })
            .await?;
            let recordings = rows
                .iter()
                .map(recording_from_row)
                .collect::<Result<_, _>>()?;
            Ok(Some(recordings))
        }
    }

    impl MbRepo for PgRepo {
        async fn track_titles(&self) -> TrackTitles {
            match self.connect().await {
                Ok(client) => Self::track_titles(&client).await,
                Err(_) => TrackTitles::Recorded,
            }
        }

        async fn lookup(&self, kind: Kind, mbid: &str) -> Result<Option<Entity>, RepoError> {
            let outcome: Result<Option<Entity>, RepoError> = async {
                let client = self.connect().await?;
                let row = with_db_deadline(Self::db_budget(), async {
                    client
                        .query_opt(compact::lookup(kind), &[&mbid])
                        .await
                        .map_err(|_| RepoError::new(RepoStage::Query))
                })
                .await?;
                row.map(|row| entity_from_row(kind, &row)).transpose()
            }
            .await;
            if let Err(err) = &outcome {
                self.emit_db_failed(err.stage());
            }
            outcome
        }

        async fn search(
            &self,
            kind: Kind,
            normalized_q: &str,
            limit: u32,
            offset: u32,
        ) -> Result<Vec<SearchHit>, RepoError> {
            let outcome: Result<Vec<SearchHit>, RepoError> = async {
                let mut client = self.connect().await?;
                let search = search_mirror(&mut client, kind, normalized_q, limit, offset);
                with_db_deadline(Self::db_budget(), search).await
            }
            .await;
            if let Err(err) = &outcome {
                self.emit_db_failed(err.stage());
            }
            outcome
        }

        async fn release_recordings(
            &self,
            release_mbid: &str,
            titles: TrackTitles,
        ) -> Result<Option<Vec<Recording>>, RepoError> {
            let outcome = match self.connect().await {
                Ok(client) => Self::release_recordings_mirror(&client, release_mbid, titles).await,
                Err(error) => Err(error),
            };
            if let Err(err) = &outcome {
                self.emit_db_failed(err.stage());
            }
            outcome
        }

        async fn release_group(&self, mbid: &str) -> Result<Option<ReleaseGroup>, RepoError> {
            let outcome: Result<Option<ReleaseGroup>, RepoError> = async {
                let client = self.connect().await?;
                let row = budgeted(async {
                    client
                        .query_opt(compact::GROUP_LOOKUP, &[&mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                row.map(|row| release_group_from_row(&row)).transpose()
            }
            .await;
            if let Err(err) = &outcome {
                let stage = err.stage();
                self.emit_db_failed(stage);
            }
            outcome
        }

        async fn group_releases(
            &self,
            group_mbid: &str,
        ) -> Result<Option<Vec<Release>>, RepoError> {
            let outcome: Result<Option<Vec<Release>>, RepoError> = async {
                let client = self.connect().await?;
                let exists = budgeted(async {
                    client
                        .query_opt(compact::GROUP_EXISTS, &[&group_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                if exists.is_none() {
                    return Ok(None);
                }
                let rows = budgeted(async {
                    client
                        .query(compact::GROUP_RELEASES, &[&group_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                let releases = rows
                    .iter()
                    .map(|row| match entity_from_row(Kind::Release, row)? {
                        Entity::Release(release) => Ok(release),
                        _ => Err(decode_failed(())),
                    })
                    .collect::<Result<_, _>>()?;
                Ok(Some(releases))
            }
            .await;
            if let Err(err) = &outcome {
                let stage = err.stage();
                self.emit_db_failed(stage);
            }
            outcome
        }

        async fn release_group_of(&self, release_mbid: &str) -> Result<Option<String>, RepoError> {
            let outcome: Result<Option<String>, RepoError> = async {
                let client = self.connect().await?;
                let row = budgeted(async {
                    client
                        .query_opt(compact::RELEASE_GROUP_OF, &[&release_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                row.map(|row| row.try_get("group_mbid").map_err(decode_failed))
                    .transpose()
                    .map(Option::flatten)
            }
            .await;
            if let Err(err) = &outcome {
                let stage = err.stage();
                self.emit_db_failed(stage);
            }
            outcome
        }

        async fn artist_urls(
            &self,
            artist_mbid: &str,
        ) -> Result<Option<Vec<ArtistUrl>>, RepoError> {
            let outcome: Result<Option<Vec<ArtistUrl>>, RepoError> = async {
                let client = self.connect().await?;
                let exists = budgeted(async {
                    client
                        .query_opt(compact::ARTIST_EXISTS, &[&artist_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                if exists.is_none() {
                    return Ok(None);
                }
                let rows = budgeted(async {
                    client
                        .query(compact::ARTIST_URLS, &[&artist_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                let urls = rows
                    .iter()
                    .map(artist_url_from_row)
                    .collect::<Result<_, _>>()?;
                Ok(Some(urls))
            }
            .await;
            if let Err(err) = &outcome {
                let stage = err.stage();
                self.emit_db_failed(stage);
            }
            outcome
        }

        async fn recording_videos(
            &self,
            recording_mbid: &str,
        ) -> Result<Option<Vec<RecordingVideo>>, RepoError> {
            let outcome: Result<Option<Vec<RecordingVideo>>, RepoError> = async {
                let client = self.connect().await?;
                let exists = budgeted(async {
                    client
                        .query_opt(compact::RECORDING_EXISTS, &[&recording_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                if exists.is_none() {
                    return Ok(None);
                }
                let rows = budgeted(async {
                    client
                        .query(compact::RECORDING_VIDEOS, &[&recording_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                let videos = rows
                    .iter()
                    .map(recording_video_from_row)
                    .collect::<Result<_, _>>()?;
                Ok(Some(videos))
            }
            .await;
            if let Err(err) = &outcome {
                let stage = err.stage();
                self.emit_db_failed(stage);
            }
            outcome
        }

        async fn recording_isrcs(
            &self,
            recording_mbid: &str,
        ) -> Result<Option<Vec<String>>, RepoError> {
            let outcome: Result<Option<Vec<String>>, RepoError> = async {
                let client = self.connect().await?;
                let exists = budgeted(async {
                    client
                        .query_opt(compact::RECORDING_EXISTS, &[&recording_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                if exists.is_none() {
                    return Ok(None);
                }
                let rows = budgeted(async {
                    client
                        .query(compact::RECORDING_ISRCS, &[&recording_mbid])
                        .await
                        .map_err(query_failed)
                })
                .await?;
                let isrcs = rows
                    .iter()
                    .map(|row| row.try_get("isrc").map_err(decode_failed))
                    .collect::<Result<_, _>>()?;
                Ok(Some(isrcs))
            }
            .await;
            if let Err(err) = &outcome {
                let stage = err.stage();
                self.emit_db_failed(stage);
            }
            outcome
        }
    }

    fn entity_from_row(kind: Kind, row: &tokio_postgres::Row) -> Result<Entity, RepoError> {
        let entity = match kind {
            Kind::Artist => Entity::Artist(Artist {
                mbid: row
                    .try_get("mbid")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                name: row
                    .try_get("name")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                sort_name: row
                    .try_get("sort_name")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                artist_type: row
                    .try_get("type")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                country: row
                    .try_get("country")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
            }),
            Kind::Release => Entity::Release(Release {
                mbid: row
                    .try_get("mbid")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                artist_mbid: row
                    .try_get("artist_mbid")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                title: row
                    .try_get("title")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                release_type: row
                    .try_get("release_type")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                year: row
                    .try_get("year")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
                caa_url: row
                    .try_get("caa_url")
                    .map_err(|_| RepoError::new(RepoStage::Decode))?,
            }),
            Kind::Recording => Entity::Recording(recording_from_row(row)?),
        };
        Ok(entity)
    }

    fn recording_from_row(row: &tokio_postgres::Row) -> Result<Recording, RepoError> {
        Ok(Recording {
            mbid: row
                .try_get("mbid")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            release_mbid: row
                .try_get("release_mbid")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            title: row
                .try_get("title")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            track_no: row
                .try_get("track_no")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            duration_ms: row
                .try_get("duration_ms")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            medium_no: row
                .try_get("medium_no")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
        })
    }

    pub(super) async fn search_mirror(
        client: &mut compact::Mirror,
        kind: Kind,
        normalized_q: &str,
        limit: u32,
        offset: u32,
    ) -> Result<Vec<SearchHit>, RepoError> {
        struct PgSearchTier<'a, 'c> {
            tx: &'a tokio_postgres::Transaction<'c>,
            statement: &'a tokio_postgres::Statement,
            normalized_q: &'a str,
            layout_error: bool,
        }

        impl SearchTier for PgSearchTier<'_, '_> {
            async fn page_at(&mut self, floor: &'static str) -> Result<Vec<SearchHit>, RepoError> {
                self.tx
                    .batch_execute(&search_floor_sql(floor))
                    .await
                    .map_err(query_failed)?;
                let rows = self
                    .tx
                    .query(self.statement, &[&self.normalized_q])
                    .await
                    .map_err(|error| {
                        self.layout_error = compact::Mirror::is_layout_error(&error);
                        RepoError::new(RepoStage::Query)
                    })?;
                rows.iter().map(hit_from_row).collect()
            }
        }

        let [row, packed] = compact::search(kind, limit, offset);
        loop {
            let is_packed = client.is_packed();
            let sql = if is_packed { &packed } else { &row };
            let tx = client
                .build_transaction()
                .read_only(true)
                .start()
                .await
                .map_err(query_failed)?;
            tx.batch_execute(&search_tx_timeout_sql())
                .await
                .map_err(query_failed)?;

            let error = match tx.prepare(sql.as_str()).await {
                Ok(statement) => {
                    let mut tier = PgSearchTier {
                        tx: &tx,
                        statement: &statement,
                        normalized_q,
                        layout_error: false,
                    };
                    match search_by_tiers(&mut tier, limit).await {
                        Ok(hits) => {
                            tx.commit().await.map_err(query_failed)?;
                            return Ok(hits);
                        }
                        Err(error) if is_packed && tier.layout_error => error,
                        Err(error) => return Err(error),
                    }
                }
                Err(error) if is_packed && compact::Mirror::is_layout_error(&error) => {
                    query_failed(error)
                }
                Err(error) => return Err(query_failed(error)),
            };
            // The marker probe must run outside the failed search transaction.
            tx.rollback().await.map_err(query_failed)?;
            if !client.confirm_rollback().await {
                return Err(error);
            }
        }
    }

    fn hit_from_row(row: &tokio_postgres::Row) -> Result<SearchHit, RepoError> {
        Ok(SearchHit {
            mbid: row
                .try_get("mbid")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            label: row
                .try_get("label")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            score: row
                .try_get("score")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            artist_mbid: row
                .try_get("artist_mbid")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
            artist_name: row
                .try_get("artist_name")
                .map_err(|_| RepoError::new(RepoStage::Decode))?,
        })
    }

    fn json_headers(cache_ttl: Option<u32>) -> WorkerResult<Headers> {
        let headers = Headers::new();
        headers.append("content-type", "application/json; charset=utf-8")?;
        match cache_ttl {
            Some(ttl) => headers.append("cache-control", &cache_control(ttl))?,
            None => headers.append("cache-control", "no-store")?,
        }
        Ok(headers)
    }

    pub(super) fn render(api: &ApiResponse) -> WorkerResult<Response> {
        Ok(
            Response::from_body(ResponseBody::Body(api.body.clone().into_bytes()))?
                .with_status(api.status)
                .with_headers(json_headers(api.cache_ttl)?),
        )
    }

    async fn serve(req_url: String, api: ApiResponse, trace_id: &str) -> WorkerResult<Response> {
        let response = with_trace(render(&api)?, trace_id);
        if api.cache_ttl.is_some() {
            let edge_copy = render(&api)?;
            let _ = Cache::default()
                .put(canonical_edge_url(&req_url), edge_copy)
                .await;
        }
        Ok(response)
    }

    async fn edge_hit(req: &Request, validate: impl FnOnce(&str) -> bool) -> Option<Response> {
        let url = req.url().ok()?.to_string();
        let mut hit = Cache::default()
            .get(canonical_edge_url(&url), false)
            .await
            .ok()
            .flatten()?;
        let status = hit.status_code();
        // Deploys need not evict old edge entries. Apply the same DTO check as
        // KV before serving them; read a clone so valid responses keep their
        // body, headers and remaining edge TTL unchanged.
        let mut copy = hit.cloned().ok()?;
        validated_edge_response(hit, status, copy.text(), validate).await
    }

    pub async fn lookup_route(
        kind: Kind,
        req: &Request,
        ctx: &RouteContext<()>,
    ) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(&ctx.env);
        let mbid = ctx.param("mbid").map(String::as_str).unwrap_or("");
        if let Some(hit) = edge_hit(req, |body| {
            is_valid_mbid(mbid) && cached_lookup_body_is_fresh_shape(kind, mbid, body)
        })
        .await
        {
            emit(
                Level::Info,
                &trace_id,
                "mb.lookup.completed",
                serde_json::json!({"kind": kind.as_str(), "status_code": 200, "cache": "edge", "build_sha": build_sha}),
            );
            return Ok(with_trace(hit, &trace_id));
        }
        let repo = PgRepo {
            env: ctx.env.clone(),
            trace_id: trace_id.clone(),
        };
        let cache = EdgeCache::from_env(&ctx.env);
        let api = handle_lookup(&repo, &cache, kind, mbid).await;
        emit(
            outcome_level(api.status),
            &trace_id,
            "mb.lookup.completed",
            serde_json::json!({"kind": kind.as_str(), "status_code": api.status, "build_sha": build_sha}),
        );
        serve(req.url()?.to_string(), api, &trace_id).await
    }

    pub async fn release_recordings_route(
        req: &Request,
        ctx: &RouteContext<()>,
    ) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(&ctx.env);
        let mbid = ctx.param("mbid").map(String::as_str).unwrap_or("");
        if let Some(hit) = edge_hit(req, |body| {
            is_valid_mbid(mbid) && is_valid_cached_recordings(body, mbid)
        })
        .await
        {
            emit(
                Level::Info,
                &trace_id,
                "mb.release_recordings.completed",
                serde_json::json!({"status_code": 200, "cache": "edge", "build_sha": build_sha}),
            );
            return Ok(with_trace(hit, &trace_id));
        }
        let repo = PgRepo {
            env: ctx.env.clone(),
            trace_id: trace_id.clone(),
        };
        let cache = EdgeCache::from_env(&ctx.env);
        let api = handle_release_recordings(&repo, &cache, mbid).await;
        emit(
            outcome_level(api.status),
            &trace_id,
            "mb.release_recordings.completed",
            serde_json::json!({"status_code": api.status, "build_sha": build_sha}),
        );
        serve(req.url()?.to_string(), api, &trace_id).await
    }

    pub async fn release_group_route(
        req: &Request,
        ctx: &RouteContext<()>,
    ) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(&ctx.env);
        let mbid = ctx.param("mbid").map(String::as_str).unwrap_or("");
        if let Some(hit) = edge_hit(req, |body| {
            is_valid_mbid(mbid) && cached_group_body_is_fresh_shape(mbid, body)
        })
        .await
        {
            emit(
                Level::Info,
                &trace_id,
                "mb.release_group.completed",
                serde_json::json!({"kind": "release_group", "status_code": 200, "cache": "edge", "build_sha": build_sha}),
            );
            return Ok(with_trace(hit, &trace_id));
        }
        let repo = PgRepo {
            env: ctx.env.clone(),
            trace_id: trace_id.clone(),
        };
        let cache = EdgeCache::from_env(&ctx.env);
        let api = handle_release_group(&repo, &cache, mbid).await;
        emit(
            outcome_level(api.status),
            &trace_id,
            "mb.release_group.completed",
            serde_json::json!({"kind": "release_group", "status_code": api.status, "build_sha": build_sha}),
        );
        serve(req.url()?.to_string(), api, &trace_id).await
    }

    pub async fn group_releases_route(
        req: &Request,
        ctx: &RouteContext<()>,
    ) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(&ctx.env);
        let mbid = ctx.param("mbid").map(String::as_str).unwrap_or("");
        if let Some(hit) = edge_hit(req, |body| {
            is_valid_mbid(mbid) && is_valid_cached_group_releases(body, mbid)
        })
        .await
        {
            emit(
                Level::Info,
                &trace_id,
                "mb.group_releases.completed",
                serde_json::json!({"status_code": 200, "cache": "edge", "build_sha": build_sha}),
            );
            return Ok(with_trace(hit, &trace_id));
        }
        let repo = PgRepo {
            env: ctx.env.clone(),
            trace_id: trace_id.clone(),
        };
        let cache = EdgeCache::from_env(&ctx.env);
        let api = handle_group_releases(&repo, &cache, mbid).await;
        emit(
            outcome_level(api.status),
            &trace_id,
            "mb.group_releases.completed",
            serde_json::json!({"status_code": api.status, "build_sha": build_sha}),
        );
        serve(req.url()?.to_string(), api, &trace_id).await
    }

    pub(super) async fn art_artist_links(env: &Env, mbid: &str) -> WorkerResult<Vec<ArtistUrl>> {
        let repo = PgRepo {
            env: env.clone(),
            trace_id: "art-artist".into(),
        };
        repo.artist_urls(mbid)
            .await
            .map(Option::unwrap_or_default)
            .map_err(|_| worker::Error::RustError("mirror artist links unavailable".into()))
    }

    pub(super) async fn art_release_group(env: &Env, mbid: &str) -> WorkerResult<Option<String>> {
        let repo = PgRepo {
            env: env.clone(),
            trace_id: "art-release-group".into(),
        };
        repo.release_group_of(mbid)
            .await
            .map_err(|_| worker::Error::RustError("mirror release group unavailable".into()))
    }

    pub async fn artist_urls_route(
        req: &Request,
        ctx: &RouteContext<()>,
    ) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(&ctx.env);
        let mbid = ctx.param("mbid").map(String::as_str).unwrap_or("");
        if let Some(hit) = edge_hit(req, |body| {
            is_valid_mbid(mbid) && is_valid_cached_artist_urls(body, mbid)
        })
        .await
        {
            emit(
                Level::Info,
                &trace_id,
                "mb.artist_urls.completed",
                serde_json::json!({"status_code": 200, "cache": "edge", "build_sha": build_sha}),
            );
            return Ok(with_trace(hit, &trace_id));
        }
        let repo = PgRepo {
            env: ctx.env.clone(),
            trace_id: trace_id.clone(),
        };
        let cache = EdgeCache::from_env(&ctx.env);
        let api = handle_artist_urls(&repo, &cache, mbid).await;
        emit(
            outcome_level(api.status),
            &trace_id,
            "mb.artist_urls.completed",
            serde_json::json!({"status_code": api.status, "build_sha": build_sha}),
        );
        serve(req.url()?.to_string(), api, &trace_id).await
    }

    pub async fn recording_videos_route(
        req: &Request,
        ctx: &RouteContext<()>,
    ) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(&ctx.env);
        let mbid = ctx.param("mbid").map(String::as_str).unwrap_or("");
        if let Some(hit) = edge_hit(req, |body| {
            is_valid_mbid(mbid) && is_valid_cached_recording_videos(body, mbid)
        })
        .await
        {
            emit(
                Level::Info,
                &trace_id,
                "mb.recording_videos.completed",
                serde_json::json!({"status_code": 200, "cache": "edge", "build_sha": build_sha}),
            );
            return Ok(with_trace(hit, &trace_id));
        }
        let repo = PgRepo {
            env: ctx.env.clone(),
            trace_id: trace_id.clone(),
        };
        let cache = EdgeCache::from_env(&ctx.env);
        let api = handle_recording_videos(&repo, &cache, mbid).await;
        emit(
            outcome_level(api.status),
            &trace_id,
            "mb.recording_videos.completed",
            serde_json::json!({"status_code": api.status, "build_sha": build_sha}),
        );
        serve(req.url()?.to_string(), api, &trace_id).await
    }

    pub async fn recording_isrcs_route(
        req: &Request,
        ctx: &RouteContext<()>,
    ) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(&ctx.env);
        let mbid = ctx.param("mbid").map(String::as_str).unwrap_or("");
        if let Some(hit) = edge_hit(req, |body| {
            is_valid_mbid(mbid) && is_valid_cached_recording_isrcs(body, mbid)
        })
        .await
        {
            emit(
                Level::Info,
                &trace_id,
                "mb.recording_isrcs.completed",
                serde_json::json!({"status_code": 200, "cache": "edge", "build_sha": build_sha}),
            );
            return Ok(with_trace(hit, &trace_id));
        }
        let repo = PgRepo {
            env: ctx.env.clone(),
            trace_id: trace_id.clone(),
        };
        let cache = EdgeCache::from_env(&ctx.env);
        let api = handle_recording_isrcs(&repo, &cache, mbid).await;
        emit(
            outcome_level(api.status),
            &trace_id,
            "mb.recording_isrcs.completed",
            serde_json::json!({"status_code": api.status, "build_sha": build_sha}),
        );
        serve(req.url()?.to_string(), api, &trace_id).await
    }

    pub fn healthz_route() -> WorkerResult<Response> {
        let health = health_response_parts();
        let headers = Headers::new();
        for (name, value) in health.headers {
            headers.append(&name, &value)?;
        }
        Ok(Response::from_body(ResponseBody::Body(health.body))?
            .with_status(health.status)
            .with_headers(headers))
    }

    pub async fn search_route(req: &Request, ctx: &RouteContext<()>) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(&ctx.env);
        let kind_label = |query: &std::collections::HashMap<String, String>| {
            query
                .get("type")
                .and_then(|raw| Kind::parse(Some(raw.clone())))
                .map(|kind| kind.as_str())
                .unwrap_or("unknown")
        };
        let url = req.url()?;
        let query: std::collections::HashMap<String, String> =
            url.query_pairs().into_owned().collect();
        let limit = query.get("limit").and_then(|v| v.parse::<u32>().ok());
        let offset = query.get("offset").and_then(|v| v.parse::<u32>().ok());
        let raw_q = query.get("q").map(String::as_str).unwrap_or("");
        if let Some(hit) = edge_hit(req, |body| {
            let Some(kind) = Kind::parse(query.get("type").cloned()) else {
                return false;
            };
            let q = raw_q.trim();
            if !(2..=MAX_QUERY_CHARS).contains(&q.chars().count())
                || q.chars().any(char::is_control)
                || limit == Some(0)
                || offset.unwrap_or(0) > MAX_SEARCH_OFFSET
            {
                return false;
            }
            is_valid_cached_search(
                body,
                kind,
                &normalize_query(q),
                limit
                    .unwrap_or(MAX_PAGE_SIZE as u32)
                    .min(MAX_PAGE_SIZE as u32),
                offset.unwrap_or(0),
            )
        })
        .await
        {
            emit(
                Level::Info,
                &trace_id,
                "mb.search.completed",
                serde_json::json!({"kind": kind_label(&query), "status_code": 200, "cache": "edge", "build_sha": build_sha}),
            );
            return Ok(with_trace(hit, &trace_id));
        }
        let repo = PgRepo {
            env: ctx.env.clone(),
            trace_id: trace_id.clone(),
        };
        let cache = EdgeCache::from_env(&ctx.env);
        let api = handle_search_paged(
            &repo,
            &cache,
            query.get("type").cloned(),
            raw_q,
            limit,
            offset,
        )
        .await;
        emit(
            outcome_level(api.status),
            &trace_id,
            "mb.search.completed",
            serde_json::json!({"kind": kind_label(&query), "status_code": api.status, "build_sha": build_sha}),
        );
        serve(url.to_string(), api, &trace_id).await
    }

    pub async fn not_found(req: &Request, env: &Env) -> WorkerResult<Response> {
        let trace_id = inbound_trace_id(req);
        let build_sha = build_sha_from_env(env);
        emit(
            Level::Warn,
            &trace_id,
            "mb.request.not_found",
            serde_json::json!({"status_code": 404, "build_sha": build_sha}),
        );
        Ok(with_trace(
            render(&error_response(ApiError::not_found("not found")))?,
            &trace_id,
        ))
    }
}

#[worker::event(fetch)]
pub async fn main(
    req: worker::Request,
    env: worker::Env,
    ctx: worker::Context,
) -> worker::Result<worker::Response> {
    let start_ms = worker::Date::now().as_millis();
    let inbound = http_layer::inbound_trace_id(&req);
    let build_sha = http_layer::build_sha_from_env(&env);
    let path = req.path();
    let tail = path.strip_prefix("/v1/mb/").unwrap_or_default();
    let route = match tail.split('/').next().unwrap_or_default() {
        route @ ("search" | "artist" | "release" | "recording" | "release-group") => route,
        _ => "unknown",
    };
    let response = dispatch(req, env, &ctx)
        .await
        .or_else(|_| http_layer::render(&error_response(ApiError::internal_error())))?;
    let served_trace = response.headers().get(TRACE_HEADER)?;
    let trace_id = served_trace.as_deref().unwrap_or(&inbound);
    finish_worker_request!(response, Mb, trace_id, route, &build_sha, start_ms)
}

async fn dispatch(
    req: worker::Request,
    env: worker::Env,
    ctx: &worker::Context,
) -> worker::Result<worker::Response> {
    if env
        .var("MB_STAGING_DISABLED")
        .is_ok_and(|value| value.to_string() == "1")
    {
        return http_layer::not_found(&req, &env).await;
    }
    if req.path() == "/internal/art/colors" {
        return match art::colors(&req, &env).await {
            Ok(response) => Ok(response),
            Err(_) => art::status(503, "private, no-store"),
        };
    }
    if let Some(target) = art::Target::parse(&req.path()) {
        if let Some(accepted) = art::prewarm(&req, &env, ctx, target)? {
            return Ok(accepted);
        }
        return match art::serve(&req, &env, Some(ctx), target).await {
            Ok(response) => Ok(response),
            Err(_) => art::status(503, "private, no-store"),
        };
    }
    worker::Router::new()
        .get_async("/healthz", |_, _| async { http_layer::healthz_route() })
        .get_async("/v1/mb/artist/:mbid", |req, ctx| async move {
            http_layer::lookup_route(Kind::Artist, &req, &ctx).await
        })
        .get_async("/v1/mb/release/:mbid", |req, ctx| async move {
            http_layer::lookup_route(Kind::Release, &req, &ctx).await
        })
        .get_async("/v1/mb/release/:mbid/recordings", |req, ctx| async move {
            http_layer::release_recordings_route(&req, &ctx).await
        })
        .get_async("/v1/mb/recording/:mbid", |req, ctx| async move {
            http_layer::lookup_route(Kind::Recording, &req, &ctx).await
        })
        .get_async("/v1/mb/release-group/:mbid", |req, ctx| async move {
            http_layer::release_group_route(&req, &ctx).await
        })
        .get_async(
            "/v1/mb/release-group/:mbid/releases",
            |req, ctx| async move { http_layer::group_releases_route(&req, &ctx).await },
        )
        .get_async("/v1/mb/artist/:mbid/urls", |req, ctx| async move {
            http_layer::artist_urls_route(&req, &ctx).await
        })
        .get_async("/v1/mb/recording/:mbid/videos", |req, ctx| async move {
            http_layer::recording_videos_route(&req, &ctx).await
        })
        .get_async("/v1/mb/recording/:mbid/isrcs", |req, ctx| async move {
            http_layer::recording_isrcs_route(&req, &ctx).await
        })
        .get_async("/v1/mb/search", |req, ctx| async move {
            http_layer::search_route(&req, &ctx).await
        })
        .or_else_any_method_async("/*catchall", |req, ctx| async move {
            http_layer::not_found(&req, &ctx.env).await
        })
        .run(req, env)
        .await
}
#[cfg(test)]
mod compact_postgres_tests;
#[cfg(test)]
mod search_pagination_acceptance;
#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::future::Future;
    use std::task::{Context, Poll, Waker};

    fn block_on<F: Future>(future: F) -> F::Output {
        let waker = Waker::noop();
        let mut cx = Context::from_waker(waker);
        let mut future = std::pin::pin!(future);
        for _ in 0..100 {
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
        }
        panic!("test future did not complete");
    }

    const MBID: &str = "123e4567-e89b-12d3-a456-426614174000";

    #[derive(Default)]
    struct FakeRepo {
        lookup_calls: RefCell<u32>,
        search_calls: RefCell<u32>,
        recordings_calls: RefCell<u32>,
        group_calls: RefCell<u32>,
        group_releases_calls: RefCell<u32>,
        artist_urls_calls: RefCell<u32>,
        videos_calls: RefCell<u32>,
        isrcs_calls: RefCell<u32>,
        last_recordings_mbid: RefCell<String>,
        last_search_q: RefCell<String>,
        entity: Option<Entity>,
        hits: Vec<SearchHit>,
        recordings: Option<Vec<Recording>>,
        group: Option<ReleaseGroup>,
        group_releases: Option<Vec<Release>>,
        artist_urls: Option<Vec<ArtistUrl>>,
        videos: Option<Vec<RecordingVideo>>,
        isrcs: Option<Vec<String>>,
        fail: bool,
    }

    impl MbRepo for FakeRepo {
        async fn lookup(&self, _kind: Kind, _mbid: &str) -> Result<Option<Entity>, RepoError> {
            *self.lookup_calls.borrow_mut() += 1;
            if self.fail {
                return Err(RepoError::new(RepoStage::Query));
            }
            Ok(self.entity.clone())
        }

        async fn search(
            &self,
            _kind: Kind,
            q: &str,
            limit: u32,
            offset: u32,
        ) -> Result<Vec<SearchHit>, RepoError> {
            *self.search_calls.borrow_mut() += 1;
            *self.last_search_q.borrow_mut() = q.to_string();
            if self.fail {
                return Err(RepoError::new(RepoStage::Query));
            }
            let from = (offset as usize).min(self.hits.len());
            let to = from.saturating_add(limit as usize).min(self.hits.len());
            Ok(self.hits[from..to].to_vec())
        }

        async fn release_recordings(
            &self,
            release_mbid: &str,
            _titles: TrackTitles,
        ) -> Result<Option<Vec<Recording>>, RepoError> {
            *self.recordings_calls.borrow_mut() += 1;
            *self.last_recordings_mbid.borrow_mut() = release_mbid.to_string();
            if self.fail {
                return Err(RepoError::new(RepoStage::Query));
            }
            Ok(self.recordings.clone())
        }

        async fn release_group(&self, _mbid: &str) -> Result<Option<ReleaseGroup>, RepoError> {
            *self.group_calls.borrow_mut() += 1;
            if self.fail {
                return Err(RepoError::new(RepoStage::Query));
            }
            Ok(self.group.clone())
        }

        async fn group_releases(
            &self,
            _group_mbid: &str,
        ) -> Result<Option<Vec<Release>>, RepoError> {
            *self.group_releases_calls.borrow_mut() += 1;
            if self.fail {
                return Err(RepoError::new(RepoStage::Query));
            }
            Ok(self.group_releases.clone())
        }

        async fn artist_urls(
            &self,
            _artist_mbid: &str,
        ) -> Result<Option<Vec<ArtistUrl>>, RepoError> {
            *self.artist_urls_calls.borrow_mut() += 1;
            if self.fail {
                return Err(RepoError::new(RepoStage::Query));
            }
            Ok(self.artist_urls.clone())
        }

        async fn recording_videos(
            &self,
            _recording_mbid: &str,
        ) -> Result<Option<Vec<RecordingVideo>>, RepoError> {
            *self.videos_calls.borrow_mut() += 1;
            if self.fail {
                return Err(RepoError::new(RepoStage::Query));
            }
            Ok(self.videos.clone())
        }

        async fn recording_isrcs(
            &self,
            _recording_mbid: &str,
        ) -> Result<Option<Vec<String>>, RepoError> {
            *self.isrcs_calls.borrow_mut() += 1;
            if self.fail {
                return Err(RepoError::new(RepoStage::Query));
            }
            Ok(self.isrcs.clone())
        }
    }

    #[derive(Default)]
    struct FakeCache {
        stored: RefCell<std::collections::HashMap<String, String>>,
        puts: RefCell<Vec<(String, u32)>>,
        gets: RefCell<u32>,
    }

    impl SuccessCache for FakeCache {
        async fn get(&self, key: &str) -> Option<String> {
            *self.gets.borrow_mut() += 1;
            self.stored.borrow().get(key).cloned()
        }

        async fn put(&self, key: &str, body: &str, ttl_s: u32) {
            self.puts.borrow_mut().push((key.to_string(), ttl_s));
            self.stored
                .borrow_mut()
                .insert(key.to_string(), body.to_string());
        }
    }

    fn hit(n: u32) -> SearchHit {
        SearchHit {
            mbid: format!("123e4567-e89b-12d3-a456-42661417{n:04}"),
            label: format!("Hit {n}"),
            score: 1.0 - (n as f32 / 100.0),
            artist_mbid: None,
            artist_name: None,
        }
    }

    #[test]
    fn edge_response_non_success_is_a_miss_without_reading_body() {
        let result = block_on(validated_edge_response(
            "cached error",
            500,
            std::future::pending::<Result<String, ()>>(),
            |_| panic!("cached errors must not reach validation"),
        ));
        assert_eq!(result, None);
    }

    #[test]
    fn lookup_sql_is_parameterized_per_kind() {
        for (kind, table) in [
            (Kind::Artist, "mb_artist"),
            (Kind::Release, "mb_release"),
            (Kind::Recording, "mb_recording"),
        ] {
            let sql = lookup_sql(kind);
            assert!(sql.contains(table), "{sql}");
            // `$1` must stay `text`-typed so the `&str` bind works
            // (bare `$1::uuid` makes Postgres infer a uuid parameter,
            // which tokio-postgres refuses from `&str`: every lookup 500s).
            assert!(sql.contains("mbid = $1::text::uuid"), "{sql}");
            assert!(!sql.contains("= $1::uuid"), "{sql}");
            assert!(sql.contains("mbid::text AS mbid"), "{sql}");
        }
    }

    #[test]
    fn recording_lookup_never_serves_a_missing_release() {
        let sql = lookup_sql(Kind::Recording);
        assert!(
            sql.contains("LEFT JOIN mb_release p ON p.mbid = r.release_mbid"),
            "{sql}"
        );
        assert!(sql.contains("p.mbid::text AS release_mbid"), "{sql}");
        assert!(!sql.contains("r.release_mbid::text"), "{sql}");
        assert!(
            sql.contains("CASE WHEN p.mbid IS NULL THEN NULL ELSE r.track_no END AS track_no"),
            "{sql}"
        );
    }

    #[test]
    fn search_sql_is_trigram_bounded_and_ordered() {
        for kind in [Kind::Artist, Kind::Release, Kind::Recording] {
            let sql = search_sql(kind, MAX_PAGE_SIZE as u32, 0);
            assert!(sql.contains("% $1"), "{sql}");
            assert!(sql.contains("similarity("), "{sql}");
            assert!(sql.contains("ORDER BY score DESC"), "{sql}");
            assert!(sql.contains("LIMIT 25"), "{sql}");
            assert!(sql.contains("AS artist_mbid"), "{sql}");
            assert!(sql.contains("AS artist_name"), "{sql}");
        }
        assert_eq!(MAX_PAGE_SIZE, 25);
        let release_sql = search_sql(Kind::Release, MAX_PAGE_SIZE as u32, 0);
        assert!(
            release_sql.contains(
                "(SELECT a.name FROM mb_artist a WHERE a.mbid = r.artist_mbid) AS artist_name"
            ),
            "{release_sql}"
        );
        assert!(!release_sql.contains("JOIN"), "{release_sql}");
    }

    struct ScriptedTiers {
        full_from: usize,
        fail_at: Option<usize>,
        floors: Vec<&'static str>,
    }

    impl SearchTier for ScriptedTiers {
        async fn page_at(&mut self, floor: &'static str) -> Result<Vec<SearchHit>, RepoError> {
            let index = self.floors.len();
            self.floors.push(floor);
            if self.fail_at == Some(index) {
                return Err(RepoError::new(RepoStage::Timeout));
            }
            let len = if index >= self.full_from { 25 } else { 24 };
            Ok((0..len)
                .map(|i| SearchHit {
                    mbid: format!("hit-{index}-{i}"),
                    label: "x".to_string(),
                    score: 0.9,
                    artist_mbid: None,
                    artist_name: None,
                })
                .collect())
        }
    }

    fn run_tiers(
        full_from: usize,
        fail_at: Option<usize>,
    ) -> (Result<Vec<SearchHit>, RepoError>, Vec<&'static str>) {
        let mut tiers = ScriptedTiers {
            full_from,
            fail_at,
            floors: Vec::new(),
        };
        let result = block_on(search_by_tiers(&mut tiers, 25));
        (result, tiers.floors)
    }

    #[test]
    fn search_tiers_stop_at_a_full_page_or_return_the_last_tier() {
        let (hits, floors) = run_tiers(1, None);
        let hits = hits.unwrap();
        assert_eq!((hits.len(), hits[0].mbid.as_str()), (25, "hit-1-0"));
        assert_eq!(floors, ["0.7", "0.5"]);
        let (hits, floors) = run_tiers(usize::MAX, None);
        let hits = hits.unwrap();
        assert_eq!((hits.len(), hits[0].mbid.as_str()), (24, "hit-3-0"));
        assert_eq!(floors, SEARCH_SIMILARITY_TIERS);
        let (err, floors) = run_tiers(usize::MAX, Some(1));
        assert_eq!(err.unwrap_err().stage(), RepoStage::Timeout);
        assert_eq!(floors, ["0.7", "0.5"]);
    }

    #[test]
    fn search_release_hits_carry_the_artist_other_kinds_do_not() {
        let repo = FakeRepo {
            hits: vec![SearchHit {
                mbid: MBID.to_string(),
                label: "Load".to_string(),
                score: 0.333,
                artist_mbid: Some("65f4f0c5-ef9e-490c-aee3-909e7ae6b2ab".to_string()),
                artist_name: Some("Metallica".to_string()),
            }],
            ..Default::default()
        };
        let cache = FakeCache::default();
        let resp = block_on(handle_search_paged(
            &repo,
            &cache,
            Some("release".to_string()),
            "Metallica - Load",
            None,
            None,
        ));
        assert_eq!(resp.status, 200);
        let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
        let first = &body["results"][0];
        assert_eq!(first["title"], "Load");
        assert_eq!(first["artist_name"], "Metallica");
        assert_eq!(first["artist_mbid"], "65f4f0c5-ef9e-490c-aee3-909e7ae6b2ab");

        let no_artist = SearchHit {
            artist_mbid: None,
            artist_name: None,
            ..hit(0)
        }
        .to_json(Kind::Release);
        assert!(no_artist["artist_mbid"].is_null());
        assert!(no_artist["artist_name"].is_null());
        let artist_hit = hit(0).to_json(Kind::Artist);
        assert!(artist_hit.get("artist_name").is_none());
    }

    #[test]
    fn art_bucket_env_matrix_matches_ops_inventory() {
        assert_eq!(ART_BUCKET_STAGING, "nntunev2-art-staging");
        assert_eq!(ART_BUCKET_PROD, "nntunev2-art-prod");
        assert_ne!(ART_BUCKET_STAGING, ART_BUCKET_PROD);
        assert_eq!(art_bucket_for_env("staging"), Some(ART_BUCKET_STAGING));
        assert_eq!(art_bucket_for_env("prod"), Some(ART_BUCKET_PROD));
        assert_eq!(art_bucket_for_env("production"), Some(ART_BUCKET_PROD));
        assert_eq!(art_bucket_for_env(""), None);
        assert_eq!(art_bucket_for_env("dev"), None);
    }

    #[test]
    fn caa_url_builder_embeds_bucket_and_key() {
        let url = caa_url_for_art(ART_BUCKET_STAGING, "art/ab/cd/0123456789abcdef-500");
        assert!(url.contains(ART_BUCKET_STAGING), "{url}");
        assert!(url.contains("art/ab/cd/0123456789abcdef-500"), "{url}");
        assert!(!url.contains(ART_BUCKET_PROD), "{url}");
        let slashed = caa_url_for_art(ART_BUCKET_PROD, "/art/ab/cd/key-250");
        assert_eq!(slashed, "r2://nntunev2-art-prod/art/ab/cd/key-250");
    }

    #[test]
    fn lookup_missing_is_404_and_not_cached() {
        let repo = FakeRepo::default();
        let cache = FakeCache::default();
        let resp = block_on(handle_lookup(&repo, &cache, Kind::Recording, MBID));
        assert_eq!(resp.status, 404);
        assert_eq!(resp.cache_ttl, None);
        assert!(cache.puts.borrow().is_empty());
    }

    /// A mirror holding one recording that a release prints as `printed` while it vouches.
    struct Printing {
        titles: std::cell::Cell<TrackTitles>,
        printed: RefCell<&'static str>,
        reads: std::cell::Cell<u32>,
    }

    impl MbRepo for Printing {
        async fn lookup(&self, _kind: Kind, _mbid: &str) -> Result<Option<Entity>, RepoError> {
            Ok(None)
        }
        async fn search(
            &self,
            _kind: Kind,
            _q: &str,
            _limit: u32,
            _offset: u32,
        ) -> Result<Vec<SearchHit>, RepoError> {
            Ok(Vec::new())
        }
        async fn track_titles(&self) -> TrackTitles {
            self.titles.get()
        }
        async fn release_recordings(
            &self,
            release_mbid: &str,
            titles: TrackTitles,
        ) -> Result<Option<Vec<Recording>>, RepoError> {
            self.reads.set(self.reads.get() + 1);
            let title = match titles {
                TrackTitles::Printed { .. } => *self.printed.borrow(),
                TrackTitles::Recorded => "Song",
            };
            Ok(Some(vec![Recording {
                mbid: "123e4567-e89b-12d3-a456-426614170001".into(),
                release_mbid: Some(release_mbid.into()),
                title: title.into(),
                track_no: Some(1),
                duration_ms: Some(123_000),
                medium_no: Some(1),
            }]))
        }
    }

    #[test]
    fn a_track_list_shows_vouched_titles_and_reads_a_rename_or_rollback_fresh() {
        let mirror = Printing {
            titles: std::cell::Cell::new(TrackTitles::Printed {
                sequence: 7,
                revision: 1,
            }),
            printed: RefCell::new("Song (Live)"),
            reads: std::cell::Cell::new(0),
        };
        let cache = FakeCache::default();
        let shown = || {
            let resp = block_on(handle_release_recordings(&mirror, &cache, MBID));
            assert_eq!(resp.status, 200, "{}", resp.body);
            let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap_or_default();
            let title = body["recordings"][0]["title"].as_str().unwrap_or_default();
            format!("{title} after {} reads", mirror.reads.get())
        };
        assert_eq!(shown(), "Song (Live) after 1 reads");
        assert_eq!(shown(), "Song (Live) after 1 reads", "a warm hit");
        // A packet renames the track: the revision moves, so the cached list is not served.
        *mirror.printed.borrow_mut() = "Song (Live at Leeds)";
        mirror.titles.set(TrackTitles::Printed {
            sequence: 8,
            revision: 2,
        });
        assert_eq!(shown(), "Song (Live at Leeds) after 2 reads");
        // A rolled-back writer: the titles lapse, and the recording's own title shows.
        mirror.titles.set(TrackTitles::Recorded);
        assert_eq!(shown(), "Song after 3 reads");
        mirror.titles.set(TrackTitles::Printed {
            sequence: 9,
            revision: 4,
        });
        assert_eq!(shown(), "Song (Live at Leeds) after 4 reads");
        let keys: Vec<String> = cache
            .puts
            .borrow()
            .iter()
            .map(|(key, _)| key.clone())
            .collect();
        let at = |tail: &str| format!("mb:release-recordings:{MBID}{tail}");
        assert_eq!(
            keys,
            [
                at(":printed:7.1"),
                at(":printed:8.2"),
                at(""),
                at(":printed:9.4")
            ]
        );
    }

    #[test]
    fn release_recordings_sql_is_track_ordered_bounded_and_parameterized() {
        assert!(
            RELEASE_RECORDINGS_SQL.contains("FROM mb_track t JOIN mb_recording r"),
            "{RELEASE_RECORDINGS_SQL}"
        );
        assert!(
            RELEASE_RECORDINGS_SQL.contains("t.release_mbid = $1::text::uuid"),
            "{RELEASE_RECORDINGS_SQL}"
        );
        assert!(
            !RELEASE_RECORDINGS_SQL.contains("= $1::uuid"),
            "{RELEASE_RECORDINGS_SQL}"
        );
        assert!(
            RELEASE_RECORDINGS_SQL.contains("ORDER BY t.medium_no ASC, t.track_no ASC, r.mbid ASC"),
            "{RELEASE_RECORDINGS_SQL}"
        );
        assert!(
            RELEASE_RECORDINGS_SQL.contains("LIMIT 1000"),
            "{RELEASE_RECORDINGS_SQL}"
        );
        assert_eq!(RELEASE_RECORDINGS_LIMIT, 1000);
        assert!(
            RELEASE_EXISTS_SQL.contains("FROM mb_release"),
            "{RELEASE_EXISTS_SQL}"
        );
        assert!(
            RELEASE_EXISTS_SQL.contains("mbid = $1::text::uuid"),
            "{RELEASE_EXISTS_SQL}"
        );
    }

    fn release_group() -> ReleaseGroup {
        ReleaseGroup {
            mbid: MBID.to_string(),
            name: "Test Group".to_string(),
            artist_mbid: Some(MBID.to_string()),
            release_group_type: Some("Album".to_string()),
        }
    }

    fn release(n: u32) -> Release {
        Release {
            mbid: format!("123e4567-e89b-12d3-a456-42661417{n:04}"),
            artist_mbid: Some(MBID.to_string()),
            title: format!("Album {n}"),
            release_type: Some("Album".to_string()),
            year: Some(1990 + n as i16),
            caa_url: None,
        }
    }

    fn artist_url(n: u32) -> ArtistUrl {
        ArtistUrl {
            url_mbid: format!("123e4567-e89b-12d3-a456-42661417{n:04}"),
            url: format!("https://example.test/{n}"),
            link_name: "youtube".to_string(),
        }
    }

    fn recording_video(n: u32) -> RecordingVideo {
        RecordingVideo {
            recording_mbid: format!("123e4567-e89b-12d3-a456-42661417{n:04}"),
            url: format!("https://example.test/watch/{n}"),
            link_name: "free streaming".to_string(),
        }
    }

    #[test]
    fn w6b_sql_is_parameterized_bounded_and_ordered() {
        for sql in [
            GROUP_LOOKUP_SQL,
            GROUP_RELEASES_SQL,
            GROUP_EXISTS_SQL,
            ARTIST_URLS_SQL,
            ARTIST_EXISTS_SQL,
            RECORDING_VIDEOS_SQL,
            RECORDING_ISRCS_SQL,
            RECORDING_EXISTS_SQL,
        ] {
            assert!(!sql.contains("= $1::uuid"), "{sql}");
        }
        assert!(
            GROUP_LOOKUP_SQL.contains("FROM mb_release_group"),
            "{GROUP_LOOKUP_SQL}"
        );
        assert!(
            GROUP_LOOKUP_SQL.contains("mbid = $1::text::uuid"),
            "{GROUP_LOOKUP_SQL}"
        );
        assert!(
            GROUP_RELEASES_SQL
                .contains("FROM mb_release WHERE release_group_mbid = $1::text::uuid"),
            "{GROUP_RELEASES_SQL}"
        );
        assert!(
            GROUP_RELEASES_SQL.contains("ORDER BY year NULLS LAST, title ASC, mbid ASC"),
            "{GROUP_RELEASES_SQL}"
        );
        assert!(
            GROUP_RELEASES_SQL.contains("LIMIT 1000"),
            "{GROUP_RELEASES_SQL}"
        );
        assert_eq!(GROUP_RELEASES_LIMIT, 1000);
        assert!(
            ARTIST_URLS_SQL.contains("FROM mb_artist_url au JOIN mb_url u"),
            "{ARTIST_URLS_SQL}"
        );
        assert!(
            ARTIST_URLS_SQL.contains("ORDER BY u.url ASC, au.link_name ASC"),
            "{ARTIST_URLS_SQL}"
        );
        assert!(ARTIST_URLS_SQL.contains("LIMIT 100"), "{ARTIST_URLS_SQL}");
        assert_eq!(ARTIST_URLS_LIMIT, 100);
        assert!(
            RECORDING_VIDEOS_SQL.contains("FROM mb_recording_music_video mv"),
            "{RECORDING_VIDEOS_SQL}"
        );
        assert!(
            RECORDING_VIDEOS_SQL.contains("FROM mb_recording_url ru"),
            "{RECORDING_VIDEOS_SQL}"
        );
        assert!(
            RECORDING_VIDEOS_SQL.contains("UNION"),
            "{RECORDING_VIDEOS_SQL}"
        );
        assert!(
            RECORDING_VIDEOS_SQL.contains("JOIN mb_recording_url ru"),
            "{RECORDING_VIDEOS_SQL}"
        );
        assert!(
            RECORDING_VIDEOS_SQL.contains("JOIN mb_url u"),
            "{RECORDING_VIDEOS_SQL}"
        );
        assert!(
            RECORDING_VIDEOS_SQL.contains("ru.is_video"),
            "{RECORDING_VIDEOS_SQL}"
        );
        assert!(
            RECORDING_VIDEOS_SQL.contains("ORDER BY recording_mbid ASC, url ASC, link_name ASC"),
            "{RECORDING_VIDEOS_SQL}"
        );
        assert!(
            RECORDING_VIDEOS_SQL.contains("LIMIT 500"),
            "{RECORDING_VIDEOS_SQL}"
        );
        assert_eq!(RECORDING_VIDEOS_LIMIT, 500);
        assert!(
            RECORDING_ISRCS_SQL.contains("FROM mb_recording_isrc"),
            "{RECORDING_ISRCS_SQL}"
        );
        assert!(
            RECORDING_ISRCS_SQL.contains("ORDER BY isrc ASC"),
            "{RECORDING_ISRCS_SQL}"
        );
        assert!(
            RECORDING_ISRCS_SQL.contains("LIMIT 100"),
            "{RECORDING_ISRCS_SQL}"
        );
        assert_eq!(RECORDING_ISRCS_LIMIT, 100);
    }

    #[test]
    fn w6b_invalid_mbid_is_400_before_cache_or_repo() {
        let repo = FakeRepo::default();
        let cache = FakeCache::default();
        for resp in [
            block_on(handle_release_group(&repo, &cache, "nope")),
            block_on(handle_group_releases(&repo, &cache, "nope")),
            block_on(handle_artist_urls(&repo, &cache, "nope")),
            block_on(handle_recording_videos(&repo, &cache, "nope")),
            block_on(handle_recording_isrcs(&repo, &cache, "nope")),
        ] {
            assert_eq!(resp.status, 400);
        }
        assert_eq!(*repo.group_calls.borrow(), 0);
        assert_eq!(*repo.group_releases_calls.borrow(), 0);
        assert_eq!(*repo.artist_urls_calls.borrow(), 0);
        assert_eq!(*repo.videos_calls.borrow(), 0);
        assert_eq!(*repo.isrcs_calls.borrow(), 0);
        assert_eq!(*cache.gets.borrow(), 0);
    }

    #[test]
    fn w6b_empty_listings_are_cacheable_200s() {
        let repo = FakeRepo {
            group_releases: Some(vec![]),
            artist_urls: Some(vec![]),
            videos: Some(vec![]),
            isrcs: Some(vec![]),
            ..Default::default()
        };
        let cache = FakeCache::default();
        for (resp, key) in [
            (
                block_on(handle_group_releases(&repo, &cache, MBID)),
                "releases",
            ),
            (block_on(handle_artist_urls(&repo, &cache, MBID)), "urls"),
            (
                block_on(handle_recording_videos(&repo, &cache, MBID)),
                "videos",
            ),
            (
                block_on(handle_recording_isrcs(&repo, &cache, MBID)),
                "isrcs",
            ),
        ] {
            assert_eq!(resp.status, 200);
            assert_eq!(resp.cache_ttl, Some(LOOKUP_CACHE_TTL_S));
            let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
            assert_eq!(body[key].as_array().unwrap().len(), 0);
        }
        assert_eq!(cache.puts.borrow().len(), 4);
    }

    #[test]
    fn w6b_listings_truncate_at_their_hard_limits() {
        let repo = FakeRepo {
            group_releases: Some(
                (0..(GROUP_RELEASES_LIMIT + 5) as u32)
                    .map(release)
                    .collect(),
            ),
            artist_urls: Some(
                (0..(ARTIST_URLS_LIMIT + 5) as u32)
                    .map(artist_url)
                    .collect(),
            ),
            videos: Some(
                (0..(RECORDING_VIDEOS_LIMIT + 5) as u32)
                    .map(recording_video)
                    .collect(),
            ),
            isrcs: Some(
                (0..(RECORDING_ISRCS_LIMIT + 5) as u32)
                    .map(|n| format!("USABC{n:07}"))
                    .collect(),
            ),
            ..Default::default()
        };
        let cache = FakeCache::default();
        for (resp, key, limit) in [
            (
                block_on(handle_group_releases(&repo, &cache, MBID)),
                "releases",
                GROUP_RELEASES_LIMIT,
            ),
            (
                block_on(handle_artist_urls(&repo, &cache, MBID)),
                "urls",
                ARTIST_URLS_LIMIT,
            ),
            (
                block_on(handle_recording_videos(&repo, &cache, MBID)),
                "videos",
                RECORDING_VIDEOS_LIMIT,
            ),
            (
                block_on(handle_recording_isrcs(&repo, &cache, MBID)),
                "isrcs",
                RECORDING_ISRCS_LIMIT,
            ),
        ] {
            assert_eq!(resp.status, 200);
            let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
            assert_eq!(body[key].as_array().unwrap().len(), limit);
        }
    }

    #[test]
    fn w6b_poisoned_cached_bodies_are_misses() {
        let cache = FakeCache::default();
        cache.stored.borrow_mut().insert(
            release_group_cache_key(MBID),
            r#"{"kind":"release_group","mbid":"123e4567-e89b-12d3-a456-426614170000","name":"G","artist_mbid":null,"type":null}"#.to_string(),
        );
        cache.stored.borrow_mut().insert(
            group_releases_cache_key(MBID),
            format!(
                "{{\"release_group_mbid\":\"{MBID}\",\"releases\":[{{
                    \"mbid\":\"{MBID}\",\"title\":\"A\",\"year\":40000}}]}}"
            ),
        );
        cache.stored.borrow_mut().insert(
            artist_urls_cache_key(MBID),
            format!("{{\"artist_mbid\":\"{MBID}\",\"urls\":[{{\"url\":\"x\"}}]}}"),
        );
        cache.stored.borrow_mut().insert(
            recording_videos_cache_key(MBID),
            format!("{{\"recording_mbid\":\"{MBID}\",\"videos\":[42]}}"),
        );
        cache.stored.borrow_mut().insert(
            recording_isrcs_cache_key(MBID),
            format!("{{\"recording_mbid\":\"{MBID}\",\"isrcs\":[\"BOGUS\"]}}"),
        );
        let repo = FakeRepo {
            group: Some(release_group()),
            group_releases: Some(vec![release(1)]),
            artist_urls: Some(vec![artist_url(1)]),
            videos: Some(vec![recording_video(1)]),
            isrcs: Some(vec!["USABC2400001".to_string()]),
            ..Default::default()
        };
        for resp in [
            block_on(handle_release_group(&repo, &cache, MBID)),
            block_on(handle_group_releases(&repo, &cache, MBID)),
            block_on(handle_artist_urls(&repo, &cache, MBID)),
            block_on(handle_recording_videos(&repo, &cache, MBID)),
            block_on(handle_recording_isrcs(&repo, &cache, MBID)),
        ] {
            assert_eq!(resp.status, 200);
            assert!(!resp.body.contains("BOGUS"));
        }
        assert_eq!(*repo.group_calls.borrow(), 1);
        assert_eq!(*repo.group_releases_calls.borrow(), 1);
        assert_eq!(*repo.artist_urls_calls.borrow(), 1);
        assert_eq!(*repo.videos_calls.borrow(), 1);
        assert_eq!(*repo.isrcs_calls.borrow(), 1);
        let cache = FakeCache::default();
        let repo = FakeRepo::default();
        cache.stored.borrow_mut().insert(
            recording_isrcs_cache_key(MBID),
            format!("{{\"recording_mbid\":\"{MBID}\",\"isrcs\":[\"USABC2400001\"]}}"),
        );
        let resp = block_on(handle_recording_isrcs(&repo, &cache, MBID));
        assert_eq!(resp.status, 200);
        let body: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
        assert_eq!(body["isrcs"][0], "USABC2400001");
        assert_eq!(*repo.isrcs_calls.borrow(), 0);
    }

    #[test]
    fn search_repo_error_is_not_an_empty_success() {
        let repo = FakeRepo {
            fail: true,
            ..Default::default()
        };
        let cache = FakeCache::default();
        let resp = block_on(handle_search_paged(
            &repo,
            &cache,
            Some("recording".to_string()),
            "anything",
            None,
            None,
        ));
        assert_eq!(resp.status, 500);
        assert!(!resp.body.contains("results"));
        assert_eq!(resp.cache_ttl, None);
        assert!(cache.puts.borrow().is_empty());
    }

    #[test]
    fn search_rejects_bad_input_before_repo() {
        let repo = FakeRepo::default();
        let cache = FakeCache::default();
        for (kind, q) in [
            (Some("artist".to_string()), "a"),
            (Some("track".to_string()), "valid query"),
            (None, "valid query"),
            (Some("artist".to_string()), "x"),
        ] {
            let resp = block_on(handle_search_paged(&repo, &cache, kind, q, None, None));
            assert_eq!(resp.status, 400, "q={q}");
            assert_eq!(resp.cache_ttl, None);
        }
        let too_long = "a".repeat(MAX_QUERY_CHARS + 1);
        let resp = block_on(handle_search_paged(
            &repo,
            &cache,
            Some("artist".to_string()),
            &too_long,
            None,
            None,
        ));
        assert_eq!(resp.status, 400);
        assert_eq!(*repo.search_calls.borrow(), 0);
        assert!(cache.puts.borrow().is_empty());
    }

    #[test]
    fn search_rejects_control_characters_before_cache_or_repo() {
        let repo = FakeRepo::default();
        let cache = FakeCache::default();
        let resp = block_on(handle_search_paged(
            &repo,
            &cache,
            Some("artist".to_string()),
            "\0ab",
            None,
            None,
        ));

        assert_eq!(resp.status, 400);
        assert_eq!(resp.cache_ttl, None);
        assert_eq!(*repo.search_calls.borrow(), 0);
        assert_eq!(*cache.gets.borrow(), 0);
        assert!(cache.puts.borrow().is_empty());
    }

    #[test]
    fn mbid_validation_rejects_malformed_values() {
        assert!(!is_valid_mbid("not-a-uuid"));
        assert!(!is_valid_mbid(""));
        assert!(!is_valid_mbid("123e4567-e89b-12d3-a456-42661417400"));
        assert!(!is_valid_mbid("123e4567-e89b-12d3-a456-4266141740000"));
        assert!(!is_valid_mbid("123e4567_e89b_12d3_a456_426614174000"));
        assert!(!is_valid_mbid("gggggggg-hhhh-iiii-jjjj-kkkkkkkkkkkk"));
    }

    #[test]
    fn completed_lines_carry_no_entity_content() {
        for value in [
            serde_json::json!({"kind": "artist", "status_code": 200, "build_sha": "unknown"}),
            serde_json::json!({"kind": "unknown", "status_code": 400, "build_sha": "unknown"}),
            serde_json::json!({"status_code": 404, "build_sha": "unknown"}),
        ] {
            let fields = nntune_logging::fields_from_json(value).unwrap();
            assert!(
                fields
                    .keys()
                    .all(|k| k == "kind" || k == "status_code" || k == "build_sha"),
                "route shape carries more than kind + status + build_sha"
            );
        }
        for value in [
            serde_json::json!({"name": "Test Artist"}),
            serde_json::json!({"email": "a@example.com"}),
            serde_json::json!({"client_ip": "192.0.2.1"}),
            serde_json::json!({"token": "tok_abc"}),
        ] {
            assert!(
                nntune_logging::fields_from_json(value).is_err(),
                "emitter accepted identity content"
            );
        }
    }
}
