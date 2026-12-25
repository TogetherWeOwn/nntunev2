use std::cell::RefCell;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use nntune_api::api_error::{spec, ApiError};
use nntune_api::handlers::PairAdmission;
use nntune_api::rate_limit::RateLimitConfig;
use nntune_api::{auth, handlers, session, vault};

const NOW: u64 = 1_700_000_000;
const SOURCE_IP: &str = "198.51.100.9";
const HOURLY_WINDOW_SECS: u64 = 3600;
const BURST_WINDOW_SECS: u64 = 42;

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

struct DenyingStore {
    admission: Option<PairAdmission>,
    pair_actions: RefCell<Vec<(String, String)>>,
}

impl DenyingStore {
    fn denying(admission: PairAdmission) -> Self {
        Self {
            admission: Some(admission),
            pair_actions: RefCell::new(Vec::new()),
        }
    }

    fn failing() -> Self {
        Self {
            admission: None,
            pair_actions: RefCell::new(Vec::new()),
        }
    }
}

macro_rules! unreachable_store {
    ($($name:ident($($arg:ident : $ty:ty),*) -> $ret:ty),* $(,)?) => {
        $(fn $name(&self, $($arg: $ty),*) -> impl Future<Output = $ret> {
            async move {
                let _ = ($($arg,)*);
                panic!("a throttled register/start must not touch this store method");
            }
        })*
    };
}

impl handlers::Store for DenyingStore {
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

    async fn reserve_rate_limit_pair(
        &self,
        first: handlers::RateLimitBudget<'_>,
        second: handlers::RateLimitBudget<'_>,
        _now: u64,
    ) -> Result<PairAdmission, handlers::StoreError> {
        self.pair_actions
            .borrow_mut()
            .push((first.action.to_string(), second.action.to_string()));
        self.admission.ok_or(handlers::StoreError)
    }
}

impl auth::SingleUseStore for DenyingStore {
    async fn claim(&self, _candidate: auth::SingleUseClaim<'_>) -> Result<u64, auth::AuthError> {
        panic!("a throttled register/start must not claim single-use rows");
    }
}

struct UnreachableMailer;

impl handlers::Mailer for UnreachableMailer {
    async fn send_magic_link(
        &self,
        _email: &str,
        _token: &str,
    ) -> Result<(), handlers::StoreError> {
        panic!("a throttled register/start must send no mail");
    }
}

struct UnreachableDialer;

impl handlers::Dialer for UnreachableDialer {
    async fn probe(&self, _target: &vault::ValidatedTarget, _tls: bool) -> bool {
        panic!("a throttled register/start must not dial");
    }
}

struct UnreachableDns;

impl handlers::AsyncDns for UnreachableDns {
    fn resolve<'a>(&'a self, _host: &'a str) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + 'a>> {
        panic!("a throttled register/start must not resolve DNS");
    }
}

fn throttled_register_start(admission: PairAdmission, email: &str) -> handlers::Response {
    throttled_register_start_on(DenyingStore::denying(admission), email)
}

fn throttled_register_start_on(store: DenyingStore, email: &str) -> handlers::Response {
    let rate_limits = RateLimitConfig {
        auth_window_secs: BURST_WINDOW_SECS,
        ..RateLimitConfig::default()
    };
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
    .expect("test config is valid")
    .with_rate_limits(rate_limits);
    let mailer = UnreachableMailer;
    let dialer = UnreachableDialer;
    let dns = UnreachableDns;
    let ctx = handlers::Ctx {
        cfg: &config,
        store: &store,
        mailer: &mailer,
        dialer: &dialer,
        dns: &dns,
        now: NOW,
        source_ip: SOURCE_IP.to_string(),
        stripe: &nntune_api::stripe::NoStripeTransport,
    };
    let request = handlers::Request {
        method: "POST".to_string(),
        path: "/v1/auth/passkey/register/start".to_string(),
        cookie: None,
        origin: None,
        authorization: None,
        stripe_signature: None,
        body: serde_json::json!({"email": email, "invite_code": "synthetic-invite"})
            .to_string()
            .into_bytes(),
    };
    let response = block_on(handlers::handle(&ctx, &request));
    assert_eq!(
        store.pair_actions.borrow().as_slice(),
        [(
            "auth.start_ip".to_string(),
            "auth.start_ip_burst".to_string()
        )],
        "the denial must be the auth-start budget pair behind throttled()"
    );
    assert_eq!(response.status, 429, "denied start body: {}", response.body);
    assert!(
        response.set_cookie.is_none(),
        "a throttled start must not set a session cookie"
    );
    response
}

fn parsed_body(response: &handlers::Response) -> serde_json::Value {
    serde_json::from_str(&response.body).expect("throttle 429 body must be JSON")
}

#[test]
fn throttled_body_matches_the_canonical_api_error_envelope() {
    let registry = spec("rate_limited");
    assert_eq!((registry.status, registry.retryable), (429, true));

    let response = throttled_register_start(PairAdmission::DeniedFirst, "denied@example.com");
    let parsed = parsed_body(&response);
    let message = parsed["message"].as_str().unwrap_or_else(|| {
        panic!("envelope must carry a string message to compare canonically, got: {parsed}")
    });
    let canonical = ApiError::rate_limited(message);
    assert_eq!((canonical.status, canonical.retryable), (429, true));
    let canonical_body: serde_json::Value =
        serde_json::from_str(&canonical.body_json()).expect("ApiError body must be JSON");
    assert_eq!(
        parsed, canonical_body,
        "throttled() 429 body must equal ApiError::rate_limited's envelope"
    );
}

#[test]
fn retry_after_reports_the_denying_budgets_window() {
    let hourly = throttled_register_start(PairAdmission::DeniedFirst, "denied@example.com");
    assert_eq!(
        hourly.retry_after,
        Some(HOURLY_WINDOW_SECS),
        "first-budget denial must carry the hourly window"
    );
    let burst = throttled_register_start(PairAdmission::DeniedSecond, "denied@example.com");
    assert_eq!(
        burst.retry_after,
        Some(BURST_WINDOW_SECS),
        "second-budget denial must carry the configured burst window"
    );
}

#[test]
fn a_failing_budget_store_waits_the_longer_window() {
    let response = throttled_register_start_on(DenyingStore::failing(), "denied@example.com");
    assert_eq!(
        response.retry_after,
        Some(HOURLY_WINDOW_SECS),
        "an unknown denying budget must report the longer window, not the burst window"
    );
}

#[test]
fn throttled_body_is_email_independent_and_leaks_nothing() {
    let taken = throttled_register_start(PairAdmission::DeniedFirst, "taken-canary@example.com");
    let fresh = throttled_register_start(PairAdmission::DeniedFirst, "fresh-canary@example.com");
    assert_eq!(
        taken.body, fresh.body,
        "throttled bodies must be identical across emails"
    );
    assert_eq!(taken.retry_after, fresh.retry_after);
    for canary in [
        "taken-canary@example.com",
        "fresh-canary@example.com",
        SOURCE_IP,
        "100.9",
    ] {
        assert!(
            !taken.body.contains(canary),
            "429 body must not echo per-request data ({canary}): {}",
            taken.body
        );
    }
}
