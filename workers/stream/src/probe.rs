use std::cell::{Cell, RefCell};
use std::future::Future;
use std::io::ErrorKind;

use nntune_core::nntp::{NntpClient, NntpConfig};
use nntune_core::transport::Transport;
use serde::{Deserialize, Serialize};

use crate::pool::{CircuitState, Lane, Pool, PoolError};

#[derive(Clone)]
pub struct PoolProvider {
    pub config: NntpConfig,
    pub capacity: u32,
}

pub const MAX_PROBE_SEGMENTS: usize = 500;

pub const MAX_PROBE_BODY_BYTES: usize = 1024 * 1024;

pub const MAX_USER_ID_LEN: usize = 128;

pub const LANE_FULL_RETRY_MS: u64 = 5_000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeRequest {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub batch_index: usize,
    pub segment_ids: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProbeOutcome {
    pub batch_index: usize,
    pub present: Vec<String>,
    pub missing: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProbeError {
    BadRequest(&'static str),
    TooLarge,
    Busy { retry_after_ms: u64 },
    ProviderUnavailable,
    Provider,
}

impl ProbeError {
    pub fn status(&self) -> u16 {
        match self {
            ProbeError::BadRequest(_) => 400,
            ProbeError::TooLarge => 413,
            ProbeError::Busy { .. } | ProbeError::ProviderUnavailable => 503,
            ProbeError::Provider => 502,
        }
    }

    pub fn code(&self) -> &'static str {
        match self {
            ProbeError::BadRequest(_) => "bad_request",
            ProbeError::TooLarge => "too_large",
            ProbeError::Busy { .. } => "busy",
            ProbeError::ProviderUnavailable => "provider_unavailable",
            ProbeError::Provider => "provider_error",
        }
    }

    pub fn retry_after_secs(&self) -> Option<u64> {
        match self {
            ProbeError::Busy { retry_after_ms } => Some(retry_after_ms.div_ceil(1_000).max(1)),
            _ => None,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ProbeReply {
    pub status: u16,
    pub body: String,
    pub retry_after_secs: Option<u64>,
}

impl std::fmt::Debug for ProbeReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeReply")
            .field("status", &self.status)
            .field("retry_after_secs", &self.retry_after_secs)
            .finish_non_exhaustive()
    }
}

impl From<Result<ProbeOutcome, ProbeError>> for ProbeReply {
    fn from(result: Result<ProbeOutcome, ProbeError>) -> Self {
        match result {
            Ok(outcome) => match serde_json::to_string(&outcome) {
                Ok(body) => ProbeReply {
                    status: 200,
                    body,
                    retry_after_secs: None,
                },
                Err(_) => ProbeReply {
                    status: 500,
                    body: r#"{"error":"internal"}"#.to_string(),
                    retry_after_secs: None,
                },
            },
            Err(error) => ProbeReply {
                status: error.status(),
                body: serde_json::json!({ "error": error.code() }).to_string(),
                retry_after_secs: error.retry_after_secs(),
            },
        }
    }
}

pub fn valid_probe_id(id: &str) -> bool {
    nntune_core::segment_identity::valid_segment_id(id)
}

pub fn parse_request(body: &[u8], pool_user: &str) -> Result<ProbeRequest, ProbeError> {
    if body.len() > MAX_PROBE_BODY_BYTES {
        return Err(ProbeError::TooLarge);
    }
    let req: ProbeRequest = serde_json::from_slice(body)
        .map_err(|_| ProbeError::BadRequest("body must be a probe request"))?;
    if req.user_id.is_empty() || req.user_id.len() > MAX_USER_ID_LEN {
        return Err(ProbeError::BadRequest("invalid user_id"));
    }
    if req.user_id != pool_user {
        return Err(ProbeError::BadRequest("request is for another user's pool"));
    }
    validate_batch(&req.segment_ids)?;
    Ok(req)
}

fn validate_batch(ids: &[String]) -> Result<(), ProbeError> {
    if ids.is_empty() || ids.len() > MAX_PROBE_SEGMENTS {
        return Err(ProbeError::BadRequest(
            "probe batch must be 1..=500 segments",
        ));
    }
    if !ids.iter().all(|id| valid_probe_id(id)) {
        return Err(ProbeError::BadRequest(
            "segment ids must be valid message-ids",
        ));
    }
    Ok(())
}

pub async fn stat_batch<T: Transport>(
    client: &mut NntpClient<T>,
    ids: &[String],
) -> nntune_core::Result<(Vec<String>, Vec<String>)> {
    validate_batch(ids).map_err(|_| nntune_core::Error::Malformed("invalid STAT batch".into()))?;
    stat_batch_with_response(client, ids, || {}).await
}

async fn stat_batch_with_response<T, F>(
    client: &mut NntpClient<T>,
    ids: &[String],
    mut on_response: F,
) -> nntune_core::Result<(Vec<String>, Vec<String>)>
where
    T: Transport,
    F: FnMut(),
{
    let mut present = Vec::new();
    let mut missing = Vec::new();
    let mut response_seen = false;
    for id in ids {
        match client.stat(id).await {
            Ok(_) => {
                present.push(id.clone());
                if !response_seen {
                    response_seen = true;
                    on_response();
                }
            }
            Err(nntune_core::Error::ArticleNotFound(_)) => {
                missing.push(id.clone());
                if !response_seen {
                    response_seen = true;
                    on_response();
                }
            }
            Err(e) => return Err(e),
        }
    }
    Ok((present, missing))
}

pub async fn run_probe<T, D, F, S>(
    pool: &RefCell<Pool<NntpClient<T>>>,
    mut dial: D,
    tick: S,
    req: &ProbeRequest,
) -> Result<ProbeOutcome, ProbeError>
where
    T: Transport,
    D: FnMut() -> F,
    F: Future<Output = nntune_core::Result<NntpClient<T>>>,
    S: Fn(&mut Pool<NntpClient<T>>),
{
    validate_batch(&req.segment_ids)?;
    let (lease, warm, success_epoch, is_probe) = {
        let mut pool = pool.borrow_mut();
        tick(&mut pool);
        let lease = pool.try_acquire(Lane::Ingest).map_err(|e| match e {
            PoolError::Quarantined { retry_after_ms } => ProbeError::Busy { retry_after_ms },
            PoolError::Exhausted => ProbeError::Busy {
                retry_after_ms: LANE_FULL_RETRY_MS,
            },
        })?;
        let warm = pool.take_idle();
        (
            lease,
            warm,
            pool.provider_error_epoch(),
            pool.circuit_state() == CircuitState::HalfOpen,
        )
    };

    if let Some(mut client) = warm {
        let pool_ref = pool;
        let lease_id = lease.id;
        let mut response_seen = false;
        match stat_batch_with_response(&mut client, &req.segment_ids, || {
            response_seen = true;
            if is_probe {
                pool_ref
                    .borrow_mut()
                    .record_success_for_if_epoch_matches(lease_id, success_epoch);
            }
        })
        .await
        {
            Ok(found) => {
                let mut pool = pool.borrow_mut();
                pool.record_reuse();
                pool.record_success_for_if_epoch_matches(lease.id, success_epoch);
                pool.release(lease, Some(client));
                return Ok(outcome(req, found));
            }
            // Workers sockets can report a disconnect as `Other`.
            Err(nntune_core::Error::Io(e))
                if !response_seen
                    && !matches!(e.kind(), ErrorKind::TimedOut | ErrorKind::InvalidData) => {}
            Err(_) => return Err(provider_failed(pool, &tick, lease)),
        }
    }

    let mut client = match dial().await {
        Ok(client) => client,
        Err(_) => return Err(provider_failed(pool, &tick, lease)),
    };
    pool.borrow_mut().record_connect();
    let pool_ref = pool;
    let lease_id = lease.id;
    match stat_batch_with_response(&mut client, &req.segment_ids, || {
        if is_probe {
            pool_ref
                .borrow_mut()
                .record_success_for_if_epoch_matches(lease_id, success_epoch);
        }
    })
    .await
    {
        Ok(found) => {
            let mut pool = pool.borrow_mut();
            pool.record_success_for_if_epoch_matches(lease.id, success_epoch);
            pool.release(lease, Some(client));
            Ok(outcome(req, found))
        }
        Err(_) => Err(provider_failed(pool, &tick, lease)),
    }
}

fn outcome(req: &ProbeRequest, (present, missing): (Vec<String>, Vec<String>)) -> ProbeOutcome {
    ProbeOutcome {
        batch_index: req.batch_index,
        present,
        missing,
    }
}

pub(crate) fn provider_failed<T: Transport>(
    pool: &RefCell<Pool<NntpClient<T>>>,
    tick: &impl Fn(&mut Pool<NntpClient<T>>),
    lease: crate::pool::Lease,
) -> ProbeError {
    let mut pool = pool.borrow_mut();
    tick(&mut pool);
    pool.record_provider_error_for(lease.id);
    pool.release(lease, None);
    ProbeError::Provider
}

pub async fn serve_probe<T, D, F, S>(
    pool: &RefCell<Pool<NntpClient<T>>>,
    pool_user: &str,
    body: &[u8],
    dial: D,
    tick: S,
) -> ProbeReply
where
    T: Transport,
    D: FnMut() -> F,
    F: Future<Output = nntune_core::Result<NntpClient<T>>>,
    S: Fn(&mut Pool<NntpClient<T>>),
{
    let result = match parse_request(body, pool_user) {
        Ok(req) => run_probe(pool, dial, tick, &req).await,
        Err(e) => Err(e),
    };
    ProbeReply::from(result)
}

#[derive(Debug, Default)]
pub struct WallClock {
    last_ms: Cell<Option<u64>>,
}

impl WallClock {
    pub fn sync<C>(&self, pool: &mut Pool<C>, now_ms: u64) {
        let last = self.last_ms.get();
        if let Some(last) = last {
            pool.advance(now_ms.saturating_sub(last));
        }
        self.last_ms
            .set(Some(last.map_or(now_ms, |l| l.max(now_ms))));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(user: &str, ids: &[&str]) -> Vec<u8> {
        serde_json::json!({
            "job_id": "job_01",
            "user_id": user,
            "idempotency_key": "idem_01",
            "batch_index": 2,
            "segment_ids": ids,
        })
        .to_string()
        .into_bytes()
    }

    #[test]
    fn probe_ids_follow_the_ingest_message_id_rule() {
        assert!(valid_probe_id("seg-one@synthetic.invalid"));
        assert!(!valid_probe_id(""));
        assert!(!valid_probe_id(&"a".repeat(513)));
        assert!(valid_probe_id(&format!("{}@b", "a".repeat(248))));
        assert!(!valid_probe_id(&format!("{}@b", "a".repeat(249))));
        assert!(!valid_probe_id("has space@synthetic.invalid"));
        assert!(!valid_probe_id(
            "x@y>\r\nAUTHINFO USER attacker\r\nQUIT\r\n<z"
        ));
        assert!(!valid_probe_id("x@sy\nthetic.invalid"));
        assert!(!valid_probe_id("x\0@synthetic.invalid"));
        assert!(!valid_probe_id("x@y@z"));
        assert!(!valid_probe_id("@synthetic.invalid"));
        assert!(!valid_probe_id("local@"));
        assert!(!valid_probe_id("<seg@synthetic.invalid>"));
    }

    #[test]
    fn parse_accepts_the_ingest_envelope_including_unknown_fields() {
        let json = br#"{"job_id":"job_01","user_id":"user_01","idempotency_key":"idem_01",
            "batch_index":3,"segment_ids":["a@b.invalid"],"segment_bytes":[null]}"#;
        let req = parse_request(json, "user_01").expect("ingest envelope parses");
        assert_eq!(req.batch_index, 3);
        assert_eq!(req.segment_ids, vec!["a@b.invalid".to_string()]);
    }

    #[test]
    fn parse_refuses_bad_envelopes_before_any_dial() {
        let ok = body("user_01", &["a@b.invalid"]);
        assert!(parse_request(&ok, "user_01").is_ok());
        assert_eq!(
            parse_request(&ok, "user_02"),
            Err(ProbeError::BadRequest("request is for another user's pool"))
        );
        assert!(matches!(
            parse_request(b"not json", "user_01"),
            Err(ProbeError::BadRequest(_))
        ));
        assert!(matches!(
            parse_request(&body("user_01", &[]), "user_01"),
            Err(ProbeError::BadRequest(_))
        ));
        let too_many = vec!["a@b.invalid"; MAX_PROBE_SEGMENTS + 1];
        assert!(matches!(
            parse_request(&body("user_01", &too_many), "user_01"),
            Err(ProbeError::BadRequest(_))
        ));
        assert!(matches!(
            parse_request(&body("user_01", &["x@y>\r\nQUIT\r\n<z"]), "user_01"),
            Err(ProbeError::BadRequest(_))
        ));
        let empty_user = body("", &["a@b.invalid"]);
        assert_eq!(
            parse_request(&empty_user, ""),
            Err(ProbeError::BadRequest("invalid user_id"))
        );
        let oversize = vec![b' '; MAX_PROBE_BODY_BYTES + 1];
        assert_eq!(
            parse_request(&oversize, "user_01"),
            Err(ProbeError::TooLarge)
        );
    }

    #[test]
    fn worst_case_valid_batch_fits_the_body_cap() {
        let id = format!("{}@{}", "\"".repeat(124), "\"".repeat(125));
        assert_eq!(id.len(), 250);
        assert!(valid_probe_id(&id));
        let ids = vec![id.as_str(); MAX_PROBE_SEGMENTS];
        let json = body("u".repeat(MAX_USER_ID_LEN).as_str(), &ids);
        assert!(json.len() <= MAX_PROBE_BODY_BYTES, "{} bytes", json.len());
        assert!(parse_request(&json, &"u".repeat(MAX_USER_ID_LEN)).is_ok());
    }

    #[test]
    fn errors_map_to_generic_statuses_and_codes() {
        let busy = ProbeError::Busy {
            retry_after_ms: 1_001,
        };
        assert_eq!((busy.status(), busy.code()), (503, "busy"));
        assert_eq!(busy.retry_after_secs(), Some(2));
        assert_eq!(
            ProbeError::Busy { retry_after_ms: 0 }.retry_after_secs(),
            Some(1)
        );
        assert_eq!(ProbeError::Provider.status(), 502);
        assert_eq!(ProbeError::Provider.retry_after_secs(), None);
        assert_eq!(ProbeError::ProviderUnavailable.status(), 503);
        assert_eq!(ProbeError::TooLarge.status(), 413);
        assert_eq!(ProbeError::BadRequest("x").status(), 400);

        let reply = ProbeReply::from(Err(ProbeError::Provider));
        assert_eq!(reply.status, 502);
        assert_eq!(reply.body, r#"{"error":"provider_error"}"#);
        let reply = ProbeReply::from(Err(busy));
        assert_eq!((reply.status, reply.retry_after_secs), (503, Some(2)));
    }

    #[test]
    fn ok_reply_is_the_outcome_json() {
        let outcome = ProbeOutcome {
            batch_index: 1,
            present: vec!["a@b.invalid".into()],
            missing: vec!["c@d.invalid".into()],
        };
        let reply = ProbeReply::from(Ok(outcome.clone()));
        assert_eq!(reply.status, 200);
        let back: ProbeOutcome = serde_json::from_str(&reply.body).unwrap();
        assert_eq!(back, outcome);
    }

    #[test]
    fn wall_clock_advances_by_elapsed_time_and_never_backwards() {
        let mut pool: Pool<u32> = Pool::new(2);
        let clock = WallClock::default();
        clock.sync(&mut pool, 10_000);
        for _ in 0..crate::pool::CIRCUIT_FAILURE_THRESHOLD {
            pool.record_provider_error();
        }
        clock.sync(&mut pool, 10_500);
        assert!(pool.quarantined());
        clock.sync(&mut pool, 9_000);
        clock.sync(&mut pool, 39_999);
        assert!(
            pool.quarantined(),
            "the 30-second open interval is not over"
        );
        clock.sync(&mut pool, 40_000);
        assert!(!pool.quarantined());
    }
}
