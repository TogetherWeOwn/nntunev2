use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::task::{Context as TaskContext, Poll};

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use hmac::{Hmac, KeyInit, Mac};
use nntune_api::handlers::Store;
use nntune_api::meter_sink::TrackMeterMeta;
use nntune_api::native_rest::{issue_credential, Pepper, Scope};
use nntune_api::plan_limits::PlanCaps;
use nntune_api::playback::{
    LeaseAcquire, LeaseRow, SubscriptionRow, HEARTBEAT_INTERVAL_SECS, LEASE_TTL_SECS,
};
use nntune_api::{auth, handlers, session, vault};
use sha2::Sha256;

const NOW: u64 = 1_700_000_000;
const RP: &str = "nntune.com";
const ORIGIN: &str = "https://nntune.com";
const STREAM_ORIGIN: &str = "https://stream.nntune.com";
const SOURCE_IP: &str = "198.51.100.23";
const USER_ID: &str = "user-native-private-source";
const SESSION_SECRET: &[u8] = b"synthetic-session-secret-32bytes!";
const PLAY_GRANT_SECRET: &[u8] = b"synthetic-play-grant-secret-32b!!";
const NATIVE_PEPPER: &[u8] = b"synthetic-native-pepper-32-bytes!";
const PROBE_GRANT_TTL_SECS: u64 = 30;

const PRIVATE_ONLY_TRACK: &str = "track-private-s3-only";
const DUAL_STORAGE_TRACK: &str = "track-private-s3-and-r2";
const R2_ONLY_TRACK: &str = "track-r2-only";

#[derive(Debug, PartialEq, Eq)]
struct VerifiedV2Grant {
    user_id: String,
    track_id: String,
    play_id: String,
    lease_epoch: u64,
    exp_unix: u64,
}

fn verify_v2_grant(token: &str, secret: &[u8]) -> VerifiedV2Grant {
    let rest = token
        .strip_prefix("v2.")
        .unwrap_or_else(|| panic!("expected v2 grant token, got {token:?}"));
    let (payload_b64, sig_b64) = rest
        .split_once('.')
        .unwrap_or_else(|| panic!("expected signed v2 grant payload.sig, got {token:?}"));
    assert!(
        !sig_b64.contains('.'),
        "unexpected extra segment in v2 grant {token:?}"
    );
    let sig = URL_SAFE_NO_PAD
        .decode(sig_b64)
        .expect("v2 grant signature must be valid base64url");
    let mut mac = Hmac::<Sha256>::new_from_slice(secret).expect("valid HMAC key");
    mac.update(payload_b64.as_bytes());
    mac.verify_slice(&sig)
        .expect("v2 grant HMAC signature must verify under PLAY_GRANT_SECRET");
    let payload = String::from_utf8(
        URL_SAFE_NO_PAD
            .decode(payload_b64)
            .expect("v2 grant payload must be valid base64url"),
    )
    .expect("v2 grant payload must be UTF-8");
    let mut parts = payload.split('|');
    let user_id = parts.next().expect("user_id").to_string();
    let track_id = parts.next().expect("track_id").to_string();
    let play_id = parts.next().expect("play_id").to_string();
    let lease_epoch = parts
        .next()
        .expect("lease_epoch")
        .parse::<u64>()
        .expect("numeric lease_epoch");
    let exp_unix = parts
        .next()
        .expect("exp_unix")
        .parse::<u64>()
        .expect("numeric exp_unix");
    assert!(
        parts.next().is_none(),
        "unexpected trailing fields in v2 grant payload {payload:?}"
    );
    VerifiedV2Grant {
        user_id,
        track_id,
        play_id,
        lease_epoch,
        exp_unix,
    }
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
    panic!("deterministic offline test unexpectedly awaited external work");
}

#[derive(Default)]
struct SyntheticPlayStore {
    sessions: RefCell<HashMap<String, session::SessionRecord>>,
    native_credentials: RefCell<HashMap<(u32, String), handlers::NativeCredentialRow>>,
    owned_tracks: RefCell<HashSet<String>>,
    browser_playback_enabled: Cell<bool>,
    private_sources: RefCell<HashSet<String>>,
    r2_tracks: RefCell<HashSet<String>>,
    fail_private_source: Cell<bool>,
    fail_native_stream: Cell<bool>,
    private_source_calls: Cell<usize>,
    stream_probes: RefCell<Vec<String>>,
    acquire_calls: Cell<usize>,
    lease: RefCell<Option<LeaseRow>>,
    next_epoch: Cell<u64>,
}

macro_rules! unreachable_store {
    ($($name:ident($($arg:ident : $ty:ty),*) -> $ret:ty),* $(,)?) => {
        $(fn $name(&self, $($arg: $ty),*) -> impl Future<Output = $ret> {
            async move {
                let _ = ($($arg,)*);
                panic!("POST /v1/plays must not touch unrelated store method {}", stringify!($name));
            }
        })*
    };
}

impl handlers::Store for SyntheticPlayStore {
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
        prune_expired_challenges(now: u64) -> Result<(), handlers::StoreError>,
        invite_by_hash(code_hash: &str) -> Result<Option<auth::InviteRecord>, handlers::StoreError>,
        rotate_session_row(id: &str, expected_counter: u32, new_counter: u32, new_expires_at: u64) -> Result<bool, handlers::StoreError>,
        revoke_session(id: &str) -> Result<(), handlers::StoreError>,
        revoke_sessions_and_native_credentials(user_id: &str, now: u64) -> Result<u64, handlers::StoreError>,
        insert_audit(event: &vault::AuditEvent) -> Result<(), handlers::StoreError>
    }

    fn browser_playback_enabled(&self) -> bool {
        self.browser_playback_enabled.get()
    }

    async fn has_private_source(&self, track_id: &str) -> Result<bool, handlers::StoreError> {
        self.private_source_calls
            .set(self.private_source_calls.get() + 1);
        if self.fail_private_source.get() {
            return Err(handlers::StoreError);
        }
        Ok(self.private_sources.borrow().contains(track_id))
    }

    async fn native_stream_holds(
        &self,
        track_id: &str,
        grant: &str,
    ) -> Result<bool, handlers::StoreError> {
        let verified = verify_v2_grant(grant, PLAY_GRANT_SECRET);
        assert_eq!(verified.user_id, USER_ID, "probe grant must name the user");
        assert_eq!(
            verified.track_id, track_id,
            "probe grant must bind the requested track"
        );
        assert!(
            !verified.play_id.is_empty(),
            "probe grant must carry a play_id"
        );
        assert!(
            (1..=i64::MAX as u64).contains(&verified.lease_epoch),
            "probe grant must carry a persistable lease epoch"
        );
        assert!(
            verified.exp_unix > NOW && verified.exp_unix <= NOW + PROBE_GRANT_TTL_SECS,
            "probe grant must be live and expire within {PROBE_GRANT_TTL_SECS} seconds"
        );
        self.stream_probes.borrow_mut().push(track_id.to_string());
        if self.fail_native_stream.get() {
            return Err(handlers::StoreError);
        }
        Ok(self.r2_tracks.borrow().contains(track_id))
    }

    async fn insert_session(
        &self,
        record: &session::SessionRecord,
    ) -> Result<(), handlers::StoreError> {
        self.sessions
            .borrow_mut()
            .insert(record.id.clone(), record.clone());
        Ok(())
    }

    async fn session_by_id(
        &self,
        id: &str,
    ) -> Result<Option<session::SessionRecord>, handlers::StoreError> {
        Ok(self.sessions.borrow().get(id).cloned())
    }

    async fn account_admitted(&self, user_id: &str) -> Result<bool, handlers::StoreError> {
        Ok(user_id == USER_ID)
    }

    async fn reserve_rate_limit(
        &self,
        _scope_key: &str,
        _action: &str,
        _limit: u64,
        _now: u64,
        _window_secs: u64,
    ) -> Result<bool, handlers::StoreError> {
        Ok(true)
    }

    async fn native_credential_by_hmac(
        &self,
        pepper_version: u32,
        key_hmac: &str,
    ) -> Result<Option<handlers::NativeCredentialRow>, handlers::StoreError> {
        Ok(self
            .native_credentials
            .borrow()
            .get(&(pepper_version, key_hmac.to_string()))
            .cloned())
    }

    async fn api_playback_allowed(&self, user_id: &str) -> Result<bool, handlers::StoreError> {
        Ok(user_id == USER_ID)
    }

    async fn owned_track_target(
        &self,
        user_id: &str,
        target: &str,
    ) -> Result<bool, handlers::StoreError> {
        Ok(user_id == USER_ID && self.owned_tracks.borrow().contains(target))
    }

    async fn live_subscription(
        &self,
        user_id: &str,
    ) -> Result<Option<SubscriptionRow>, handlers::StoreError> {
        if user_id != USER_ID {
            return Ok(None);
        }
        Ok(Some(SubscriptionRow {
            plan_id: "plus".to_string(),
            status: "active".to_string(),
            cancel_at_period_end: false,
            paid_through_at_unix: Some((NOW + 86_400) as i64),
            grace_until_unix: None,
            current_period_end_unix: Some((NOW + 86_400) as i64),
        }))
    }

    async fn plan_caps(&self, _plan_id: &str) -> Result<Option<PlanCaps>, handlers::StoreError> {
        Ok(Some(PlanCaps {
            stream_seconds_month: 360_000,
            max_concurrent_streams: 1,
        }))
    }

    async fn monthly_stream_seconds(
        &self,
        _user_id: &str,
        _period_month: &str,
    ) -> Result<u64, handlers::StoreError> {
        Ok(0)
    }

    async fn playback_lease(
        &self,
        user_id: &str,
    ) -> Result<Option<LeaseRow>, handlers::StoreError> {
        if user_id != USER_ID {
            return Ok(None);
        }
        Ok(self.lease.borrow().clone())
    }

    async fn touch_playback_lease(
        &self,
        user_id: &str,
        session_id: &str,
        play_id: &str,
        epoch: u64,
        now: u64,
        expires_at: u64,
    ) -> Result<bool, handlers::StoreError> {
        if user_id != USER_ID {
            return Ok(false);
        }
        let mut slot = self.lease.borrow_mut();
        let Some(row) = slot.as_mut() else {
            return Ok(false);
        };
        if row.is_live(now)
            && row.session_id == session_id
            && row.play_id == play_id
            && row.epoch == epoch
        {
            row.expires_at = expires_at;
            return Ok(true);
        }
        Ok(false)
    }

    async fn track_meta(
        &self,
        _user_id: &str,
        _track_id: &str,
        _duration_only: bool,
    ) -> Result<TrackMeterMeta, handlers::StoreError> {
        Ok(TrackMeterMeta {
            track_duration_ms: Some(180_000),
            mb_duration_ms: None,
            bitrate_kbps: None,
            file_bytes: None,
        })
    }

    async fn acquire_playback_lease(
        &self,
        user_id: &str,
        session_id: &str,
        track_id: &str,
        play_id: &str,
        now: u64,
        continuation_deadline: u64,
        takeover: bool,
        _max_streams: u32,
    ) -> Result<LeaseAcquire, handlers::StoreError> {
        assert_eq!(user_id, USER_ID);
        self.acquire_calls.set(self.acquire_calls.get() + 1);
        let mut slot = self.lease.borrow_mut();
        if let Some(current) = slot.as_ref() {
            if current.is_live(now) && current.session_id != session_id && !takeover {
                return Ok(LeaseAcquire::Held {
                    retry_after_secs: current.retry_after_secs(now),
                });
            }
        }
        let epoch = self.next_epoch.get() + 1;
        self.next_epoch.set(epoch);
        *slot = Some(LeaseRow {
            session_id: session_id.to_string(),
            track_id: track_id.to_string(),
            play_id: play_id.to_string(),
            epoch,
            expires_at: now
                .saturating_add(LEASE_TTL_SECS)
                .min(continuation_deadline),
            continuation_deadline,
        });
        Ok(LeaseAcquire::Acquired { epoch })
    }
}

impl auth::SingleUseStore for SyntheticPlayStore {
    async fn claim(&self, _candidate: auth::SingleUseClaim<'_>) -> Result<u64, auth::AuthError> {
        panic!("POST /v1/plays must not claim single-use auth rows");
    }
}

struct UnreachableMailer;

impl handlers::Mailer for UnreachableMailer {
    async fn send_magic_link(
        &self,
        _email: &str,
        _token: &str,
    ) -> Result<(), handlers::StoreError> {
        panic!("POST /v1/plays must not send mail");
    }
}

struct UnreachableDialer;

impl handlers::Dialer for UnreachableDialer {
    async fn probe(&self, _target: &vault::ValidatedTarget, _tls: bool) -> bool {
        panic!("POST /v1/plays must not dial");
    }
}

struct UnreachableDns;

impl handlers::AsyncDns for UnreachableDns {
    fn resolve<'a>(&'a self, _host: &'a str) -> Pin<Box<dyn Future<Output = Vec<IpAddr>> + 'a>> {
        panic!("POST /v1/plays must not resolve DNS");
    }
}

#[derive(Clone, Copy, Debug)]
enum NativeClient {
    ApiKey,
    CookieHeadlessOn,
    CookieHeadlessOff,
}

const ALL_CLIENTS: [NativeClient; 3] = [
    NativeClient::ApiKey,
    NativeClient::CookieHeadlessOn,
    NativeClient::CookieHeadlessOff,
];

struct Harness {
    config: handlers::Config,
    store: SyntheticPlayStore,
    cookie: String,
    api_key: String,
}

impl Harness {
    fn new(headless_playback: bool) -> Self {
        let config = handlers::Config::new(
            RP,
            ORIGIN,
            SESSION_SECRET.to_vec(),
            [7u8; 32],
            1,
            3600,
            false,
            false,
            None,
        )
        .expect("synthetic config is valid")
        .with_play_grant_secret(PLAY_GRANT_SECRET.to_vec())
        .with_native_rest_pepper(NATIVE_PEPPER.to_vec(), 1)
        .with_stream_public_origin(Some(STREAM_ORIGIN))
        .with_headless_playback(headless_playback);

        let store = SyntheticPlayStore::default();
        store.browser_playback_enabled.set(true);
        *store.owned_tracks.borrow_mut() = [PRIVATE_ONLY_TRACK, DUAL_STORAGE_TRACK, R2_ONLY_TRACK]
            .map(String::from)
            .into();
        *store.private_sources.borrow_mut() = [PRIVATE_ONLY_TRACK, DUAL_STORAGE_TRACK]
            .map(String::from)
            .into();
        *store.r2_tracks.borrow_mut() =
            [DUAL_STORAGE_TRACK, R2_ONLY_TRACK].map(String::from).into();

        let token =
            session::issue_session(SESSION_SECRET, USER_ID, NOW, 3600).expect("issue session");
        let claims = session::verify_session(SESSION_SECRET, &token, NOW).expect("verify session");
        let record = session::SessionRecord {
            id: claims.session_id,
            user_id: claims.user_id,
            created_at: claims.created_at,
            expires_at: claims.expires_at,
            rotation_counter: claims.rotation_counter,
            revoked: false,
        };
        block_on(store.insert_session(&record)).expect("seed session");
        let cookie = format!("{}={token}", session::COOKIE_NAME);

        let issued = issue_credential(
            USER_ID,
            &[Scope::StreamRead],
            3600,
            NOW,
            &Pepper {
                version: 1,
                bytes: NATIVE_PEPPER,
            },
        )
        .expect("issue synthetic stream:read key");
        store.native_credentials.borrow_mut().insert(
            (issued.record.pepper_version, issued.record.key_hmac.clone()),
            handlers::NativeCredentialRow {
                record: issued.record,
                label: "synthetic-native".to_string(),
                created_from_ip: SOURCE_IP.to_string(),
                last_used_at: None,
            },
        );

        Self {
            config,
            store,
            cookie,
            api_key: issued.display_once,
        }
    }

    fn for_client(client: NativeClient) -> Self {
        let headless = !matches!(client, NativeClient::CookieHeadlessOff);
        Self::new(headless)
    }

    fn post_plays(&self, client: NativeClient, body: serde_json::Value) -> handlers::Response {
        let mailer = UnreachableMailer;
        let dialer = UnreachableDialer;
        let dns = UnreachableDns;
        let ctx = handlers::Ctx {
            cfg: &self.config,
            store: &self.store,
            mailer: &mailer,
            dialer: &dialer,
            dns: &dns,
            now: NOW,
            source_ip: SOURCE_IP.to_string(),
            stripe: &nntune_api::stripe::NoStripeTransport,
        };
        let (cookie, origin, authorization) = match client {
            NativeClient::ApiKey => (None, None, Some(format!("Bearer {}", self.api_key))),
            NativeClient::CookieHeadlessOn | NativeClient::CookieHeadlessOff => {
                (Some(self.cookie.clone()), Some(ORIGIN.to_string()), None)
            }
        };
        let request = handlers::Request {
            method: "POST".to_string(),
            path: "/v1/plays".to_string(),
            cookie,
            origin,
            authorization,
            stripe_signature: None,
            body: body.to_string().into_bytes(),
        };
        block_on(handlers::handle(&ctx, &request))
    }
}

fn assert_refused_without_grant_or_lease(
    client: NativeClient,
    response: &handlers::Response,
    expected_status: u16,
    expected_api_error: Option<(&str, bool)>,
) {
    assert_eq!(
        response.status, expected_status,
        "{client:?} unexpected status: {}",
        response.body
    );
    assert!(
        response.set_cookie.is_none(),
        "{client:?} refusal must not set a cookie"
    );
    for forbidden in [
        "\"grant\"",
        "\"v2.",
        "\"play_id\"",
        "\"stream_url\"",
        "\"lease_epoch\"",
    ] {
        assert!(
            !response.body.contains(forbidden),
            "{client:?} refusal body leaked {forbidden}: {}",
            response.body
        );
    }
    let parsed: serde_json::Value =
        serde_json::from_str(&response.body).expect("refusal body must be JSON");
    assert!(
        parsed.is_object(),
        "{client:?} refusal body must be a JSON object: {parsed}"
    );
    if let Some((expected_code, expected_retryable)) = expected_api_error {
        assert_eq!(parsed["code"], expected_code, "{client:?}: {parsed}");
        assert_eq!(
            parsed["retryable"], expected_retryable,
            "{client:?}: {parsed}"
        );
    }
}

fn assert_issued_play(
    client: NativeClient,
    response: &handlers::Response,
    track_id: &str,
    session_id: &str,
    lease: Option<&LeaseRow>,
) -> serde_json::Value {
    assert_eq!(
        response.status, 200,
        "{client:?} expected 200 for {track_id}, got {}",
        response.body
    );
    assert!(
        response.set_cookie.is_none(),
        "{client:?} play start must not rotate or set a cookie"
    );
    let parsed: serde_json::Value =
        serde_json::from_str(&response.body).expect("play response must be JSON");
    let token = parsed["grant"]
        .as_str()
        .expect("200 play response must include grant");
    let play_id = parsed["play_id"]
        .as_str()
        .expect("200 play response must include play_id");
    let epoch = parsed["lease_epoch"]
        .as_u64()
        .expect("200 play response must include lease_epoch");
    let expires_at = parsed["expires_at"]
        .as_u64()
        .expect("200 play response must include expires_at");
    assert_eq!(
        parsed["stream_url"],
        format!("{STREAM_ORIGIN}/play/{track_id}"),
        "{client:?} stream_url must point to the native R2 play route"
    );
    assert_eq!(
        parsed["heartbeat_interval_secs"], HEARTBEAT_INTERVAL_SECS,
        "{client:?} heartbeat interval"
    );
    let verified = verify_v2_grant(token, PLAY_GRANT_SECRET);
    assert_eq!(verified.user_id, USER_ID);
    assert_eq!(verified.track_id, track_id);
    assert_eq!(verified.play_id, play_id);
    assert_eq!(verified.lease_epoch, epoch);
    assert_eq!(verified.exp_unix, expires_at);
    assert!(verified.exp_unix > NOW);

    let active = lease.expect("200 play response must hold a lease");
    assert_eq!(active.session_id, session_id);
    assert_eq!(active.track_id, track_id);
    assert_eq!(active.play_id, play_id);
    assert_eq!(active.epoch, epoch);
    parsed
}

#[test]
fn private_only_track_is_refused_before_grant_or_lease_for_api_key_and_cookie_clients() {
    for client in ALL_CLIENTS {
        let h = Harness::for_client(client);

        let idle_resp = h.post_plays(
            client,
            serde_json::json!({
                "track_id": PRIVATE_ONLY_TRACK,
                "session_id": "native-player-1",
            }),
        );
        assert_refused_without_grant_or_lease(client, &idle_resp, 404, Some(("not_found", false)));
        assert_eq!(
            h.store.stream_probes.borrow().as_slice(),
            [PRIVATE_ONLY_TRACK],
            "{client:?} must probe the native stream route for a private-source track"
        );
        assert_eq!(
            h.store.acquire_calls.get(),
            0,
            "{client:?} must refuse before calling acquire_playback_lease"
        );
        assert!(
            h.store.lease.borrow().is_none(),
            "{client:?} must leave no lease on idle refusal"
        );

        let seed_resp = h.post_plays(
            client,
            serde_json::json!({
                "track_id": R2_ONLY_TRACK,
                "session_id": "native-player-1",
            }),
        );
        assert_issued_play(
            client,
            &seed_resp,
            R2_ONLY_TRACK,
            "native-player-1",
            h.store.lease.borrow().as_ref(),
        );
        let incumbent = h.store.lease.borrow().clone();
        let acquires_before = h.store.acquire_calls.get();

        let takeover_resp = h.post_plays(
            client,
            serde_json::json!({
                "track_id": PRIVATE_ONLY_TRACK,
                "session_id": "native-player-2",
                "takeover": true,
            }),
        );
        assert_refused_without_grant_or_lease(
            client,
            &takeover_resp,
            404,
            Some(("not_found", false)),
        );
        assert_eq!(
            h.store.acquire_calls.get(),
            acquires_before,
            "{client:?} takeover refusal must not call acquire_playback_lease"
        );
        assert_eq!(
            *h.store.lease.borrow(),
            incumbent,
            "{client:?} takeover refusal must preserve the incumbent lease"
        );
    }
}

#[test]
fn positive_r2_controls_issue_verified_grants_for_api_key_and_cookie_clients() {
    for client in ALL_CLIENTS {
        let h = Harness::for_client(client);

        let r2_only = h.post_plays(
            client,
            serde_json::json!({
                "track_id": R2_ONLY_TRACK,
                "session_id": "native-player-1",
            }),
        );
        assert_issued_play(
            client,
            &r2_only,
            R2_ONLY_TRACK,
            "native-player-1",
            h.store.lease.borrow().as_ref(),
        );
        assert!(
            h.store.stream_probes.borrow().is_empty(),
            "{client:?} R2-only track must not probe Stream"
        );

        let dual = h.post_plays(
            client,
            serde_json::json!({
                "track_id": DUAL_STORAGE_TRACK,
                "session_id": "native-player-1",
            }),
        );
        assert_issued_play(
            client,
            &dual,
            DUAL_STORAGE_TRACK,
            "native-player-1",
            h.store.lease.borrow().as_ref(),
        );
        assert_eq!(
            h.store.stream_probes.borrow().as_slice(),
            [DUAL_STORAGE_TRACK],
            "{client:?} S3+R2 track must probe Stream once and then issue a verified grant"
        );
    }
}

#[test]
fn source_lookup_and_stream_probe_failures_fail_closed_without_grant_or_lease() {
    for client in ALL_CLIENTS {
        let h = Harness::for_client(client);
        let seed_resp = h.post_plays(
            client,
            serde_json::json!({
                "track_id": R2_ONLY_TRACK,
                "session_id": "native-player-1",
            }),
        );
        assert_issued_play(
            client,
            &seed_resp,
            R2_ONLY_TRACK,
            "native-player-1",
            h.store.lease.borrow().as_ref(),
        );
        let incumbent = h.store.lease.borrow().clone();
        let acquires_before = h.store.acquire_calls.get();

        h.store.fail_private_source.set(true);
        let db_err = h.post_plays(
            client,
            serde_json::json!({
                "track_id": PRIVATE_ONLY_TRACK,
                "session_id": "native-player-2",
                "takeover": true,
            }),
        );
        assert_refused_without_grant_or_lease(client, &db_err, 500, None);
        assert!(
            h.store.stream_probes.borrow().is_empty(),
            "{client:?} failed private-source lookup must not probe Stream"
        );
        assert_eq!(h.store.acquire_calls.get(), acquires_before);
        assert_eq!(*h.store.lease.borrow(), incumbent);

        h.store.fail_private_source.set(false);
        h.store.fail_native_stream.set(true);
        let probe_err = h.post_plays(
            client,
            serde_json::json!({
                "track_id": DUAL_STORAGE_TRACK,
                "session_id": "native-player-2",
                "takeover": true,
            }),
        );
        assert_refused_without_grant_or_lease(
            client,
            &probe_err,
            503,
            Some(("service_unavailable", true)),
        );
        assert_eq!(
            h.store.stream_probes.borrow().as_slice(),
            [DUAL_STORAGE_TRACK]
        );
        assert_eq!(h.store.acquire_calls.get(), acquires_before);
        assert_eq!(*h.store.lease.borrow(), incumbent);
    }
}

#[test]
fn renewals_and_disabled_private_playback_do_not_probe_stream() {
    for client in ALL_CLIENTS {
        let h = Harness::for_client(client);

        let started = h.post_plays(
            client,
            serde_json::json!({
                "track_id": DUAL_STORAGE_TRACK,
                "session_id": "native-player-1",
            }),
        );
        let issued = assert_issued_play(
            client,
            &started,
            DUAL_STORAGE_TRACK,
            "native-player-1",
            h.store.lease.borrow().as_ref(),
        );
        let source_calls_before = h.store.private_source_calls.get();
        let probes_before = h.store.stream_probes.borrow().len();

        h.store.fail_private_source.set(true);
        h.store.fail_native_stream.set(true);
        let renewed = h.post_plays(
            client,
            serde_json::json!({
                "track_id": DUAL_STORAGE_TRACK,
                "session_id": "native-player-1",
                "play_id": issued["play_id"],
            }),
        );
        assert_issued_play(
            client,
            &renewed,
            DUAL_STORAGE_TRACK,
            "native-player-1",
            h.store.lease.borrow().as_ref(),
        );
        assert_eq!(
            h.store.private_source_calls.get(),
            source_calls_before,
            "{client:?} renewal must not query private sources"
        );
        assert_eq!(
            h.store.stream_probes.borrow().len(),
            probes_before,
            "{client:?} renewal must not probe Stream"
        );

        h.store.browser_playback_enabled.set(false);
        let disabled = h.post_plays(
            client,
            serde_json::json!({
                "track_id": PRIVATE_ONLY_TRACK,
                "session_id": "native-player-1",
            }),
        );
        assert_issued_play(
            client,
            &disabled,
            PRIVATE_ONLY_TRACK,
            "native-player-1",
            h.store.lease.borrow().as_ref(),
        );
        assert_eq!(h.store.private_source_calls.get(), source_calls_before);
        assert_eq!(h.store.stream_probes.borrow().len(), probes_before);
    }
}
