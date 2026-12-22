use crate::grant::sha256;
use crate::play::PlayError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    Hit,
    Miss,
    Stale,
}

impl CacheStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            CacheStatus::Hit => "hit",
            CacheStatus::Miss => "miss",
            CacheStatus::Stale => "stale",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct CacheObserveEvent {
    pub request_id: String,
    pub user_hash: String,
    pub cache_status: CacheStatus,
    pub ttft_ms: u64,
    pub bytes: u64,
    pub pool_error_code: Option<String>,
}

impl CacheObserveEvent {
    pub fn new(
        request_id: impl Into<String>,
        user_id: &str,
        cache_status: CacheStatus,
        ttft_ms: u64,
        bytes: u64,
        pool_error_code: Option<String>,
    ) -> Self {
        Self {
            request_id: safe_request_id(&request_id.into(), Some(user_id)).to_owned(),
            user_hash: hash_user(user_id),
            cache_status,
            ttft_ms,
            bytes,
            pool_error_code: pool_error_code.filter(|code| valid_pool_error(code)),
        }
    }

    pub fn from_play(
        request_id: impl Into<String>,
        user_id: &str,
        cache_status: CacheStatus,
        ttft_ms: u64,
        bytes: u64,
        error: Option<&PlayError>,
    ) -> Self {
        Self::new(
            request_id,
            user_id,
            cache_status,
            ttft_ms,
            bytes,
            error.and_then(PlayError::pool_error_code).map(String::from),
        )
    }

    pub fn to_json_log(&self) -> String {
        let pool_error_code = match self.safe_pool_error() {
            Some(code) => format!("\"{}\"", escape_json_str(code)),
            None => "null".to_string(),
        };
        format!(
            "{{\"request_id\":\"{}\",\"user_hash\":\"{}\",\"cache_status\":\"{}\",\"ttft_ms\":{},\"bytes\":{},\"pool_error_code\":{}}}",
            escape_json_str(safe_request_id(&self.request_id, None)),
            escape_json_str(self.analytics_index()),
            self.cache_status.as_str(),
            self.ttft_ms,
            self.bytes,
            pool_error_code,
        )
    }

    pub fn analytics_blobs(&self) -> Vec<String> {
        vec![
            self.cache_status.as_str().to_string(),
            self.analytics_index().to_owned(),
            safe_request_id(&self.request_id, None).to_owned(),
            self.safe_pool_error().unwrap_or_default().to_owned(),
        ]
    }

    pub fn analytics_doubles(&self) -> Vec<f64> {
        vec![self.ttft_ms as f64, self.bytes as f64]
    }

    pub fn analytics_index(&self) -> &str {
        let hash = &self.user_hash;
        if hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            hash
        } else {
            crate::trace::REDACTED
        }
    }

    fn safe_pool_error(&self) -> Option<&str> {
        let code = self.pool_error_code.as_deref()?;
        valid_pool_error(code).then_some(code)
    }
}

impl std::fmt::Debug for CacheObserveEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.to_json_log())
    }
}

fn safe_request_id<'a>(id: &'a str, user_id: Option<&str>) -> &'a str {
    use crate::{meter::is_valid_key_field, trace::check_str_value};
    if user_id != Some(id) && is_valid_key_field(id, 128) && check_str_value(id).is_ok() {
        id
    } else {
        crate::trace::REDACTED
    }
}

fn valid_pool_error(code: &str) -> bool {
    matches!(code, "POOL_QUARANTINED" | "POOL_EXHAUSTED")
}

pub fn hash_user(user_id: &str) -> String {
    sha256(user_id.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn escape_json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub const STAGING_QUERY_TEMPLATE: &str = "\
-- nntune stream cache hit-rate + TTFT (staging evidence query).\n\
-- Stale-while-revalidate serves group as their own `stale` blob1 row.\n\
-- Column mapping: blob1 = cache_status, blob2 = user_hash,\n\
-- blob3 = request_id, blob4 = pool_error_code; double1 = ttft_ms,\n\
-- double2 = bytes. Dataset `nntune_meter` is the METER binding in\n\
-- workers/stream/wrangler.toml. Aggregates are _sample_interval-\n\
-- weighted because Analytics Engine samples per index (user_hash).\n\
SELECT\n\
  blob1 AS cache_status,\n\
  blob4 AS pool_error_code,\n\
  SUM(_sample_interval) AS plays,\n\
  SUM(_sample_interval * double2) AS bytes,\n\
  SUM(_sample_interval * double1) / SUM(_sample_interval) AS avg_ttft_ms,\n\
  quantileExactWeighted(0.95)(double1, _sample_interval) AS p95_ttft_ms\n\
FROM nntune_meter\n\
WHERE timestamp > NOW() - INTERVAL '24' HOUR\n\
GROUP BY cache_status, pool_error_code\n\
ORDER BY cache_status;";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_log_redacts_freeform_labels() {
        let ev = CacheObserveEvent::new(
            "a\"b\\c\nd\u{0001}e",
            "user-1",
            CacheStatus::Hit,
            1,
            2,
            Some("x\"y".to_string()),
        );
        let line = ev.to_json_log();
        assert_eq!(
            line,
            format!(
                "{{\"request_id\":\"[REDACTED]\",\"user_hash\":\"{}\",\"cache_status\":\"hit\",\"ttft_ms\":1,\"bytes\":2,\"pool_error_code\":null}}",
                ev.user_hash
            )
        );
        assert!(!line.contains('\n'), "log must stay one line: {line}");
    }
}
