use std::cell::Cell;
use std::collections::VecDeque;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context as TaskContext, Poll};

use nntune_api::worker_entry::{
    collect_body, dispatch_collected, BodyChunkStream, BodyReadError, BodySource, CollectedBody,
};
use nntune_api::{auth, handlers, session, vault};

const MAX: usize = handlers::MAX_BODY_BYTES;
const REJECT_STATUS: u16 = 400;
const CANARY: &str = "CANARY-BODY-BYTES-7f3a";

fn canary_body(len: usize) -> Vec<u8> {
    let mut body = Vec::with_capacity(len);
    while body.len() < len {
        body.extend_from_slice(CANARY.as_bytes());
    }
    body.truncate(len);
    body
}

fn block_on<F: Future>(future: F) -> F::Output {
    let waker = std::task::Waker::noop();
    let mut context = TaskContext::from_waker(waker);
    let mut future = std::pin::pin!(future);
    for _ in 0..10_000 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) {
            return value;
        }
    }
    panic!("deterministic fake unexpectedly awaited external work");
}

fn assert_invalid_request_envelope(response: &handlers::Response, context: &str) {
    assert_eq!(
        response.status, REJECT_STATUS,
        "{context}: status must stay 400, body: {}",
        response.body
    );
    assert!(
        response.set_cookie.is_none(),
        "{context}: the rejection must never set a cookie"
    );
    assert!(
        !response.body.contains(CANARY),
        "{context}: rejection must never echo raw request-body bytes: {}",
        response.body
    );
    let parsed: serde_json::Value = serde_json::from_str(&response.body)
        .unwrap_or_else(|_| panic!("{context}: rejection body must be JSON: {}", response.body));
    assert_eq!(
        parsed["code"], "invalid_request",
        "{context}: body must carry the registry code, got: {parsed}"
    );
    assert_eq!(
        parsed["retryable"], false,
        "{context}: a malformed/oversize request is never retryable as sent, got: {parsed}"
    );
    assert_eq!(
        parsed["message"], "invalid request",
        "{context}: the envelope change must keep the existing wording, got: {parsed}"
    );
    assert!(
        parsed.get("error").is_none(),
        "{context}: the legacy {{\"error\": ...}} shape must be gone, got: {parsed}"
    );
    let object = parsed
        .as_object()
        .unwrap_or_else(|| panic!("{context}: body must be a JSON object, got: {parsed}"));
    let mut keys: Vec<&str> = object.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        ["code", "message", "retryable"],
        "{context}: envelope is exactly {{code, message, retryable}} — no extra \
         field can smuggle body bytes or request detail into the 400 body"
    );
}

struct UnreachableStore;

macro_rules! unreachable_store {
    ($($name:ident($($arg:ident : $ty:ty),*) -> $ret:ty),* $(,)?) => {
        $(fn $name(&self, $($arg: $ty),*) -> impl Future<Output = $ret> {
            async move {
                let _ = ($($arg,)*);
                panic!("oversize gate / healthz must not touch the store");
            }
        })*
    };
}

impl handlers::Store for UnreachableStore {
    unreachable_store! {
        user_by_email(email: &str) -> Result<Option<handlers::UserRecord>, handlers::StoreError>,
        insert_user(user: &handlers::UserRecord) -> Result<(), handlers::StoreError>,
        insert_challenge(challenge: &auth::PasskeyChallenge, user_id: Option<&str>, purpose: &str) -> Result<(), handlers::StoreError>,
        challenge_by_id(id: &str) -> Result<Option<handlers::ChallengeRow>, handlers::StoreError>,
        insert_credential(credential: &auth::PasskeyCredential) -> Result<(), handlers::StoreError>,
        credential_by_id(cred_id_b64url: &str) -> Result<Option<auth::PasskeyCredential>, handlers::StoreError>,
        credentials_for_user(user_id: &str) -> Result<Vec<auth::PasskeyCredential>, handlers::StoreError>,
        advance_sign_count(cred_id_b64url: &str, expected: u32, new: u32) -> Result<bool, handlers::StoreError>,
        insert_magic(record: &auth::MagicLinkRecord) -> Result<(), handlers::StoreError>,
        magic_by_hash(token_hash: &str) -> Result<Option<auth::MagicLinkRecord>, handlers::StoreError>,
        reserve_rate_limit(scope_key: &str, action: &str, limit: u64, now: u64, window_secs: u64) -> Result<bool, handlers::StoreError>,
        prune_expired_challenges(now: u64) -> Result<(), handlers::StoreError>,
        invite_by_hash(code_hash: &str) -> Result<Option<auth::InviteRecord>, handlers::StoreError>,
        insert_session(record: &session::SessionRecord) -> Result<(), handlers::StoreError>,
        session_by_id(id: &str) -> Result<Option<session::SessionRecord>, handlers::StoreError>,
        rotate_session_row(id: &str, expected_counter: u32, new_counter: u32, new_expires_at: u64) -> Result<bool, handlers::StoreError>,
        revoke_session(id: &str) -> Result<(), handlers::StoreError>,
        revoke_sessions_and_native_credentials(user_id: &str, now: u64) -> Result<u64, handlers::StoreError>,
        insert_audit(event: &vault::AuditEvent) -> Result<(), handlers::StoreError>
    }
}

impl auth::SingleUseStore for UnreachableStore {
    async fn claim(&self, _candidate: auth::SingleUseClaim<'_>) -> Result<u64, auth::AuthError> {
        panic!("oversize gate / healthz must not touch the store");
    }
}

struct UnreachableMailer;

impl handlers::Mailer for UnreachableMailer {
    async fn send_magic_link(
        &self,
        _email: &str,
        _token: &str,
    ) -> Result<(), handlers::StoreError> {
        panic!("oversize gate / healthz must not touch the mailer");
    }
}

struct UnreachableDialer;

impl handlers::Dialer for UnreachableDialer {
    async fn probe(&self, _target: &vault::ValidatedTarget, _tls: bool) -> bool {
        panic!("oversize gate / healthz must not touch the dialer");
    }
}

struct UnreachableDns;

impl handlers::AsyncDns for UnreachableDns {
    fn resolve<'a>(&'a self, _host: &'a str) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + 'a>> {
        panic!("oversize gate / healthz must not touch DNS");
    }
}

fn handle(body: Vec<u8>) -> handlers::Response {
    let config = handlers::Config::new(
        "passkey.example.com",
        "https://passkey.example.com",
        b"acceptance-primary-secret-fits-32-bytes!".to_vec(),
        [7u8; 32],
        1,
        3600,
        false,
        false,
        None,
    )
    .expect("test config is valid");
    let store = UnreachableStore;
    let mailer = UnreachableMailer;
    let dialer = UnreachableDialer;
    let dns = UnreachableDns;
    let ctx = handlers::Ctx {
        cfg: &config,
        store: &store,
        mailer: &mailer,
        dialer: &dialer,
        dns: &dns,
        now: 1_700_000_000,
        source_ip: "198.51.100.9".to_string(),
        stripe: &nntune_api::stripe::NoStripeTransport,
    };
    let request = handlers::Request {
        method: "GET".to_string(),
        path: "/healthz".to_string(),
        cookie: None,
        origin: None,
        authorization: None,
        stripe_signature: None,
        body,
    };
    block_on(handlers::handle(&ctx, &request))
}

#[test]
fn handler_gate_still_passes_exactly_at_cap() {
    let response = handle(vec![0x61; MAX]);
    assert_eq!(
        response.status, 200,
        "an exactly-at-cap body must pass the in-handler size gate: {}",
        response.body
    );
    assert_eq!(response.body, r#"{"build_sha":"unknown","ok":true}"#);
}

fn template_request() -> handlers::Request {
    handlers::Request {
        method: "POST".to_string(),
        path: "/v1/session/refresh".to_string(),
        cookie: None,
        origin: None,
        authorization: None,
        stripe_signature: None,
        body: canary_body(64),
    }
}

fn dispatch_rejection(collected: CollectedBody) -> handlers::Response {
    let calls = Rc::new(Cell::new(0usize));
    let seen = Rc::clone(&calls);
    let response = block_on(dispatch_collected(
        collected,
        template_request(),
        move |_req| {
            seen.set(seen.get() + 1);
            async {
                handlers::Response {
                    status: 200,
                    body: "HANDLER-RAN".to_string(),
                    set_cookie: Some("must-never-appear".to_string()),
                    retry_after: None,
                    extra_headers: Vec::new(),
                }
            }
        },
    ));
    assert_eq!(calls.get(), 0, "a rejected body must dispatch nothing");
    response
}

#[test]
fn transport_failure_dispatch_gate_answers_the_same_envelope() {
    let oversized = dispatch_rejection(CollectedBody::Oversized);
    let transport = dispatch_rejection(CollectedBody::TransportFailure);
    assert_invalid_request_envelope(&transport, "dispatch gate (transport failure)");
    assert_eq!(
        oversized.body, transport.body,
        "oversized and transport-failure rejections are the one uniform body"
    );
    assert_eq!(oversized.status, transport.status);
}

#[test]
fn complete_body_still_dispatches_through_the_gate() {
    let calls = Rc::new(Cell::new(0usize));
    let seen = Rc::clone(&calls);
    let response = block_on(dispatch_collected(
        CollectedBody::Complete(br#"{"ok":true}"#.to_vec()),
        template_request(),
        move |req| {
            seen.set(seen.get() + 1);
            let body_len = req.body.len();
            async move {
                handlers::Response {
                    status: 200,
                    body: format!(r#"{{"body_len":{body_len}}}"#),
                    set_cookie: None,
                    retry_after: None,
                    extra_headers: Vec::new(),
                }
            }
        },
    ));
    assert_eq!(calls.get(), 1);
    assert_eq!(response.status, 200);
    assert_eq!(response.body, r#"{"body_len":11}"#);
}

struct FakeStream {
    chunks: VecDeque<Vec<u8>>,
    polls: Rc<Cell<usize>>,
}

impl FakeStream {
    fn one_chunk(bytes: Vec<u8>) -> (Self, Rc<Cell<usize>>) {
        let polls = Rc::new(Cell::new(0));
        (
            Self {
                chunks: [bytes].into(),
                polls: Rc::clone(&polls),
            },
            polls,
        )
    }
}

impl BodyChunkStream for FakeStream {
    fn poll_next_chunk(
        &mut self,
        _cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Vec<u8>, BodyReadError>>> {
        self.polls.set(self.polls.get() + 1);
        match self.chunks.pop_front() {
            Some(bytes) => Poll::Ready(Some(Ok(bytes))),
            None => Poll::Ready(None),
        }
    }
}

#[test]
fn declared_oversize_maps_to_the_envelope_without_reading_the_body() {
    let (stream, polls) = FakeStream::one_chunk(canary_body(MAX + 1));
    let collected = block_on(collect_body(Some(MAX + 1), BodySource::Stream(stream)));
    assert_eq!(collected, CollectedBody::Oversized);
    assert_eq!(
        polls.get(),
        0,
        "an oversized declared length short-circuits before any buffering"
    );
    let response = dispatch_rejection(collected);
    assert_invalid_request_envelope(&response, "declared oversize end-to-end");
}

#[test]
fn chunked_oversize_maps_to_the_envelope_and_echoes_no_raw_bytes() {
    let (stream, _polls) = FakeStream::one_chunk(canary_body(MAX + 1));
    let collected = block_on(collect_body(None, BodySource::Stream(stream)));
    assert_eq!(collected, CollectedBody::Oversized);
    let response = dispatch_rejection(collected);
    assert_invalid_request_envelope(&response, "chunked oversize end-to-end");
    assert!(
        response.body.len() < 200,
        "the rejection is the fixed envelope, never the oversize payload: {}",
        response.body
    );
}
