use std::cell::RefCell;
use std::future::Future;

use nntune_core::nntp::NntpClient;
use nntune_core::transport::{is_article_limit_error, Transport};
use serde::{Deserialize, Serialize};

use crate::pool::{CircuitState, Lane, Pool, PoolError};
use crate::probe::{
    provider_failed, valid_probe_id, ProbeError, LANE_FULL_RETRY_MS, MAX_USER_ID_LEN,
};

pub const MAX_BODY_REQUEST_BYTES: usize = 64 * 1024;

pub const MAX_BODY_ARTICLE_BYTES: usize = 16 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BodyRequest {
    pub job_id: String,
    pub user_id: String,
    pub idempotency_key: String,
    pub segment_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BodyOutcome {
    Bytes(Vec<u8>),
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BodyReply {
    pub status: u16,
    pub body: Vec<u8>,
    pub content_type: &'static str,
    pub retry_after_secs: Option<u64>,
}

impl From<Result<BodyOutcome, ProbeError>> for BodyReply {
    fn from(result: Result<BodyOutcome, ProbeError>) -> Self {
        match result {
            Ok(BodyOutcome::Bytes(bytes)) => BodyReply {
                status: 200,
                body: bytes,
                content_type: "application/octet-stream",
                retry_after_secs: None,
            },
            Ok(BodyOutcome::Missing) => BodyReply {
                status: 404,
                body: br#"{"error":"missing"}"#.to_vec(),
                content_type: "application/json",
                retry_after_secs: None,
            },
            Err(error) => BodyReply {
                status: error.status(),
                body: serde_json::json!({ "error": error.code() })
                    .to_string()
                    .into_bytes(),
                content_type: "application/json",
                retry_after_secs: error.retry_after_secs(),
            },
        }
    }
}

pub fn parse_body_request(body: &[u8], pool_user: &str) -> Result<BodyRequest, ProbeError> {
    if body.len() > MAX_BODY_REQUEST_BYTES {
        return Err(ProbeError::TooLarge);
    }
    let req: BodyRequest = serde_json::from_slice(body)
        .map_err(|_| ProbeError::BadRequest("body must be a body request"))?;
    if req.user_id.is_empty() || req.user_id.len() > MAX_USER_ID_LEN {
        return Err(ProbeError::BadRequest("invalid user_id"));
    }
    if req.user_id != pool_user {
        return Err(ProbeError::BadRequest("request is for another user's pool"));
    }
    validate_segment_id(&req.segment_id)?;
    Ok(req)
}

fn validate_segment_id(segment_id: &str) -> Result<(), ProbeError> {
    if valid_probe_id(segment_id) {
        Ok(())
    } else {
        Err(ProbeError::BadRequest(
            "segment id must be a valid message-id",
        ))
    }
}

enum FetchFail {
    TooLarge,
    TooLargeUnusable,
    Closed,
    Provider,
}

async fn fetch_body<T: Transport>(
    client: &mut NntpClient<T>,
    segment_id: &str,
    on_response: impl FnOnce(),
) -> Result<BodyOutcome, FetchFail> {
    let mut out = Vec::new();
    match client.body_to(segment_id, &mut out).await {
        Ok(()) => {
            on_response();
            if out.len() > MAX_BODY_ARTICLE_BYTES {
                return Err(FetchFail::TooLarge);
            }
            Ok(BodyOutcome::Bytes(out))
        }
        Err(nntune_core::Error::ArticleNotFound(_)) => {
            on_response();
            Ok(BodyOutcome::Missing)
        }
        Err(nntune_core::Error::Io(e)) if is_article_limit_error(&e) => {
            on_response();
            Err(FetchFail::TooLargeUnusable)
        }
        Err(nntune_core::Error::Io(_)) => Err(FetchFail::Closed),
        Err(_) => Err(FetchFail::Provider),
    }
}

pub async fn run_body<T, D, F, S>(
    pool: &RefCell<Pool<NntpClient<T>>>,
    mut dial: D,
    tick: S,
    req: &BodyRequest,
) -> Result<BodyOutcome, ProbeError>
where
    T: Transport,
    D: FnMut() -> F,
    F: Future<Output = nntune_core::Result<NntpClient<T>>>,
    S: Fn(&mut Pool<NntpClient<T>>),
{
    validate_segment_id(&req.segment_id)?;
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
        let lease_id = lease.id;
        let outcome = fetch_body(&mut client, &req.segment_id, || {
            if is_probe {
                pool.borrow_mut()
                    .record_success_for_if_epoch_matches(lease_id, success_epoch);
            }
        })
        .await;
        match outcome {
            Ok(found) => {
                let mut pool = pool.borrow_mut();
                pool.record_reuse();
                pool.record_success_for_if_epoch_matches(lease.id, success_epoch);
                pool.release(lease, Some(client));
                return Ok(found);
            }
            Err(FetchFail::TooLarge) => {
                let mut pool = pool.borrow_mut();
                pool.record_reuse();
                pool.record_success_for_if_epoch_matches(lease.id, success_epoch);
                pool.release(lease, Some(client));
                return Err(ProbeError::TooLarge);
            }
            Err(FetchFail::TooLargeUnusable) => {
                let mut pool = pool.borrow_mut();
                pool.record_success_for_if_epoch_matches(lease.id, success_epoch);
                pool.release(lease, None);
                return Err(ProbeError::TooLarge);
            }
            Err(FetchFail::Closed) => {}
            Err(FetchFail::Provider) => return Err(provider_failed(pool, &tick, lease)),
        }
    }

    let mut client = match dial().await {
        Ok(client) => client,
        Err(_) => return Err(provider_failed(pool, &tick, lease)),
    };
    pool.borrow_mut().record_connect();
    let lease_id = lease.id;
    match fetch_body(&mut client, &req.segment_id, || {
        if is_probe {
            pool.borrow_mut()
                .record_success_for_if_epoch_matches(lease_id, success_epoch);
        }
    })
    .await
    {
        Ok(found) => {
            let mut pool = pool.borrow_mut();
            pool.record_success_for_if_epoch_matches(lease.id, success_epoch);
            pool.release(lease, Some(client));
            Ok(found)
        }
        Err(FetchFail::TooLarge) => {
            let mut pool = pool.borrow_mut();
            pool.record_success_for_if_epoch_matches(lease.id, success_epoch);
            pool.release(lease, Some(client));
            Err(ProbeError::TooLarge)
        }
        Err(FetchFail::TooLargeUnusable) => {
            let mut pool = pool.borrow_mut();
            pool.record_success_for_if_epoch_matches(lease.id, success_epoch);
            pool.release(lease, None);
            Err(ProbeError::TooLarge)
        }
        Err(FetchFail::Closed | FetchFail::Provider) => Err(provider_failed(pool, &tick, lease)),
    }
}

pub async fn serve_body<T, D, F, S>(
    pool: &RefCell<Pool<NntpClient<T>>>,
    pool_user: &str,
    body: &[u8],
    dial: D,
    tick: S,
) -> BodyReply
where
    T: Transport,
    D: FnMut() -> F,
    F: Future<Output = nntune_core::Result<NntpClient<T>>>,
    S: Fn(&mut Pool<NntpClient<T>>),
{
    let result = match parse_body_request(body, pool_user) {
        Ok(req) => run_body(pool, dial, tick, &req).await,
        Err(e) => Err(e),
    };
    BodyReply::from(result)
}
