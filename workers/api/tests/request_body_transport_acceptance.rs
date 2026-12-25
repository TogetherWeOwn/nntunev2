use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context as TaskContext, Poll};

use nntune_api::worker_entry::{
    collect_body, dispatch_collected, BodyChunkStream, BodyReadError, BodySource, CollectedBody,
};
use nntune_api::{auth, handlers, session, vault};

const NOW: u64 = 1_700_000_000;
const RP: &str = "passkey.example.com";
const ORIGIN: &str = "https://passkey.example.com";
const SOURCE_IP: &str = "198.51.100.9";
const PUBLIC_HOST: &str = "news.example.com";
const PUBLIC_IP: &str = "93.184.216.34";
const SECRET: &[u8] = b"acceptance-primary-secret-fits-32-bytes!";
const MAX: usize = handlers::MAX_BODY_BYTES;

const REJECT_STATUS: u16 = 400;
const REJECT_BODY: &str =
    r#"{"code":"invalid_request","message":"invalid request","retryable":false}"#;
const TEMPLATE_BODY: &[u8] = b"TEMPLATE-BODY-MUST-BE-REPLACED";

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

enum Step {
    Chunk(Vec<u8>),
    Fail,
    Pending,
}

struct FakeStream {
    steps: VecDeque<Step>,
    repeat: Option<(usize, usize)>,
    polls: Rc<Cell<usize>>,
}

impl FakeStream {
    fn new(steps: Vec<Step>) -> (Self, Rc<Cell<usize>>) {
        let polls = Rc::new(Cell::new(0));
        (
            Self {
                steps: steps.into(),
                repeat: None,
                polls: Rc::clone(&polls),
            },
            polls,
        )
    }

    fn repeating(chunk_len: usize, count: usize) -> (Self, Rc<Cell<usize>>) {
        let (mut stream, polls) = Self::new(Vec::new());
        stream.repeat = Some((chunk_len, count));
        (stream, polls)
    }

    fn of_chunks(chunks: Vec<&[u8]>) -> (Self, Rc<Cell<usize>>) {
        Self::new(
            chunks
                .into_iter()
                .map(|c| Step::Chunk(c.to_vec()))
                .collect(),
        )
    }
}

impl BodyChunkStream for FakeStream {
    fn poll_next_chunk(
        &mut self,
        _cx: &mut TaskContext<'_>,
    ) -> Poll<Option<Result<Vec<u8>, BodyReadError>>> {
        self.polls.set(self.polls.get() + 1);
        if let Some(step) = self.steps.pop_front() {
            return match step {
                Step::Chunk(bytes) => Poll::Ready(Some(Ok(bytes))),
                Step::Fail => Poll::Ready(Some(Err(BodyReadError))),
                Step::Pending => Poll::Pending,
            };
        }
        if let Some((chunk_len, remaining)) = &mut self.repeat {
            if *remaining > 0 {
                *remaining -= 1;
                return Poll::Ready(Some(Ok(vec![0x61; *chunk_len])));
            }
        }
        Poll::Ready(None)
    }
}

fn collect(declared: Option<usize>, source: BodySource<FakeStream>) -> CollectedBody {
    block_on(collect_body(declared, source))
}

#[test]
fn chunk_error_before_any_bytes_is_transport_failure() {
    let (stream, _polls) = FakeStream::new(vec![Step::Fail]);
    assert_eq!(
        collect(None, BodySource::Stream(stream)),
        CollectedBody::TransportFailure
    );
}

#[test]
fn chunk_error_after_partial_json_prefix_is_transport_failure() {
    let (stream, _polls) = FakeStream::new(vec![
        Step::Chunk(br#"{"email":"partial"#.to_vec()),
        Step::Fail,
    ]);
    assert_eq!(
        collect(None, BodySource::Stream(stream)),
        CollectedBody::TransportFailure,
        "partial bytes followed by a stream error must be dropped whole"
    );
}

#[test]
fn valid_chunked_body_assembles_in_order() {
    let (stream, _polls) = FakeStream::of_chunks(vec![b"{\"em", b"ail\":\"a@b", b".example\"}"]);
    assert_eq!(
        collect(None, BodySource::Stream(stream)),
        CollectedBody::Complete(br#"{"email":"a@b.example"}"#.to_vec())
    );
}

#[test]
fn pending_chunks_are_awaited_not_treated_as_end_of_body() {
    let (stream, _polls) = FakeStream::new(vec![
        Step::Pending,
        Step::Chunk(b"he".to_vec()),
        Step::Pending,
        Step::Chunk(b"llo".to_vec()),
    ]);
    assert_eq!(
        collect(None, BodySource::Stream(stream)),
        CollectedBody::Complete(b"hello".to_vec()),
        "Pending means not-yet, never end-of-body or failure"
    );
}

#[test]
fn chunked_oversized_rejects_and_stops_buffering() {
    let (stream, polls) = FakeStream::repeating(8192, 1024);
    assert_eq!(
        collect(None, BodySource::Stream(stream)),
        CollectedBody::Oversized
    );
    assert!(
        polls.get() <= MAX / 8192 + 2,
        "collection must stop pulling at the cap, polled {} times",
        polls.get()
    );
}

#[derive(Default)]
struct CountingStore {
    calls: Cell<usize>,
    users: RefCell<HashMap<String, handlers::UserRecord>>,
    sessions: RefCell<HashMap<String, session::SessionRecord>>,
    magic_inserts: Cell<usize>,
    audits: RefCell<Vec<String>>,
}

impl CountingStore {
    fn bump(&self) {
        self.calls.set(self.calls.get() + 1);
    }
    fn reset_calls(&self) {
        self.calls.set(0);
    }
    fn audits_with(&self, action: &str) -> usize {
        self.audits.borrow().iter().filter(|a| *a == action).count()
    }
}

impl handlers::Store for CountingStore {
    async fn user_by_email(
        &self,
        email: &str,
    ) -> Result<Option<handlers::UserRecord>, handlers::StoreError> {
        self.bump();
        Ok(self.users.borrow().get(email).cloned())
    }
    async fn insert_user(&self, user: &handlers::UserRecord) -> Result<(), handlers::StoreError> {
        self.bump();
        self.users
            .borrow_mut()
            .insert(user.email.clone(), user.clone());
        Ok(())
    }
    async fn insert_challenge(
        &self,
        _challenge: &auth::PasskeyChallenge,
        _user_id: Option<&str>,
        _purpose: &str,
    ) -> Result<(), handlers::StoreError> {
        self.bump();
        Ok(())
    }
    async fn challenge_by_id(
        &self,
        _id: &str,
    ) -> Result<Option<handlers::ChallengeRow>, handlers::StoreError> {
        self.bump();
        Ok(None)
    }
    async fn insert_credential(
        &self,
        _credential: &auth::PasskeyCredential,
    ) -> Result<(), handlers::StoreError> {
        self.bump();
        Ok(())
    }
    async fn credential_by_id(
        &self,
        _cred_id_b64url: &str,
    ) -> Result<Option<auth::PasskeyCredential>, handlers::StoreError> {
        self.bump();
        Ok(None)
    }
    async fn credentials_for_user(
        &self,
        _user_id: &str,
    ) -> Result<Vec<auth::PasskeyCredential>, handlers::StoreError> {
        self.bump();
        Ok(Vec::new())
    }
    async fn advance_sign_count(
        &self,
        _cred_id_b64url: &str,
        _expected: u32,
        _new: u32,
    ) -> Result<bool, handlers::StoreError> {
        self.bump();
        Ok(false)
    }
    async fn insert_magic(
        &self,
        _record: &auth::MagicLinkRecord,
    ) -> Result<(), handlers::StoreError> {
        self.bump();
        self.magic_inserts.set(self.magic_inserts.get() + 1);
        Ok(())
    }
    async fn magic_by_hash(
        &self,
        _token_hash: &str,
    ) -> Result<Option<auth::MagicLinkRecord>, handlers::StoreError> {
        self.bump();
        Ok(None)
    }
    async fn reserve_rate_limit(
        &self,
        _scope_key: &str,
        _action: &str,
        _limit: u64,
        _now: u64,
        _window_secs: u64,
    ) -> Result<bool, handlers::StoreError> {
        self.bump();
        Ok(true)
    }
    async fn prune_expired_challenges(&self, _now: u64) -> Result<(), handlers::StoreError> {
        self.bump();
        Ok(())
    }
    async fn invite_by_hash(
        &self,
        _code_hash: &str,
    ) -> Result<Option<auth::InviteRecord>, handlers::StoreError> {
        self.bump();
        Ok(None)
    }
    async fn insert_session(
        &self,
        record: &session::SessionRecord,
    ) -> Result<(), handlers::StoreError> {
        self.bump();
        self.sessions
            .borrow_mut()
            .insert(record.id.clone(), record.clone());
        Ok(())
    }
    async fn session_by_id(
        &self,
        id: &str,
    ) -> Result<Option<session::SessionRecord>, handlers::StoreError> {
        self.bump();
        Ok(self.sessions.borrow().get(id).cloned())
    }
    async fn rotate_session_row(
        &self,
        _id: &str,
        _expected_counter: u32,
        _new_counter: u32,
        _new_expires_at: u64,
    ) -> Result<bool, handlers::StoreError> {
        self.bump();
        Ok(false)
    }
    async fn revoke_session(&self, _id: &str) -> Result<(), handlers::StoreError> {
        self.bump();
        Ok(())
    }
    async fn revoke_sessions_and_native_credentials(
        &self,
        _user_id: &str,
        _now: u64,
    ) -> Result<u64, handlers::StoreError> {
        self.bump();
        Ok(0)
    }
    async fn insert_audit(&self, event: &vault::AuditEvent) -> Result<(), handlers::StoreError> {
        self.bump();
        self.audits.borrow_mut().push(event.action.clone());
        Ok(())
    }
}

impl auth::SingleUseStore for CountingStore {
    async fn claim(&self, _candidate: auth::SingleUseClaim<'_>) -> Result<u64, auth::AuthError> {
        self.bump();
        Ok(0)
    }
}

#[derive(Default)]
struct CountingMailer {
    sent: Cell<usize>,
}

impl handlers::Mailer for CountingMailer {
    async fn send_magic_link(
        &self,
        _email: &str,
        _token: &str,
    ) -> Result<(), handlers::StoreError> {
        self.sent.set(self.sent.get() + 1);
        Ok(())
    }
}

#[derive(Default)]
struct CountingDialer {
    probes: Cell<usize>,
}

impl handlers::Dialer for CountingDialer {
    async fn probe(&self, _target: &vault::ValidatedTarget, _tls: bool) -> bool {
        self.probes.set(self.probes.get() + 1);
        true
    }
}

#[derive(Default)]
struct CountingDns {
    resolves: Cell<usize>,
}

impl handlers::AsyncDns for CountingDns {
    fn resolve<'a>(&'a self, host: &'a str) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + 'a>> {
        self.resolves.set(self.resolves.get() + 1);
        let addresses = if host == PUBLIC_HOST {
            vec![PUBLIC_IP.parse().expect("fixture ip")]
        } else {
            Vec::new()
        };
        Box::pin(async move { addresses })
    }
}

struct Harness {
    config: handlers::Config,
    store: CountingStore,
    mailer: CountingMailer,
    dialer: CountingDialer,
    dns: CountingDns,
}

fn harness() -> Harness {
    Harness {
        config: handlers::Config::new(
            RP,
            ORIGIN,
            SECRET.to_vec(),
            [7u8; 32],
            1,
            3600,
            false,
            false,
            None,
        )
        .expect("test config is valid"),
        store: CountingStore::default(),
        mailer: CountingMailer::default(),
        dialer: CountingDialer::default(),
        dns: CountingDns::default(),
    }
}

impl Harness {
    fn ctx(&self) -> handlers::Ctx<'_, CountingStore, CountingMailer, CountingDialer, CountingDns> {
        handlers::Ctx {
            cfg: &self.config,
            store: &self.store,
            mailer: &self.mailer,
            dialer: &self.dialer,
            dns: &self.dns,
            now: NOW,
            source_ip: SOURCE_IP.to_string(),
            stripe: &nntune_api::stripe::NoStripeTransport,
        }
    }

    fn dispatch(
        &self,
        method: &str,
        path: &str,
        cookie: Option<String>,
        declared: Option<usize>,
        source: BodySource<FakeStream>,
    ) -> handlers::Response {
        let request = handlers::Request {
            method: method.to_string(),
            path: path.to_string(),
            cookie,
            origin: Some(ORIGIN.to_string()),
            authorization: None,
            stripe_signature: None,
            body: TEMPLATE_BODY.to_vec(),
        };
        let ctx = self.ctx();
        block_on(async {
            let collected = collect_body(declared, source).await;
            dispatch_collected(collected, request, |req| async move {
                handlers::handle(&ctx, &req).await
            })
            .await
        })
    }

    fn assert_no_side_effects(&self, context: &str) {
        assert_eq!(self.store.calls.get(), 0, "{context}: store touched");
        assert_eq!(self.mailer.sent.get(), 0, "{context}: mailer touched");
        assert_eq!(self.dialer.probes.get(), 0, "{context}: dialer touched");
        assert_eq!(self.dns.resolves.get(), 0, "{context}: DNS touched");
    }

    fn seed_session(&self, user_id: &str) -> String {
        let token = session::issue_session(SECRET, user_id, NOW, 3600).expect("issue session");
        let claims = session::verify_session(SECRET, &token, NOW).expect("verify session");
        self.store.sessions.borrow_mut().insert(
            claims.session_id.clone(),
            session::SessionRecord {
                id: claims.session_id,
                user_id: user_id.to_string(),
                created_at: NOW,
                expires_at: NOW + 3600,
                rotation_counter: 0,
                revoked: false,
            },
        );
        format!("{}={}", session::COOKIE_NAME, token)
    }
}

#[test]
fn e2e_chunk_error_after_valid_json_prefix_dispatches_nothing() {
    let harness = harness();
    harness.store.users.borrow_mut().insert(
        "valid@example.com".to_string(),
        handlers::UserRecord {
            id: "user-1".to_string(),
            email: "valid@example.com".to_string(),
            created_at: NOW,
        },
    );
    let (stream, _polls) = FakeStream::new(vec![
        Step::Chunk(br#"{"email":"valid@example.com"}"#.to_vec()),
        Step::Fail,
    ]);
    let response = harness.dispatch(
        "POST",
        "/v1/auth/magic/start",
        None,
        None,
        BodySource::Stream(stream),
    );
    assert_eq!(response.status, REJECT_STATUS);
    assert_eq!(response.body, REJECT_BODY);
    assert!(response.set_cookie.is_none());
    harness.assert_no_side_effects("valid prefix then chunk error");
    assert_eq!(harness.store.magic_inserts.get(), 0);
}

#[test]
fn e2e_setup_failure_on_revoke_all_dispatches_nothing() {
    let harness = harness();
    let cookie = harness.seed_session("session-user");
    harness.store.reset_calls();

    let response = harness.dispatch(
        "POST",
        "/v1/session/revoke-all",
        Some(cookie),
        None,
        BodySource::SetupFailed,
    );
    assert_eq!(response.status, REJECT_STATUS);
    assert_eq!(response.body, REJECT_BODY);
    harness.assert_no_side_effects("setup failure on revoke-all");
    assert_eq!(harness.store.audits_with("session.revoke_all"), 0);
}

#[test]
fn e2e_valid_complete_body_dispatches_and_mails() {
    let harness = harness();
    harness.store.users.borrow_mut().insert(
        "valid@example.com".to_string(),
        handlers::UserRecord {
            id: "user-1".to_string(),
            email: "valid@example.com".to_string(),
            created_at: NOW,
        },
    );
    let (stream, _polls) =
        FakeStream::of_chunks(vec![br#"{"email":"valid"#.as_slice(), b"@example.com\"}"]);
    let body_len = br#"{"email":"valid@example.com"}"#.len();
    let response = harness.dispatch(
        "POST",
        "/v1/auth/magic/start",
        None,
        Some(body_len),
        BodySource::Stream(stream),
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.body, r#"{"ok":true}"#);
    assert_eq!(
        harness.mailer.sent.get(),
        1,
        "control: the same payload, delivered completely, does mail"
    );
    assert_eq!(harness.store.magic_inserts.get(), 1);
    assert!(harness.store.calls.get() > 0);
}

#[test]
fn e2e_bodyless_authenticated_post_still_dispatches() {
    let harness = harness();
    let cookie = harness.seed_session("session-user");
    harness.store.reset_calls();
    let response = harness.dispatch(
        "POST",
        "/v1/session/revoke-all",
        Some(cookie),
        None,
        BodySource::Bodyless,
    );
    assert_eq!(response.status, 200, "{}", response.body);
    assert_eq!(response.body, r#"{"ok":true}"#);
    assert!(harness.store.calls.get() > 0, "session lookup happened");
    assert_eq!(harness.store.audits_with("session.revoke_all"), 1);
}

#[test]
fn worker_entry_dispatch_uses_the_tested_collection_and_gate() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/worker_entry.rs");
    let source = std::fs::read_to_string(&path).expect("read worker entry source");
    let production = match source.split("#[cfg(test)]").next() {
        Some(head) => head,
        None => &source,
    };
    let code: String = production
        .lines()
        .map(|line| match line.find("//") {
            Some(idx) => &line[..idx],
            None => line,
        })
        .collect::<Vec<_>>()
        .join("\n");

    let dispatch_at = code
        .find("pub async fn dispatch(")
        .expect("worker dispatch entry exists");
    let dispatch_code = &code[dispatch_at..];
    let transport_at = code
        .find("async fn collect_worker_body(")
        .expect("worker transport exists");
    let transport_code = &code[transport_at..dispatch_at];
    assert!(
        dispatch_code.contains("collect_worker_body(&mut req, body_cap)")
            && transport_code.contains("collect_body_with_cap(declared_len, source, body_cap)"),
        "Worker dispatch must collect through the tested collection seam"
    );
    assert!(
        dispatch_code.contains("handlers::max_body_bytes("),
        "Worker dispatch must pass the per-route bound (not a literal cap) \
         so collection cannot drift from the in-handler gate"
    );
    assert!(
        dispatch_code.contains("dispatch_collected("),
        "Worker dispatch must reach the handlers only through the tested gate"
    );
    assert!(
        transport_code.contains("BodySource::Bodyless")
            && transport_code.contains("BodySource::SetupFailed")
            && transport_code.contains("BodySource::Stream("),
        "Worker dispatch must classify bodyless vs setup-failure vs stream \
         from the actual runtime request"
    );
    assert!(
        !code.contains("if let Ok(mut stream) = req.stream()"),
        "the setup-error-swallowing read must be gone: stream() failure on \
         a present body is SetupFailed, not an empty body"
    );
    assert!(
        !code.contains("Err(_) => break"),
        "the chunk-error-swallowing read must be gone: a chunk error is a \
         transport failure, not a partial-body dispatch"
    );
}
