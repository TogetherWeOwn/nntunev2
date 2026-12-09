//! Worker runtime wiring: env config, Hyperdrive Postgres store,
//! DNS-over-HTTPS resolution, vetted-peer socket probing, and the
//! magic-link mailer webhook. Request security decisions live in
//! `handlers`; startup fail-closed gates (env config plus the Hyperdrive
//! caching-disabled attestation below) live here and refuse to serve
//! traffic when the operator has not attested a cache-disabled config.
//!
//! Failures are opaque by construction: driver/DB errors map to
//! [`handlers::StoreError`] without detail, and nothing in this module
//! logs hosts, emails, tokens, banners or provider material.

use std::collections::HashMap;
use std::future::Future;
use std::net::IpAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use tokio_postgres::types::Type;
use worker::{
    Delay, Env, Fetch, Headers, Method, Request, RequestInit, Response, ResponseBody,
    Result as WorkerResult,
};

use crate::admin_ingest::{
    self, AdminIngestAttempt, AdminIngestDeleteOutcome, AdminIngestUploadOutcome,
    StoredAdminIngestJob,
};
use crate::auth::{
    self, InviteRecord, MagicLinkRecord, PasskeyChallenge, PasskeyCredential, SingleUseClaim,
    SingleUseStore,
};
use crate::handlers::{
    self, AdminInviteIssueOutcome, AdminInviteRevokeOutcome, AdminWriteOutcome, AsyncDns,
    ChallengeRow, Config, Dialer, InviteWindow, InviteWindowOutcome, InviteWindowWrite, Mailer,
    MemberInviteIssueOutcome, NativeCredentialRow, PairAdmission, PlanRow, QaIssuedCode,
    RateLimitBudget, Store, StoreError, SubscriptionRow, UserRecord,
};
#[allow(dead_code)] // Prepared for the separately qualified owned billing transport.
#[path = "billing_budget.rs"]
pub(crate) mod billing_budget;
#[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
#[path = "billing_cancel_control.rs"]
mod billing_cancel_control;
#[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
#[path = "billing_deadline_test.rs"]
pub(crate) mod billing_deadline_test;
#[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
#[path = "billing_webhook_ack_test.rs"]
pub(crate) mod billing_webhook_ack_test;

use crate::native_rest::{playlist_route, PlaylistRoute};
use crate::postgres::{PgClient, PgConnect, PgQuery};
use crate::session::SessionRecord;
use crate::vault::{
    AuditEvent, ValidatedTarget, DIAL_TIMEOUT_MS, MAX_DIAL_ADDRESSES, TOTAL_TIMEOUT_MS,
};

/// Hyperdrive binding name; must match `wrangler.toml.example`.
const HYPERDRIVE_BINDING: &str = "HYPERDRIVE";
/// Mirror Hyperdrive binding name for the MusicBrainz mirror cluster
/// (ADR 0002 §1): the mirror lives on its own cluster, so catalogue reads
/// split the app-side page (above) from mirror enrichment (this binding).
/// Must match `wrangler.toml.example`; the shared `nntunev2-mb` config id
/// is inventoried in docs/ops.md like the mb worker's `MB_DB_BINDING`.
const MIRROR_HYPERDRIVE_BINDING: &str = "MB_DB";
/// Fixed public DNS-over-HTTPS endpoint (never user-controlled).
const DOH_ENDPOINT: &str = "https://cloudflare-dns.com/dns-query";
/// TWO Music abandons a live request after 15 s. The match is its slowest and most
/// variable step; the cutoffs in `live_requests_http` refuse to charge once too little
/// of that wait is left.
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
const LIVE_MATCH_TIMEOUT_MS: u64 = 10_000;

/// Workers Cache API for the shared part of `GET /v1/search/suggest`. The
/// cache is per colo and absent on `workers.dev`, where every call misses.
mod suggest_cache {
    pub(super) const BUDGET_MS: u64 = 2_000;
    /// The search views refresh daily, so an hour adds little staleness.
    pub(super) const TTL_SECONDS: u32 = 3_600;

    pub(super) fn key(q: &str) -> String {
        let q = url::form_urlencoded::byte_serialize(q.as_bytes()).collect::<String>();
        format!("https://suggest.cache.invalid/v1/search/suggest?q={q}")
    }
}

// --- Config ---------------------------------------------------------------------------

fn env_string(env: &Env, name: &str) -> Option<String> {
    env_string_raw(env, name).filter(|s| !s.is_empty())
}

/// Presence-preserving env lookup: `Some("")` for a present-but-empty
/// text binding, `None` when the binding is absent. Used for
/// provisioning decisions where a blanked var (what a
/// dashboard "clear this var" action leaves behind) must fail closed
/// rather than read as absent.
fn env_string_raw(env: &Env, name: &str) -> Option<String> {
    // workers-rs Secret and Var are aliases for the same StringBinding.
    // Read text directly and avoid constructing errors for unset options.
    let value =
        worker::js_sys::Reflect::get(env, &worker::wasm_bindgen::JsValue::from_str(name)).ok()?;
    if value.is_undefined() {
        return None;
    }
    value
        .as_string()
        .or_else(|| env.var(name).ok().map(|binding| binding.to_string()))
}

fn trial_database_armed(env: &Env) -> Option<bool> {
    let arm = env
        .var("PRIVATE_TRIAL_UPLOAD_ENABLED")
        .ok()
        .map(|v| v.to_string());
    match arm.as_deref() {
        None | Some("false") => Some(false),
        Some("true") => {
            let staging = env_string(env, "SUBSONIC_MEASUREMENT_STAGE").as_deref()
                == Some("staging")
                && env_string(env, "RP_ORIGIN").as_deref() == Some("https://staging.nntune.com");
            #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
            if !staging && crate::production_smoke::production_smoke_deadline(env).is_some() {
                return Some(true);
            }
            (staging
                && cfg!(all(
                    target_arch = "wasm32",
                    feature = "encrypted-upload-caller"
                )))
            .then_some(true)
        }
        _ => None,
    }
}

/// Half-width of the versioned-KEK discovery window around
/// `VAULT_KEK_CURRENT` (see [`kek_set_from_lookup`]). The Worker's `Env`
/// offers no key listing, so provisioned `VAULT_KEK_V<N>` secrets are
/// discovered by probing version names; the rotation ceremony's live set
/// (`{N-1, N}` steady state, `{N, N+1}` pre-staged — `kek-rotation.md`
/// §5) fits with wide margin, and anything outside the window simply
/// stays unprovisioned (reads for it fail closed per-row, like any
/// unknown version).
const KEK_VERSION_WINDOW: u32 = 8;

/// Parsed vault KEK set: the current write key plus the retained priors
/// for mixed-version reads. Built by [`kek_set_from_lookup`], consumed
/// once by `config_from_env`.
struct KekSet {
    kek: [u8; 32],
    version: u32,
    priors: Vec<(u32, [u8; 32])>,
}

/// Strict KEK decode: unpadded base64url (`crate::b64`, F-HARD-01)
/// plus the exact 32-byte length. One helper so legacy and versioned
/// paths cannot drift apart.
fn decode_kek(raw: &str) -> Option<[u8; 32]> {
    crate::b64::decode(raw).ok()?.try_into().ok()
}

/// Pure vault-KEK provisioning decision over the env lookup, so native
/// tests drive the exact function `config_from_env` calls. Two
/// exclusive modes (`docs/security/kek-rotation.md` §3):
///
/// - `VAULT_KEK_CURRENT` present and non-blank: versioned mode. The
///   current write key is `VAULT_KEK_V{current}` (required — missing,
///   blank or invalid fails startup, even when legacy vars are also
///   present, so a half-cutover never serves the wrong write
///   version), and every other present `VAULT_KEK_V<N>` inside
///   `current ± KEK_VERSION_WINDOW` becomes a retained prior
///   (present-but-blank or present-but-invalid fails startup; absent
///   is simply unprovisioned). Legacy `VAULT_KEK_BASE64`/
///   `VAULT_KEK_VERSION` are ignored: the cutover reuses the legacy
///   key as `VAULT_KEK_V<L>` + `VAULT_KEK_CURRENT=<L>`, where L is
///   live `VAULT_KEK_VERSION`; delete legacy only after V<L> reads green.
/// - `VAULT_KEK_CURRENT` absent: legacy single-key mode —
///   `VAULT_KEK_BASE64` + `VAULT_KEK_VERSION`, both required, no
///   priors. Per-version secrets are ignored here, so provisioning
///   `V<L>` ahead of the cutover deploy never changes serving behavior.
///
/// A present-but-blank (empty or whitespace-only) or
/// present-but-unparsable `VAULT_KEK_CURRENT` fails startup rather
/// than silently falling back to legacy: the operator asked for a
/// versioned cutover, and serving legacy writes would split-brain
/// the version the ceremony believes is current.
/// Callers must pass a presence-preserving lookup (`env_string_raw`,
/// not `env_string`): empty-filtering the lookup would erase the
/// absent/blank distinction this decision depends on.
fn kek_set_from_lookup(get: impl Fn(&str) -> Option<String>) -> Option<KekSet> {
    // Present-but-blank CURRENT (empty from a dashboard "clear this
    // var", or whitespace-only from a stray paste) fails closed: it
    // must never downgrade to legacy mode while retained
    // `VAULT_KEK_BASE64` is still set. The trim is load-bearing, not
    // cosmetic: without it a whitespace-only value would refuse only
    // incidentally via the u32 parse below, and a future trim of the
    // lookup could silently re-open the legacy downgrade.
    match get("VAULT_KEK_CURRENT") {
        None => {}
        Some(current_raw) => {
            if current_raw.trim().is_empty() {
                return None;
            }
            let current: u32 = current_raw.parse().ok()?;
            let kek = get(&format!("VAULT_KEK_V{current}"))
                .filter(|s| !s.is_empty())
                .and_then(|raw| decode_kek(&raw))?;
            let mut priors = Vec::new();
            let low = current.saturating_sub(KEK_VERSION_WINDOW);
            let high = current.saturating_add(KEK_VERSION_WINDOW);
            // Nested (not let-chained): this crate is edition 2021, where
            // `if a && let ...` does not compile.
            let mut version = low;
            loop {
                if version != current {
                    if let Some(raw) = get(&format!("VAULT_KEK_V{version}")) {
                        // A blanked prior is fail-closed, never silently
                        // treated as unprovisioned.
                        if raw.is_empty() {
                            return None;
                        }
                        priors.push((version, decode_kek(&raw)?));
                    }
                }
                if version == high {
                    break;
                }
                version = version.saturating_add(1);
            }
            return Some(KekSet {
                kek,
                version: current,
                priors,
            });
        }
    }
    let kek = get("VAULT_KEK_BASE64")
        .filter(|s| !s.is_empty())
        .and_then(|raw| decode_kek(&raw))?;
    let version: u32 = get("VAULT_KEK_VERSION")
        .filter(|s| !s.is_empty())?
        .parse()
        .ok()?;
    Some(KekSet {
        kek,
        version,
        priors: Vec::new(),
    })
}

pub(crate) fn config_from_env(env: &Env) -> Option<Config> {
    trial_database_armed(env)?;
    // Runtime fail-closed gate for the Hyperdrive caching finding: auth
    // reads are plain SELECTs through the HYPERDRIVE binding, so a
    // caching-enabled config would serve stale sessions/credentials for
    // up to ~75s. The Worker cannot inspect the Hyperdrive config at
    // runtime, so the operator attests `HYPERDRIVE_CACHING_DISABLED=1`
    // (set only after `check_hyperdrive_cache.sh` passes for that env).
    // Without the attestation the Worker answers the same generic 500 as
    // any other misconfiguration and serves no auth traffic.
    if !hyperdrive_caching_disabled_attested(env_string(env, "HYPERDRIVE_CACHING_DISABLED")) {
        return None;
    }
    let rp_id = env_string(env, "RP_ID")?;
    let origin = env_string(env, "RP_ORIGIN")?;
    // Strict unpadded base64url for both secrets (`crate::b64`, F-HARD-01):
    // padded std-base64 input is rejected, matching the template contract.
    let session_secret = crate::b64::decode(&env_string(env, "SESSION_SECRET_BASE64")?).ok()?;
    // Vault KEK set: legacy `VAULT_KEK_BASE64` + `VAULT_KEK_VERSION`
    // single-key mode, or the versioned `VAULT_KEK_V<N>` +
    // `VAULT_KEK_CURRENT` map — the pure `kek_set_from_lookup` decides,
    // and any half-provisioned versioned config refuses to start here.
    // The lookup is presence-preserving on purpose: a blanked var must
    // fail closed, not read as absent (see `env_string_raw`).
    let kek_set = kek_set_from_lookup(|name| env_string_raw(env, name))?;
    let session_ttl_secs: u64 = env_string(env, "SESSION_TTL_SECS")
        .and_then(|s| s.parse().ok())
        .unwrap_or(crate::session::MAX_SESSION_SECS);
    let truthy = |name: &str| {
        matches!(
            env_string(env, name).as_deref(),
            Some("1") | Some("true") | Some("TRUE")
        )
    };
    // Rotation window ("recorded" per the runbook): the previous secret is
    // honored only when the operator arms the rotation AND stages the
    // previous value. A staged previous without the flag (stray secret)
    // fails closed at startup; an armed flag with nothing staged is plain
    // single-secret steady state, so ending a rotation (delete the
    // previous, then clear the flag) never takes a deploy down. The matrix
    // lives in `staged_previous_secret`, natively unit-tested below.
    let rotation_armed = truthy("SESSION_SECRET_ROTATION");
    let previous_raw = env_string(env, "SESSION_SECRET_PREVIOUS_BASE64");
    let session_previous_secret = match staged_previous_secret(previous_raw, rotation_armed) {
        Ok(previous) => previous,
        Err(()) => return None,
    };
    let mut config = Config::new(
        &rp_id,
        &origin,
        session_secret,
        kek_set.kek,
        kek_set.version,
        session_ttl_secs,
        truthy("INVITES_REQUIRED"),
        truthy("ALLOW_LOOPBACK_DEV"),
        session_previous_secret,
    )
    .ok()?
    .with_prior_keks(kek_set.priors);
    config.owner_bootstrap_email = env
        .secret("OWNER_BOOTSTRAP_EMAIL")
        .ok()
        .and_then(|email| handlers::normalize_email(&email.to_string()));
    if let Some(raw) = env_string_raw(env, "PRIVATE_LISTENING_COHORT") {
        config.private_listening = Some(crate::private_listening::PrivateListening::parse(&raw)?);
    }
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    if let Some(deadline) = crate::production_smoke::production_smoke_deadline(env) {
        let cohort = config.private_listening.as_ref()?;
        if cohort.expires_at != deadline
            || cohort.library_scope.is_none()
            || cohort.invite_ids.is_empty()
            || !truthy("INVITES_REQUIRED")
        {
            return None;
        }
    }
    // Staging-only emailed-code retrieval seam (`POST /api/test-codes`):
    // armed ONLY by the explicit staging flag, and usable only with the
    // staged QA bearer. Both default off/absent, so production serves the
    // seam path as a plain 404. The token is read only when the flag is
    // armed — an unflagged env never holds it in config.
    if truthy("QA_CODE_SEAM") {
        config = config.with_qa_code_seam(true);
        if let Some(token) =
            env_string(env, "QA_AUTH_TOKEN").filter(|token| !token.trim().is_empty())
        {
            config = config.with_qa_auth_token(&token);
        }
    }
    // Turnstile: both keys or neither. Without them the two admin
    // switches stay inert and cannot be turned on.
    if let (Some(site_key), Some(secret)) = (
        env_string(env, "TURNSTILE_SITE_KEY"),
        env_string(env, "TURNSTILE_SECRET_KEY"),
    ) {
        config = config.with_turnstile(crate::turnstile::Turnstile {
            site_key,
            verifier: Box::new(SiteverifyTransport { secret }),
        });
    }
    // Headless playback (`docs/playback-leases.md`): off unless the
    // operator sets the var; off, the play routes behave as before.
    if truthy("HEADLESS_PLAYBACK") {
        config = config.with_headless_playback(true);
    }
    // Dedicated native-REST bearer keyring (ADR 0010, migration 0019):
    // both halves present and valid, or neither (endpoints fail closed
    // per-request). A half-configured keyring refuses to start, like the
    // stray session-secret previous.
    let config = match (
        env_string(env, "NATIVE_REST_PEPPER_BASE64"),
        env_string(env, "NATIVE_REST_PEPPER_VERSION"),
    ) {
        (None, None) => config,
        (Some(raw), Some(version)) => {
            let bytes = crate::b64::decode(&raw).ok()?;
            if bytes.len() < crate::session::MIN_SECRET_LEN {
                return None;
            }
            let version: u32 = version.parse().ok()?;
            config.with_native_rest_pepper(bytes, version)
        }
        (None, Some(_)) | (Some(_), None) => return None,
    };
    let mut config = config;
    // Dedicated Worker secret only: ordinary vars and the native pepper may
    // never supply compatibility key material. Missing/invalid stays disabled
    // per request, without taking unrelated native endpoints down.
    config.subsonic_index = env.secret("SUBSONIC_INDEX_PEPPER").ok().and_then(|raw| {
        let raw = zeroize::Zeroizing::new(raw.to_string());
        crate::subsonic_config::SubsonicIndexConfig::parse(&raw).ok()
    });
    // Stripe test-mode secrets (Checkout-shape slice): both optional at
    // startup — unprovisioned paths fail closed per-request (the webhook
    // 500s so Stripe retries it; purchases refuse without a Stripe call)
    // while every other route keeps serving. A staged bearer must be a
    // key for the expected mode (`sk_test_` unless `STRIPE_LIVEMODE=1`
    // selects `sk_live_`): the other prefix or any other shape refuses the
    // whole startup before any traffic is served. Blank reads as absent.
    let stripe_secret = env_string(env, "STRIPE_SECRET_KEY");
    let livemode = stripe_livemode(|name| env_string(env, name));
    if let Some(key) = stripe_secret.as_deref() {
        if !crate::stripe::valid_secret_key_for(key, livemode) {
            return None;
        }
    }
    let stripe_webhook = env_string(env, "STRIPE_WEBHOOK_SECRET");
    let config =
        apply_paid_billing_config(config.with_stripe(stripe_secret, stripe_webhook), |name| {
            env_string(env, name)
        });
    // Play-grant signing secret, shared with the stream Worker: raw
    // string bytes, never base64-decoded (see the helper). Absent (or
    // the minter's minimum length not met at issue time) fails the
    // play routes closed per-request; every other route keeps serving.
    // Public stream origin advertised in play responses; anything but a
    // reviewed NNTune stream host leaves `stream_url` null.
    let config = config.with_stream_public_origin(
        stream_origin_from_lookup(|name| env_string(env, name)).as_deref(),
    );
    let config = match play_grant_secret_from_lookup(|name| env_string(env, name)) {
        Some(secret) => config.with_play_grant_secret(secret),
        None => config,
    };
    // Meter-sink HMAC key, shared with the stream Worker the same
    // raw-bytes way (see the helper). Absent (or under the sink's
    // minimum length at verify time) fails the internal endpoint
    // closed per-request; the stream DO keeps windows pending and
    // retries on its alarm.
    let mut config = match meter_sink_secret_from_lookup(|name| env_string(env, name)) {
        Some(secret) => config.with_meter_sink_secret(secret),
        None => config,
    };
    let enabled = track_requests_enabled(|name| env_string(env, name));
    let owner = env
        .secret("REQUEST_FULFILMENT_OWNER_ID")
        .ok()
        .map(|value| value.to_string());
    config.track_requests_owner = track_requests_owner(enabled, owner);
    config.track_requests_seed_key = env
        .secret("REQUEST_SEED_KEY")
        .ok()
        .map(|value| value.to_string())
        .filter(|key| !key.is_empty());
    config.track_requests_paid = track_requests_paid(enabled, |name| env_string(env, name));
    config.track_requests = config.track_requests_owner.is_some() || config.track_requests_paid;
    config.service_account_requests = crate::track_requests::service_limit(
        env_string(env, "SERVICE_ACCOUNT_MONTHLY_REQUESTS").as_deref(),
    );
    Some(apply_rate_limit_overlay(config, |name| {
        env_string(env, name)
    }))
}

fn track_requests_owner(enabled: bool, owner: Option<String>) -> Option<String> {
    owner.filter(|id| enabled && !id.trim().is_empty())
}

fn track_requests_enabled(lookup: impl Fn(&str) -> Option<String>) -> bool {
    lookup("TRACK_REQUESTS_ENABLED").as_deref() == Some("1")
        || lookup(crate::music_source_runtime::FLAG_VAR).as_deref() == Some("1")
}

fn track_requests_paid(enabled: bool, lookup: impl Fn(&str) -> Option<String>) -> bool {
    enabled && lookup("REQUEST_FULFILMENT_PAID_MEMBERS").as_deref() == Some("1")
}

/// The Stripe mode this worker serves: live only on an exact
/// `STRIPE_LIVEMODE=1`; unset, blank or any other value stays test mode.
/// No workflow or deploy file sets it, and the bearer prefix is validated
/// against it at startup, so a misread value refuses the key rather than
/// widening admission.
fn stripe_livemode(lookup: impl Fn(&str) -> Option<String>) -> bool {
    lookup("STRIPE_LIVEMODE").as_deref() == Some("1")
}

fn apply_paid_billing_config(
    mut config: Config,
    lookup: impl Fn(&str) -> Option<String>,
) -> Config {
    config.paid_invite_billing = lookup("PAID_INVITE_BILLING").as_deref() == Some("1");
    config.stripe_livemode = stripe_livemode(&lookup);
    if config.paid_billing_enabled() {
        config.stripe_portal_configuration = lookup("STRIPE_PORTAL_CONFIGURATION").filter(|id| {
            id.strip_prefix("bpc_").is_some_and(|suffix| {
                !suffix.is_empty() && suffix.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
        });
    }
    config
}

/// The [vars] names `RateLimitConfig::from_vars` reads. One const
/// list so the overlay test can pin every name against its field.
const RATE_LIMIT_VAR_NAMES: [&str; 5] = [
    "AUTH_RATE_LIMIT_MAX",
    "AUTH_RATE_LIMIT_WINDOW_SECS",
    "VAULT_TEST_RATE_LIMIT_MAX",
    "VAULT_TEST_RATE_LIMIT_WINDOW_SECS",
    "VAULT_TEST_IP_RATE_LIMIT_MAX",
];

/// Play-grant secret overlay: the RAW STRING BYTES of the env value.
/// This is the one secret never base64-decoded here — the stream
/// Worker keys its HMAC with the raw bytes of the same string, so
/// decoding would silently desynchronize the two sides and refuse
/// every grant stream-side. Pure over a lookup so the no-decode rule
/// is unit-pinned below.
/// The raw `STREAM_PUBLIC_ORIGIN` var. `Config::with_stream_public_origin`
/// admits it only when paired with the Config's own API origin.
fn stream_origin_from_lookup(get: impl Fn(&str) -> Option<String>) -> Option<String> {
    get("STREAM_PUBLIC_ORIGIN")
}

fn play_grant_secret_from_lookup(get: impl Fn(&str) -> Option<String>) -> Option<Vec<u8>> {
    get(crate::play_grant::PLAY_GRANT_SECRET_VAR).map(String::into_bytes)
}

/// Meter-sink secret overlay: same raw-string-bytes rule as the
/// play-grant secret — the stream Worker's sink signer keys its HMAC
/// with the raw bytes of the same env string, so decoding here would
/// silently refuse every flush. Unit-pinned below alongside the
/// play-grant probe.
fn meter_sink_secret_from_lookup(get: impl Fn(&str) -> Option<String>) -> Option<Vec<u8>> {
    get(crate::meter_sink::METER_SINK_SECRET_VAR).map(String::into_bytes)
}

/// Pure [vars] overlay: collect whichever of [`RATE_LIMIT_VAR_NAMES`]
/// the lookup resolves and hand them to `from_vars`, which fails safe
/// to the documented defaults on anything missing or invalid, so a
/// typo'd override keeps limiting on (never unlimited, never
/// deny-all). Unit-tested below; the wasm wrapper only supplies the
/// `env_string` closure.
fn rate_limits_from_lookup(
    get: impl Fn(&str) -> Option<String>,
) -> crate::rate_limit::RateLimitConfig {
    let vars: HashMap<String, String> = RATE_LIMIT_VAR_NAMES
        .iter()
        .filter_map(|name| get(name).map(|v| ((*name).to_string(), v)))
        .collect();
    crate::rate_limit::RateLimitConfig::from_vars(&vars)
}

/// Apply the [vars] overlay to a built `Config`: the one place the
/// operator overrides replace the compiled rate-limit defaults.
/// Pure over the lookup closure so a native test drives the exact
/// function `config_from_env` calls with a real `Config` and asserts
/// the resulting field — dropping the `with_rate_limits` call (or
/// feeding it defaults) fails behaviorally, not just textually.
fn apply_rate_limit_overlay(config: Config, get: impl Fn(&str) -> Option<String>) -> Config {
    config.with_rate_limits(rate_limits_from_lookup(get))
}

/// Pure Hyperdrive caching attestation decision: `Some("1"/"true"/"TRUE")`
/// in `HYPERDRIVE_CACHING_DISABLED` means the operator verified that env's
/// Hyperdrive config has query caching disabled; anything else (missing,
/// empty, any other value) refuses to start. Unit-tested below; the same
/// truthy spelling as the other feature flags.
fn hyperdrive_caching_disabled_attested(raw: Option<String>) -> bool {
    matches!(raw.as_deref(), Some("1") | Some("true") | Some("TRUE"))
}

/// Pure rotation-matrix decision: the staged `SESSION_SECRET_PREVIOUS_BASE64`
/// value plus the `SESSION_SECRET_ROTATION` flag to the verify-only previous
/// secret (or the fail-closed refusal).
///
/// - `(None, _)` — nothing staged: single-secret steady state, flag or not.
///   Clearing the flag after deleting the previous is therefore safe in any
///   deploy order; it can never 500 the Worker.
/// - `(Some(_), false)` — previous staged outside a recorded rotation:
///   unexpected second secret, refuse to start (fail closed).
/// - `(Some(raw), true)` — recorded window: strict unpadded-base64url decode
///   plus the 32-byte minimum, else refuse to start (fail closed).
fn staged_previous_secret(
    previous_raw: Option<String>,
    rotation_armed: bool,
) -> Result<Option<Vec<u8>>, ()> {
    match (previous_raw, rotation_armed) {
        (None, _) => Ok(None),
        (Some(_), false) => Err(()),
        (Some(raw), true) => {
            let bytes = crate::b64::decode(&raw).map_err(|_| ())?;
            if bytes.len() < crate::session::MIN_SECRET_LEN {
                return Err(());
            }
            Ok(Some(bytes))
        }
    }
}

/// Exact-origin CORS allow-list: the request `Origin` is echoed if and only
/// if it equals the configured origin. Never a reflection, never `*` (the
/// API answers credentialed requests, so a wildcard would be both invalid
/// and unsafe). Mutations additionally require the same exact match inside
/// the handlers' CSRF pin.
fn allowed_cors_origin<'a>(req_origin: Option<&'a str>, cfg_origin: &str) -> Option<&'a str> {
    match req_origin {
        Some(origin) if origin == cfg_origin => Some(origin),
        _ => None,
    }
}

/// The full credentialed-CORS header set for one response, decided purely
/// from the request `Origin` and the configured origin: `render` appends
/// exactly this list, so the trust decision is unit-testable off-wasm.
/// No match (or no `Origin`) yields no headers at all — never a reflection,
/// never `*`. A 204 is always the known-path OPTIONS preflight, which
/// additionally needs the method/header grant.
pub(crate) fn cors_headers(
    status: u16,
    req_origin: Option<&str>,
    cfg_origin: &str,
) -> Vec<(&'static str, String)> {
    let Some(origin) = allowed_cors_origin(req_origin, cfg_origin) else {
        return Vec::new();
    };
    let mut headers = vec![
        ("access-control-allow-origin", origin.to_string()),
        ("vary", "origin".to_string()),
        ("access-control-allow-credentials", "true".to_string()),
    ];
    if status == 204 {
        // Exactly the methods the scope map serves, plus the OPTIONS
        // self-grant: omitting a served method (HEAD revalidation, PATCH
        // edits) would preflight-block lawful bearer calls, and naming an
        // unserved method would map fiction.
        headers.push((
            "access-control-allow-methods",
            "GET, HEAD, POST, PUT, PATCH, DELETE, OPTIONS".to_string(),
        ));
        headers.push((
            "access-control-allow-headers",
            format!(
                "content-type, authorization, if-none-match, {}",
                handlers::SESSION_BINDING_HEADER
            ),
        ));
        headers.push(("access-control-max-age", "86400".to_string()));
    }
    headers
}

/// Webhook payload for one magic-link email. The `magic_link` lands on the
/// web app's `/auth/magic` page (which redeems it via
/// `POST /v1/auth/magic/finish`); the raw `token` is included so the mail
/// template can also print it as the copy-paste code the passkey-signup
/// inbox-proof step asks for. Pure so the link shape is unit-testable.
fn magic_link_payload(origin: &str, email: &str, token: &str) -> serde_json::Value {
    serde_json::json!({
        "to": email,
        "magic_link": format!("{origin}/auth/magic?token={token}"),
        "token": token,
    })
}

// --- Postgres over Hyperdrive ------------------------------------------------------------

fn library_item(
    row: &tokio_postgres::Row,
) -> Result<crate::preference_rows::LibraryItem, StoreError> {
    let kind: String = row.try_get("kind").map_err(|_| StoreError)?;
    Ok(crate::preference_rows::LibraryItem {
        kind: crate::preference_rows::LibraryKind::parse(&kind).ok_or(StoreError)?,
        id: row.try_get("item_id").map_err(|_| StoreError)?,
        title: row.try_get("title").map_err(|_| StoreError)?,
        subtitle: row.try_get("subtitle").map_err(|_| StoreError)?,
        art_path: row.try_get("art_path").map_err(|_| StoreError)?,
        saved_at: row.try_get("saved_at").map_err(|_| StoreError)?,
        pinned_at: row.try_get("pinned_at").map_err(|_| StoreError)?,
        track_ids: row.try_get("track_ids").map_err(|_| StoreError)?,
    })
}

async fn library_items(
    db: &impl PgQuery,
    user_id: &str,
) -> Result<Vec<crate::preference_rows::LibraryItem>, StoreError> {
    db.query_typed(
        crate::preference_rows::library_list_statement(),
        &[(&user_id, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?
    .iter()
    .map(library_item)
    .collect()
}

/// A missing or deleting account refuses the write.
async fn library_fence(db: &impl PgQuery, user_id: &str) -> Result<(), StoreError> {
    db.query_typed_opt(
        crate::preference_rows::library_account_fence_statement(),
        &[(&user_id, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?
    .map(drop)
    .ok_or(StoreError)
}

fn i64_of(v: u64) -> Result<i64, StoreError> {
    i64::try_from(v).map_err(|_| StoreError)
}

fn u64_of(v: i64) -> Result<u64, StoreError> {
    u64::try_from(v).map_err(|_| StoreError)
}

fn u32_of(v: i64) -> Result<u32, StoreError> {
    u32::try_from(v).map_err(|_| StoreError)
}

/// The user's `playback_leases` row, if any: shared by the lease read
/// and the acquire-refusal path (which reads the surviving holder for
/// the 429's `Retry-After`). More than one row is impossible (user PK)
/// and errors rather than picking one.
pub(crate) async fn query_playback_lease_row(
    client: &impl PgQuery,
    user_id: &str,
) -> Result<Option<crate::playback::LeaseRow>, StoreError> {
    let rows = client
        .query_typed(
            crate::playback::playback_lease_select_statement(),
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if rows.len() > 1 {
        return Err(StoreError);
    }
    rows.first().map(playback_lease_from_row).transpose()
}

/// A lease row selected with `playback_lease_select_statement`'s columns.
pub(crate) fn playback_lease_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::playback::LeaseRow, StoreError> {
    Ok(crate::playback::LeaseRow {
        session_id: row.try_get("session_id").map_err(|_| StoreError)?,
        track_id: row.try_get("track_id").map_err(|_| StoreError)?,
        play_id: row.try_get("play_id").map_err(|_| StoreError)?,
        epoch: u64_of(row.try_get("epoch").map_err(|_| StoreError)?)?,
        expires_at: u64_of(row.try_get("expires_at").map_err(|_| StoreError)?)?,
        continuation_deadline: u64_of(
            row.try_get("continuation_deadline")
                .map_err(|_| StoreError)?,
        )?,
    })
}

/// Acquire on the caller's connection; refusal reads the incumbent on that same connection.
#[allow(clippy::too_many_arguments)]
pub async fn acquire_playback_lease_on(
    client: &impl PgQuery,
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    continuation_deadline: u64,
    takeover: bool,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    acquire_playback_lease_with_expiry(
        client,
        user_id,
        session_id,
        track_id,
        play_id,
        now,
        continuation_deadline,
        crate::playback::lease_expiry(now, continuation_deadline),
        takeover,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn acquire_playback_lease_with_expiry(
    client: &impl PgQuery,
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    continuation_deadline: u64,
    expires_at: u64,
    takeover: bool,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    let rows = client
        .query_typed(
            crate::playback::playback_lease_acquire_statement(),
            &[
                (&user_id, Type::TEXT),
                (&session_id, Type::TEXT),
                (&track_id, Type::TEXT),
                (&play_id, Type::TEXT),
                (&i64_of(expires_at)?, Type::INT8),
                (&i64_of(now)?, Type::INT8),
                (&takeover, Type::BOOL),
                (&i64_of(continuation_deadline)?, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    if rows.len() > 1 {
        return Err(StoreError);
    }
    match rows.first() {
        Some(row) => Ok(crate::playback::LeaseAcquire::Acquired {
            epoch: u64_of(row.try_get("epoch").map_err(|_| StoreError)?)?,
        }),
        // A vanished row (including a deletion-fence refusal) reads as retry-now.
        None => {
            let retry_after_secs = match query_playback_lease_row(client, user_id).await? {
                Some(row) => row.retry_after_secs(now),
                None => 0,
            };
            Ok(crate::playback::LeaseAcquire::Held { retry_after_secs })
        }
    }
}

/// Under the account lock, make every lapsed lease row terminal (expiry 0)
/// in both tables before admission counts leases, so a touch carrying an
/// earlier timestamp cannot revive one beside the lease admitted here.
/// Rolled back with the transaction when nothing is admitted.
pub(crate) async fn seal_lapsed_leases(
    client: &impl PgQuery,
    user_id: &str,
    now: u64,
) -> Result<(), StoreError> {
    let now = i64_of(now)?;
    let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] =
        [(&user_id, Type::TEXT), (&now, Type::INT8)];
    // Both tables in one flight, slot 0 first.
    let (zero, extra) = futures_util::future::join(
        client.execute_typed(crate::playback::playback_lease_seal_statement(), &params),
        client.execute_typed(
            crate::playback::playback_lease_slots_seal_statement(),
            &params,
        ),
    )
    .await;
    zero.map_err(|_| StoreError)?;
    extra.map_err(|_| StoreError)?;
    Ok(())
}

/// The account's concurrent-stream cap read inside the locked admission
/// transaction: the live subscription's effective plan, then its `plans`
/// row. A missing row or an unentitled account reads as the `free` caps.
async fn locked_concurrency_cap(
    client: &impl PgQuery,
    user_id: &str,
    now: u64,
) -> Result<u32, StoreError> {
    let rows = client
        .query_typed(
            crate::billing::subscription_live_select_statement(),
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if rows.len() > 1 {
        return Err(StoreError);
    }
    let subscription = rows
        .first()
        .map(|row| {
            Ok::<_, StoreError>(crate::playback::SubscriptionRow {
                plan_id: row.try_get("plan_id").map_err(|_| StoreError)?,
                status: row.try_get("status").map_err(|_| StoreError)?,
                cancel_at_period_end: row
                    .try_get("cancel_at_period_end")
                    .map_err(|_| StoreError)?,
                paid_through_at_unix: row
                    .try_get("paid_through_at_unix")
                    .map_err(|_| StoreError)?,
                grace_until_unix: row.try_get("grace_until_unix").map_err(|_| StoreError)?,
                current_period_end_unix: row
                    .try_get("current_period_end_unix")
                    .map_err(|_| StoreError)?,
            })
        })
        .transpose()?;
    let effective = crate::billing::resolve_effective_plan(
        subscription.as_ref().map(|row| row.as_view()),
        i64::try_from(now).unwrap_or(i64::MAX),
    );
    if !effective.entitled {
        return Ok(crate::plan_limits::PlanId::Free
            .caps()
            .max_concurrent_streams);
    }
    let rows = client
        .query_typed(
            crate::plan_limits::plan_caps_select_statement(),
            &[(&effective.plan.as_str(), Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    match rows.as_slice() {
        [] => Ok(crate::plan_limits::PlanId::Free
            .caps()
            .max_concurrent_streams),
        [row] => u32::try_from(
            row.try_get::<_, i32>("max_concurrent_streams")
                .map_err(|_| StoreError)?,
        )
        .map_err(|_| StoreError),
        _ => Err(StoreError),
    }
}

/// The earliest lapse among the user's live extra slots, if any is live.
pub(crate) async fn live_extra_slot_lapse(
    client: &impl PgQuery,
    user_id: &str,
    now: u64,
) -> Result<Option<u64>, StoreError> {
    let lapse: Option<i64> = client
        .query_typed_one(
            crate::playback::playback_lease_slots_live_statement(),
            &[(&user_id, Type::TEXT), (&i64_of(now)?, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?
        .try_get("lapse")
        .map_err(|_| StoreError)?;
    lapse.map(u64_of).transpose()
}

/// Slot-zero acquire that writes the browser receipt in the same statement.
/// `None` means another play holds the lease (without `takeover`) or the
/// deletion fence refused.
/// Call under the account lock, after the lapsed leases are sealed and the
/// extra slots are known to be free.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn acquire_browser_lease(
    client: &impl PgQuery,
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    expires_at: u64,
    takeover: bool,
    receipt: &str,
) -> Result<Option<u64>, StoreError> {
    let rows = client
        .query_typed(
            crate::playback::playback_lease_acquire_with_receipt_statement(),
            &[
                (&user_id, Type::TEXT),
                (&session_id, Type::TEXT),
                (&track_id, Type::TEXT),
                (&play_id, Type::TEXT),
                (&i64_of(expires_at)?, Type::INT8),
                (&i64_of(now)?, Type::INT8),
                (&takeover, Type::BOOL),
                (&i64_of(expires_at)?, Type::INT8),
                (&receipt, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    match rows.as_slice() {
        [] => Ok(None),
        [row] => Ok(Some(u64_of(row.try_get("epoch").map_err(|_| StoreError)?)?)),
        _ => Err(StoreError),
    }
}

/// One-lease acquisition (private listening, browser and Subsonic
/// playback) on slot 0. Call under the account lock: while any extra slot
/// is still live from an ordinary multi-stream plan, the account already
/// holds its one stream, so this reads as `Held` until that lease lapses.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn acquire_sole_playback_lease_with_expiry(
    client: &impl PgQuery,
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    continuation_deadline: u64,
    expires_at: u64,
    takeover: bool,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    seal_lapsed_leases(client, user_id, now).await?;
    if let Some(lapse) = live_extra_slot_lapse(client, user_id, now).await? {
        return Ok(crate::playback::LeaseAcquire::Held {
            retry_after_secs: lapse.saturating_sub(now),
        });
    }
    acquire_playback_lease_with_expiry(
        client,
        user_id,
        session_id,
        track_id,
        play_id,
        now,
        continuation_deadline,
        expires_at,
        takeover,
    )
    .await
}

/// [`acquire_sole_playback_lease_with_expiry`] with the ordinary idle expiry.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn acquire_sole_playback_lease_on(
    client: &impl PgQuery,
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    continuation_deadline: u64,
    takeover: bool,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    acquire_sole_playback_lease_with_expiry(
        client,
        user_id,
        session_id,
        track_id,
        play_id,
        now,
        continuation_deadline,
        crate::playback::lease_expiry(now, continuation_deadline),
        takeover,
    )
    .await
}

/// Every lease slot the user has, ordered by slot (slot 0 first).
pub(crate) async fn query_playback_lease_slots(
    client: &impl PgQuery,
    user_id: &str,
) -> Result<Vec<crate::playback::SlotRow>, StoreError> {
    let rows = client
        .query_typed(
            crate::playback::playback_lease_slots_select_statement(),
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            let slot: i32 = row.try_get("slot").map_err(|_| StoreError)?;
            Ok((
                u32::try_from(slot).map_err(|_| StoreError)?,
                playback_lease_from_row(row)?,
            ))
        })
        .collect()
}

/// The lease row holding `play_id`: slot 0 when it holds the play (one
/// query, as before), else the extra slot that does, else slot 0's row so
/// the caller's exact-holder check refuses as before.
pub(crate) async fn query_play_lease_row(
    client: &impl PgQuery,
    user_id: &str,
    play_id: &str,
) -> Result<Option<crate::playback::LeaseRow>, StoreError> {
    let zero = query_playback_lease_row(client, user_id).await?;
    if zero.as_ref().is_some_and(|row| row.play_id == play_id) {
        return Ok(zero);
    }
    let extra = query_playback_lease_slots(client, user_id)
        .await?
        .into_iter()
        .find(|(slot, row)| *slot > 0 && row.play_id == play_id);
    Ok(extra.map(|(_, row)| row).or(zero))
}

/// Acquire one extra slot (1..=63) on the caller's connection. The caller
/// chose the slot under the account lock, so zero rows (the deletion
/// fence) reads as retry-now.
#[allow(clippy::too_many_arguments)]
async fn acquire_playback_lease_slot_with_expiry(
    client: &impl PgQuery,
    user_id: &str,
    slot: u32,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    continuation_deadline: u64,
    expires_at: u64,
    takeover: bool,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    let slot = i32::try_from(slot).map_err(|_| StoreError)?;
    let rows = client
        .query_typed(
            crate::playback::playback_lease_slot_acquire_statement(),
            &[
                (&user_id, Type::TEXT),
                (&session_id, Type::TEXT),
                (&track_id, Type::TEXT),
                (&play_id, Type::TEXT),
                (&i64_of(expires_at)?, Type::INT8),
                (&i64_of(now)?, Type::INT8),
                (&takeover, Type::BOOL),
                (&i64_of(continuation_deadline)?, Type::INT8),
                (&slot, Type::INT4),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    match rows.as_slice() {
        [] => Ok(crate::playback::LeaseAcquire::Held {
            retry_after_secs: 0,
        }),
        [row] => Ok(crate::playback::LeaseAcquire::Acquired {
            epoch: u64_of(row.try_get("epoch").map_err(|_| StoreError)?)?,
        }),
        _ => Err(StoreError),
    }
}

/// Seal, pick a slot for `session_id` under `max_streams` and acquire it
/// with an explicit idle expiry. Call under the account lock, so two new
/// plays cannot pick the same free slot or exceed the cap. Returns the
/// outcome and the chosen slot.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn acquire_slotted_playback_lease_with_expiry(
    client: &impl PgQuery,
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    continuation_deadline: u64,
    expires_at: u64,
    max_streams: u32,
    takeover: bool,
) -> Result<(crate::playback::LeaseAcquire, u32), StoreError> {
    seal_lapsed_leases(client, user_id, now).await?;
    let slots = query_playback_lease_slots(client, user_id).await?;
    acquire_chosen_lease_slot(
        client,
        &slots,
        user_id,
        session_id,
        track_id,
        play_id,
        now,
        continuation_deadline,
        expires_at,
        max_streams,
        takeover,
    )
    .await
}

/// The second half of [`acquire_slotted_playback_lease_with_expiry`]: pick
/// a slot from `slots`, read after the seal under the account lock, and
/// acquire it. Callers that pipeline the seal and slot read use this.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn acquire_chosen_lease_slot(
    client: &impl PgQuery,
    slots: &[crate::playback::SlotRow],
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    continuation_deadline: u64,
    expires_at: u64,
    max_streams: u32,
    takeover: bool,
) -> Result<(crate::playback::LeaseAcquire, u32), StoreError> {
    use crate::playback::{choose_lease_slot, LeaseAcquire, SlotChoice};
    let slot = match choose_lease_slot(slots, session_id, max_streams, takeover, now) {
        SlotChoice::Held { retry_after_secs } => {
            return Ok((LeaseAcquire::Held { retry_after_secs }, 0))
        }
        SlotChoice::Use(slot) => slot,
    };
    let result = if slot == 0 {
        acquire_playback_lease_with_expiry(
            client,
            user_id,
            session_id,
            track_id,
            play_id,
            now,
            continuation_deadline,
            expires_at,
            takeover,
        )
        .await?
    } else {
        acquire_playback_lease_slot_with_expiry(
            client,
            user_id,
            slot,
            session_id,
            track_id,
            play_id,
            now,
            continuation_deadline,
            expires_at,
            takeover,
        )
        .await?
    };
    Ok((result, slot))
}

/// Commit an admitted lease; roll back everything else (sealing included).
async fn finish_lease_acquisition(
    tx: crate::postgres::PgTransaction<'_>,
    result: crate::playback::LeaseAcquire,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    if matches!(result, crate::playback::LeaseAcquire::Acquired { .. }) {
        tx.commit().await.map_err(|_| StoreError)?;
    } else {
        tx.rollback().await.map_err(|_| StoreError)?;
    }
    Ok(result)
}

/// Run a holder-exact lease UPDATE on slot 0, then on the extra slots.
/// Play ids are unique per account, so at most one row can match.
async fn holder_lease_update(
    client: &impl PgQuery,
    statements: [&str; 2],
    params: &[(&(dyn tokio_postgres::types::ToSql + Sync), Type)],
) -> Result<bool, StoreError> {
    for statement in statements {
        let rows = client
            .query_typed(statement, params)
            .await
            .map_err(|_| StoreError)?;
        match rows.len() {
            0 => continue,
            1 => return Ok(true),
            _ => return Err(StoreError),
        }
    }
    Ok(false)
}

/// Share the same exclusive account fence with privacy toggles and deletion.
pub(crate) async fn lock_playback_account(
    db: &impl PgQuery,
    user: &str,
) -> Result<bool, StoreError> {
    db.query_typed_opt(
        crate::account_deletion::PRIVATE_SESSION_ACCOUNT_FENCE_SQL,
        &[(&user, Type::TEXT)],
    )
    .await
    .map(|row| row.is_some())
    .map_err(|_| StoreError)
}

pub(crate) async fn playback_privacy_mark(
    db: &impl PgQuery,
    user: &str,
    key: &str,
) -> Result<bool, StoreError> {
    db.query_typed_one(
        crate::preference_rows::private_play_probe_statement(),
        &[(&user, Type::TEXT), (&key, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?
    .try_get(0)
    .map_err(|_| StoreError)
}

/// Whether `tab` is a private session now. A read only: pair it with
/// [`mark_private_play`] under the account lock.
pub(crate) async fn private_session_active(
    db: &impl PgQuery,
    user: &str,
    tab: &str,
) -> Result<bool, StoreError> {
    db.query_typed_one(
        crate::preference_rows::private_session_active_statement(),
        &[(&user, Type::TEXT), (&tab, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?
    .try_get(0)
    .map_err(|_| StoreError)
}

/// Call under the account lock and commit only together with the new lease.
pub(crate) async fn classify_play_privacy(
    db: &impl PgQuery,
    user: &str,
    tab: &str,
    key: &str,
    now: u64,
) -> Result<bool, StoreError> {
    let private = private_session_active(db, user, tab).await?;
    if private {
        mark_private_play(db, user, key, now).await?;
    }
    Ok(private)
}

/// Write the private-play mark and read it back in one flight. Call under
/// the account lock, inside the lease's transaction.
pub(crate) async fn mark_private_play(
    db: &impl PgQuery,
    user: &str,
    key: &str,
    now: u64,
) -> Result<(), StoreError> {
    let now = i64_of(now)?;
    let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 3] =
        [(&user, Type::TEXT), (&key, Type::TEXT), (&now, Type::INT8)];
    let (marked, probed) = futures_util::future::join(
        db.query_typed_one(
            crate::preference_rows::private_play_mark_statement(),
            &params,
        ),
        playback_privacy_mark(db, user, key),
    )
    .await;
    marked.map_err(|_| StoreError)?;
    if probed? {
        Ok(())
    } else {
        Err(StoreError)
    }
}

/// Durable-slot budgets are bounded: a zero limit/window admits
/// nothing, and the slot scan is capped at
/// [`crate::rate_limit::MAX_BUDGET_SLOTS`] (the largest in-tree
/// budget). Configured maxima clamp to that cap in `from_vars`, so
/// this gate only refuses hand-built budgets, never operator config.
fn rate_limit_budget_admissible(budget: &RateLimitBudget<'_>) -> bool {
    budget.limit != 0
        && budget.window_secs != 0
        && budget.limit <= u64::from(crate::rate_limit::MAX_BUDGET_SLOTS)
}

async fn delete_expired_rate_limit_slots(
    client: &impl PgQuery,
    now: i64,
) -> Result<(), StoreError> {
    client
        .query_typed(
            "DELETE FROM auth_rate_limit_slots WHERE expires_at <= $1",
            &[(&now, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?;
    Ok(())
}

/// Claimed-slot attempts per [`claim_rate_limit_slot`] call. Each attempt
/// is one statement; a retry only happens when a concurrent claim stole
/// the selected slot between our snapshot and the insert (the conflict
/// clause then matches nothing). Past this bound the caller fails closed
/// as exhausted, so a contended pool degrades to denials, never to a
/// hung gate: every attempt shares the caller's `TOTAL_TIMEOUT_MS`
/// deadline via `Self::bounded`.
const RATE_LIMIT_CLAIM_ATTEMPTS: u32 = 4;

/// Per-attempt dispersal for [`claim_rate_limit_slot`]: successive attempts
/// start their free-slot search at successive offsets, so K overlapping
/// claims on one scope (parallel page loads sharing an IP budget on a
/// fresh hourly pool) aim at K distinct slots instead of all colliding on
/// slot 0 and spending the [`RATE_LIMIT_CLAIM_ATTEMPTS`] budget on each
/// other. Monotonic, not random: decorrelation is all the anti-join
/// needs, and a 32-bit counter keeps wasm32 (no OS RNG at this layer)
/// and unit fakes deterministic.
static CLAIM_DISPERSAL: AtomicU32 = AtomicU32::new(0);

/// Claim one slot of `budget` on `client`; `Ok(Some(slot))` is the
/// claimed slot index (the pair path needs it for its compensating
/// release), `Ok(None)` is an exhausted budget. Caller has already
/// deleted expired rows for `now_i`.
async fn claim_rate_limit_slot(
    client: &impl PgQuery,
    budget: &RateLimitBudget<'_>,
    now: u64,
    now_i: i64,
) -> Result<Option<i32>, StoreError> {
    if rate_limit_exhausted(client, budget, now_i).await? {
        return Ok(None);
    }
    claim_open_rate_limit_slot(client, budget, now, now_i).await
}

/// Whether `budget` has no free slot left at `now_i`.
async fn rate_limit_exhausted(
    client: &impl PgQuery,
    budget: &RateLimitBudget<'_>,
    now_i: i64,
) -> Result<bool, StoreError> {
    // O(1) fast-fail on the exhausted path (single source of truth:
    // `handlers::RATE_LIMIT_EXHAUSTED_SQL`, pinned by statement-shape
    // test): without this guard every denied request pays one DELETE
    // plus a full-pool anti-join claim that finds nothing. A concurrent
    // race that passes this snapshot simply fails closed below.
    let exhausted = client
        .query_typed(
            handlers::RATE_LIMIT_EXHAUSTED_SQL,
            &[
                (&budget.scope_key, Type::TEXT),
                (&budget.action, Type::TEXT),
                (&now_i, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?
        .first()
        .ok_or(StoreError)?
        .try_get::<_, i64>(0)
        .map_err(|_| StoreError)?;
    Ok(exhausted >= i64::try_from(budget.limit).map_err(|_| StoreError)?)
}

/// Claim a free-or-expired slot after [`rate_limit_exhausted`] reported room.
async fn claim_open_rate_limit_slot(
    client: &impl PgQuery,
    budget: &RateLimitBudget<'_>,
    now: u64,
    now_i: i64,
) -> Result<Option<i32>, StoreError> {
    let expires_at = i64_of(now.saturating_add(budget.window_secs))?;
    // One statement per attempt, never one per occupied slot: the
    // `generate_series` anti-join selects a free-or-expired slot pool-wide
    // from a per-attempt rotated start, so an admitted request costs O(1)
    // round trips no matter how full the pool is. A sequential per-slot
    // loop would make the Nth admitted request pay N conflicting upserts
    // inside one transaction (up to ~3300 for the bearer pair near the
    // hourly cap), hitting the store deadline as a 404 before the budget
    // is used up.
    let limit_hi = i32::try_from(budget.limit.saturating_sub(1)).map_err(|_| StoreError)?;
    for _ in 0..RATE_LIMIT_CLAIM_ATTEMPTS {
        // Fresh offset per attempt, not per call: a loser re-enters at a
        // different start instead of queueing behind the winner's slot.
        // Masked to the budget so the modulo below always lands in range
        // (the exhausted fast-fail above already returned for limit 0).
        let start =
            u64::from(CLAIM_DISPERSAL.fetch_add(1, Ordering::Relaxed)) % budget.limit.max(1);
        let start_i = i64_of(start)?;
        let rows = client
            .query_typed(
                "INSERT INTO auth_rate_limit_slots (scope_key, action, slot, expires_at) \
                 SELECT $1, $2, s, $3 FROM generate_series(0, $4) AS s \
                 LEFT JOIN auth_rate_limit_slots AS t \
                 ON t.scope_key = $1 AND t.action = $2 AND t.slot = s AND t.expires_at > $5 \
                 WHERE t.slot IS NULL ORDER BY ((s::BIGINT + $6) % ($4::BIGINT + 1)) LIMIT 1 \
                 ON CONFLICT (scope_key, action, slot) DO UPDATE \
                 SET expires_at = EXCLUDED.expires_at \
                 WHERE auth_rate_limit_slots.expires_at <= $5 \
                 RETURNING slot",
                &[
                    (&budget.scope_key, Type::TEXT),
                    (&budget.action, Type::TEXT),
                    (&expires_at, Type::INT8),
                    (&limit_hi, Type::INT4),
                    (&now_i, Type::INT8),
                    (&start_i, Type::INT8),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        if let Some(row) = rows.first() {
            return Ok(Some(row.try_get::<_, i32>(0).map_err(|_| StoreError)?));
        }
    }
    Ok(None)
}
/// Claim a member rate slot (`budget.scope_key` is the user id) in one
/// transaction. ADR 0002 rule 3: the share lock holds off a deletion marker
/// until the slot commits; a missing or fenced account claims none (`None`).
pub(crate) async fn reserve_member_rate_limit_on(
    client: &mut impl PgConnect,
    budget: &RateLimitBudget<'_>,
    now: u64,
) -> Result<Option<bool>, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    let live = tx
        .query_typed_opt(
            "SELECT 1 FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE",
            &[(&budget.scope_key, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if live.is_none() || !rate_limit_budget_admissible(budget) {
        return Ok(live.map(|_| false));
    }
    let now_i = i64_of(now)?;
    delete_expired_rate_limit_slots(&tx, now_i).await?;
    let claimed = claim_rate_limit_slot(&tx, budget, now, now_i).await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(Some(claimed.is_some()))
}

/// Race `future` against a `timeout_ms` budget, returning the caller's
/// opaque `error` on expiry. [`PgStore::connect`] uses this with the vault
/// dial/total budgets; the timer is platform-appropriate (Worker `Delay`
/// on wasm32, `futures-timer` natively). Expiry wins ties; both futures
/// drop before the caller observes the result.
pub async fn with_deadline<T, E>(
    future: impl Future<Output = Result<T, E>>,
    timeout_ms: u64,
    error: E,
) -> Result<T, E> {
    let duration = Duration::from_millis(timeout_ms);
    #[cfg(target_arch = "wasm32")]
    let deadline = Delay::from(duration);
    #[cfg(not(target_arch = "wasm32"))]
    let deadline = futures_timer::Delay::new(duration);
    let mut deadline = std::pin::pin!(deadline);
    let mut future = std::pin::pin!(future);
    let mut error = Some(error);
    std::future::poll_fn(|cx| {
        // Worker Delay arms on first poll, so poll it before starting I/O.
        // Expiry wins if both become ready together; there is no late retry.
        if deadline.as_mut().poll(cx).is_ready() {
            crate::postgres::note_expiry();
            let error = error.take().expect("deadline fires once");
            return std::task::Poll::Ready(Err(error));
        }
        future.as_mut().poll(cx)
    })
    .await
    // Both futures are dropped here, before the caller observes the result.
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MirrorBinding {
    Unconfigured,
    Configured,
}

impl MirrorBinding {
    fn from_env(env: &Env) -> Self {
        // Only a genuinely absent binding enables no-enrichment mode. A
        // present invalid binding (or a lookup exception) still fails through
        // connect_mirror's opaque mirror_binding diagnostic, never degrades.
        match worker::js_sys::Reflect::get(
            env,
            &worker::wasm_bindgen::JsValue::from_str(MIRROR_HYPERDRIVE_BINDING),
        ) {
            Ok(value) if value.is_undefined() => Self::Unconfigured,
            _ => Self::Configured,
        }
    }
}

#[allow(dead_code)] // Unmounted; the bounded mirror consumer follows separately.
#[path = "subsonic_membership.rs"]
pub(crate) mod subsonic_membership;
#[allow(dead_code)] // Unmounted until the bounded adapter is wired.
#[path = "subsonic_mirror.rs"]
pub(crate) mod subsonic_mirror;
#[path = "subsonic_pg.rs"]
mod subsonic_pg;
pub use subsonic_pg::{load_staging_credential, mutate_staging_credential};
// Unmounted until the staging membership and mirror readers adopt it.
#[allow(dead_code)]
#[path = "subsonic_pg_page.rs"]
pub(crate) mod subsonic_pg_page;

#[cfg(all(target_arch = "wasm32", feature = "ledger-wasm-test"))]
pub(crate) use subsonic_pg::account_fields_use_the_carried_charge;
pub use subsonic_pg::load_staging_account;

#[path = "private_browser_custody.rs"]
pub(crate) mod private_browser_custody;
#[path = "private_browser_worker.rs"]
pub(crate) mod private_browser_worker;

/// Only ordinary app connections (gate `Some(false)`) and Env-less test stores pool.
fn reuses_app_connection(gate: Option<Option<bool>>) -> bool {
    matches!(gate, None | Some(Some(false)))
}

#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
thread_local! {
    static TEST_GATE: std::cell::Cell<Option<Option<bool>>> = const { std::cell::Cell::new(None) };
}

struct PgStore {
    env: Option<Env>,
    trace_id: String,
    mirror_binding: MirrorBinding,
    /// This request's idle app connection, reused by the next Store call.
    app_client: crate::postgres::AppClientSlot,
    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    work_deadline_observer: Option<std::rc::Rc<std::cell::Cell<bool>>>,
    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    cancel_token_observer:
        Option<std::rc::Rc<std::cell::RefCell<Option<tokio_postgres::CancelToken>>>>,
    #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
    test_client: std::cell::RefCell<Option<tokio_postgres::Client>>,
    #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
    test_connect: Option<Box<dyn Fn() -> TestConnectFuture>>,
    #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
    test_mirror: Option<CatalogueTestMirror>,
}

#[cfg(all(
    target_arch = "wasm32",
    feature = "staging-body-wasm-test",
    feature = "encrypted-upload-caller"
))]
pub(crate) async fn private_trial_store_connected(env: Env, owned_billing: bool) -> bool {
    let store = PgStore {
        app_client: Default::default(),
        env: Some(env),
        trace_id: crate::logging::resolve_trace_id(None),
        mirror_binding: MirrorBinding::Unconfigured,
        #[cfg(feature = "billing-owned-wasm-test")]
        work_deadline_observer: None,
        #[cfg(feature = "billing-owned-wasm-test")]
        cancel_token_observer: None,
    };
    if owned_billing {
        return store.run_owned_billing(async |_| Ok(())).await.is_ok();
    }
    // Drop the pooled loan before `store`, which it borrows.
    let connected = store.connect().await.is_ok();
    connected
}

#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
type TestConnectFuture =
    std::pin::Pin<Box<dyn Future<Output = Result<tokio_postgres::Client, StoreError>>>>;

#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
struct CatalogueTestMirror {
    client: std::cell::RefCell<Option<Result<PgClient, StoreError>>>,
    attempts: std::rc::Rc<std::cell::Cell<usize>>,
    membership_hook: std::cell::RefCell<Option<MembershipTestHook>>,
    mirror_hook: std::cell::RefCell<Option<MembershipTestHook>>,
    preflight_hook: std::cell::RefCell<Option<(&'static str, MembershipTestHook)>>,
}

#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
pub type MembershipTestHook =
    Box<dyn FnOnce() -> std::pin::Pin<Box<dyn Future<Output = Result<(), StoreError>>>>>;

/// Test-only seam for the Subsonic mount's snapshot read: the postgres
/// harness drives the production `PgStore::subsonic_member_catalogue`
/// through the injected connections (see
/// `catalogue_store_for_postgres_test`).
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
pub trait SubsonicSnapshotCatalogueStore {
    fn set_membership_hook(&self, hook: MembershipTestHook);
    fn set_mirror_hook(&self, hook: MembershipTestHook);
    fn set_preflight_hook(&self, phase: &'static str, hook: MembershipTestHook);

    async fn subsonic_snapshot_catalogue_with_cap(
        &self,
        user_id: &str,
        cap: i64,
    ) -> Result<
        (
            Vec<crate::catalogue::ArtistDbRow>,
            Vec<crate::catalogue::ReleaseDbRow>,
            Vec<crate::catalogue::TrackDbRow>,
        ),
        StoreError,
    >;

    async fn subsonic_snapshot_catalogue(
        &self,
        user_id: &str,
    ) -> Result<
        (
            Vec<crate::catalogue::ArtistDbRow>,
            Vec<crate::catalogue::ReleaseDbRow>,
            Vec<crate::catalogue::TrackDbRow>,
        ),
        StoreError,
    > {
        self.subsonic_snapshot_catalogue_with_cap(user_id, SUBSONIC_SNAPSHOT_CAP)
            .await
    }
}

#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
impl SubsonicSnapshotCatalogueStore for PgStore {
    fn set_preflight_hook(&self, phase: &'static str, hook: MembershipTestHook) {
        *self
            .test_mirror
            .as_ref()
            .expect("test mirror")
            .preflight_hook
            .borrow_mut() = Some((phase, hook));
    }

    fn set_mirror_hook(&self, hook: MembershipTestHook) {
        *self
            .test_mirror
            .as_ref()
            .expect("test mirror")
            .mirror_hook
            .borrow_mut() = Some(hook);
    }

    fn set_membership_hook(&self, hook: MembershipTestHook) {
        *self
            .test_mirror
            .as_ref()
            .expect("test mirror")
            .membership_hook
            .borrow_mut() = Some(hook);
    }

    async fn subsonic_snapshot_catalogue_with_cap(
        &self,
        user_id: &str,
        cap: i64,
    ) -> Result<
        (
            Vec<crate::catalogue::ArtistDbRow>,
            Vec<crate::catalogue::ReleaseDbRow>,
            Vec<crate::catalogue::TrackDbRow>,
        ),
        StoreError,
    > {
        self.subsonic_member_catalogue_with_cap(user_id, cap).await
    }
}

/// Inject connection acquisition only; execute the production catalogue SQL,
/// decoders, early returns and error propagation against disposable PostgreSQL.
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
pub fn catalogue_store_for_postgres_test(
    app: tokio_postgres::Client,
    mirror_configured: bool,
    mirror: Result<tokio_postgres::Client, StoreError>,
    attempts: std::rc::Rc<std::cell::Cell<usize>>,
) -> impl Store + SubsonicSnapshotCatalogueStore {
    PgStore {
        // One injected client, then none: these fixtures never pool.
        app_client: crate::postgres::AppClientSlot::unpooled(),
        env: None,
        trace_id: "postgres-catalogue-test".into(),
        mirror_binding: if mirror_configured {
            MirrorBinding::Configured
        } else {
            MirrorBinding::Unconfigured
        },
        test_client: std::cell::RefCell::new(Some(app)),
        test_connect: None,
        test_mirror: Some(CatalogueTestMirror {
            client: std::cell::RefCell::new(Some(mirror.map(PgClient::new))),
            attempts,
            membership_hook: std::cell::RefCell::new(None),
            mirror_hook: std::cell::RefCell::new(None),
            preflight_hook: std::cell::RefCell::new(None),
        }),
    }
}

/// Inject only connection acquisition; the handler still executes the real
/// PgStore method, deadline, digest forwarding, transaction and decoder.
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
pub fn session_retry_store_for_postgres_test(
    client: tokio_postgres::Client,
) -> impl Store + SingleUseStore {
    PgStore {
        // One injected client, then none: these fixtures never pool.
        app_client: crate::postgres::AppClientSlot::unpooled(),
        env: None,
        trace_id: "postgres-refresh-test".into(),
        mirror_binding: MirrorBinding::Configured,
        test_client: std::cell::RefCell::new(Some(client)),
        test_connect: None,
        test_mirror: None,
    }
}

/// Test-only connection acquisition for dispatch paths that call several
/// production Store methods. Each checkout must be from the disposable DB.
/// Like production, later Store calls reuse the idle connection.
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
pub fn playback_store_for_postgres_test<F, Fut>(connect: F) -> impl Store + SingleUseStore
where
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = Result<tokio_postgres::Client, StoreError>> + 'static,
{
    test_connect_store(connect, Default::default())
}

/// [`playback_store_for_postgres_test`] with one checkout per Store call.
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
pub fn unpooled_playback_store_for_postgres_test<F, Fut>(connect: F) -> impl Store + SingleUseStore
where
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = Result<tokio_postgres::Client, StoreError>> + 'static,
{
    test_connect_store(connect, crate::postgres::AppClientSlot::unpooled())
}

/// Test-only: PIDs of a finished loan, the next call and the call after a
/// cut-off loan; whether the cut-off and a closed-gate checkout failed.
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
pub async fn pooled_loan_expiry_for_postgres_test<F, Fut>(connect: F) -> (i32, i32, i32, bool, bool)
where
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = Result<tokio_postgres::Client, StoreError>> + 'static,
{
    let store = test_connect_store(connect, Default::default());
    let pid = async || {
        PgStore::bounded(
            async {
                let row = store
                    .connect()
                    .await?
                    .query_typed_one("SELECT pg_backend_pid()", &[])
                    .await
                    .map_err(|_| StoreError)?;
                Ok(row.get::<_, i32>(0))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
        .expect("backend pid")
    };
    let first = pid().await;
    let reused = pid().await;
    let expired = PgStore::bounded(
        async {
            let client = store.connect().await?;
            client
                .query_typed("SELECT pg_sleep(5)", &[])
                .await
                .map_err(|_| StoreError)?;
            Ok(())
        },
        100,
    )
    .await;
    let after = pid().await;
    TEST_GATE.set(Some(None));
    let closed = store.connect().await.is_err();
    TEST_GATE.set(None);
    (first, reused, after, expired.is_err(), closed)
}

#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
fn test_connect_store<F, Fut>(connect: F, app_client: crate::postgres::AppClientSlot) -> PgStore
where
    F: Fn() -> Fut + 'static,
    Fut: Future<Output = Result<tokio_postgres::Client, StoreError>> + 'static,
{
    PgStore {
        app_client,
        env: None,
        trace_id: "postgres-playback-test".into(),
        mirror_binding: MirrorBinding::Unconfigured,
        test_client: std::cell::RefCell::new(None),
        test_connect: Some(Box::new(move || Box::pin(connect()))),
        test_mirror: None,
    }
}

/// Exercise the production Store acquisition with a disposable connection.
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
#[allow(clippy::too_many_arguments)]
pub async fn private_aware_lease_for_postgres_test(
    client: tokio_postgres::Client,
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    continuation_deadline: u64,
    takeover: bool,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    PgStore {
        app_client: Default::default(),
        env: None,
        trace_id: "postgres-private-lease-test".into(),
        mirror_binding: MirrorBinding::Configured,
        test_client: std::cell::RefCell::new(Some(client)),
        test_connect: None,
        test_mirror: None,
    }
    .acquire_playback_lease(
        user_id,
        session_id,
        track_id,
        play_id,
        now,
        continuation_deadline,
        takeover,
        1,
    )
    .await
}

/// The one-lease private acquisition on a disposable connection.
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
pub async fn sole_lease_for_postgres_test(
    client: &tokio_postgres::Client,
    user_id: &str,
    session_id: &str,
    play_id: &str,
    now: u64,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    acquire_sole_playback_lease_on(
        client,
        user_id,
        session_id,
        "track",
        play_id,
        now,
        now + 900,
        false,
    )
    .await
}

/// [`private_aware_lease_for_postgres_test`] for a plan allowing
/// `max_streams` concurrent leases.
#[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
#[allow(clippy::too_many_arguments)]
pub async fn lease_slots_for_postgres_test(
    client: tokio_postgres::Client,
    user_id: &str,
    session_id: &str,
    track_id: &str,
    play_id: &str,
    now: u64,
    takeover: bool,
    max_streams: u32,
) -> Result<crate::playback::LeaseAcquire, StoreError> {
    PgStore {
        env: None,
        trace_id: "postgres-lease-slots-test".into(),
        mirror_binding: MirrorBinding::Configured,
        test_client: std::cell::RefCell::new(Some(client)),
        test_connect: None,
        test_mirror: None,
        app_client: Default::default(),
    }
    .acquire_playback_lease(
        user_id,
        session_id,
        track_id,
        play_id,
        now,
        now + 900,
        takeover,
        max_streams,
    )
    .await
}

/// The log-safe shape of a dead driver task: the 5-char Postgres `SqlState`
/// code only, never the message/detail (which can carry host/role strings).
/// `tokio_postgres::Error` extracts the real code; test stubs return fixed
/// shapes so the leak-proof test can feed hostile strings through the same
/// path production uses.
trait DriverErrorCode {
    fn sqlstate(&self) -> Option<String>;
}

impl DriverErrorCode for tokio_postgres::Error {
    fn sqlstate(&self) -> Option<String> {
        PgStore::sqlstate_of(self.code())
    }
}

/// The cache key of one artist or album read; the id is lowercase, as the
/// mirror compares it.
fn mirror_page_key(env: Option<&Env>, slug: &str, mbid: &str) -> Option<String> {
    catalogue_cache::key(
        env,
        &format!(
            "{slug}/{}",
            catalogue_cache::segment(&mbid.to_ascii_lowercase())
        ),
    )
}

impl PgStore {
    fn art_origin(&self) -> Option<String> {
        catalogue_art::origin(self.env.as_ref()?)
    }

    fn art_library_policy(&self) -> Option<crate::private_listening::PrivateListening> {
        self.art_origin()?;
        let cohort = env_string_raw(self.env.as_ref()?, "PRIVATE_LISTENING_COHORT")?;
        crate::private_listening::PrivateListening::parse(&cohort)
    }

    async fn private_library_with_title_limit(
        &self,
        db: &PgClient,
        user_id: &str,
        policy: &crate::private_listening::PrivateListening,
        max_title_bytes: Option<i32>,
    ) -> Result<Option<Vec<crate::catalogue::LibraryEntry>>, StoreError> {
        let page = crate::private_library::page(db, user_id, policy, max_title_bytes, None).await;
        self.finish_private_page(page).await
    }

    /// The Subsonic mount's view of the shared catalogue: the newest tracks any member can play.
    async fn shared_library_with_title_limit(
        &self,
        db: &PgClient,
        user_id: &str,
        policy: &crate::private_listening::PrivateListening,
        scope: crate::private_playback::browser::BrowserScope<'_>,
        max_title_bytes: Option<i32>,
        release: Option<&str>,
    ) -> Result<Option<Vec<crate::catalogue::LibraryEntry>>, StoreError> {
        let page = crate::private_library::shared_page(
            db,
            user_id,
            policy,
            scope,
            max_title_bytes,
            SUBSONIC_SNAPSHOT_CAP,
            release,
        )
        .await;
        self.finish_private_page(page).await
    }

    async fn query_private_access(
        &self,
        db: &PgClient,
        id: &str,
        signed_user_id: &str,
        policy: &crate::private_listening::PrivateListening,
    ) -> Result<Option<handlers::PrivateAccessSession>, StoreError> {
        const SQL: &str = concat!(
            "SELECT id, user_id, created_at, expires_at, rotation_counter, revoked, ",
            "CASE WHEN user_id = $1 AND NOT revoked THEN (",
            include_str!("private_listening_access.sql"),
            ") ELSE false END AS allowed FROM public.sessions WHERE id = $4",
        );
        let row = db
            .query_typed_opt(
                SQL,
                &[
                    (&signed_user_id, Type::TEXT),
                    (&policy.owner_user_id, Type::TEXT),
                    (&policy.invite_ids, Type::INT8_ARRAY),
                    (&id, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| self.statement_failed("api.db.statement_failed.private_listening"))?;
        row.as_ref()
            .map(|row| {
                Ok(handlers::PrivateAccessSession {
                    record: session_record_from_row(row)?,
                    allowed: row.try_get("allowed").map_err(|_| StoreError),
                })
            })
            .transpose()
    }

    async fn finish_private_page(
        &self,
        page: Result<Option<Vec<crate::catalogue::LibraryEntry>>, StoreError>,
    ) -> Result<Option<Vec<crate::catalogue::LibraryEntry>>, StoreError> {
        let Some(mut entries) =
            page.map_err(|_| self.statement_failed("api.db.statement_failed.catalogue_library"))?
        else {
            return Ok(None);
        };
        if self.art_origin().is_some() {
            catalogue_art::enrich_private_entries(self, &mut entries).await;
        }
        Ok(Some(entries))
    }

    /// Prepare an exact-target fold and commit it through the owned transaction.
    /// The callback must exhaust the paid invoice list and each line list.
    #[allow(dead_code)] // Off-route until the release caller is enabled.
    async fn reconcile_owned_subscription(
        &self,
        user_id: &str,
        subscription_id: &str,
        subscription: crate::stripe::Subscription,
        load_paid_invoices: impl AsyncFnOnce(
            &crate::stripe::Subscription,
        ) -> Result<Vec<crate::stripe::Invoice>, StoreError>,
        now: i64,
    ) -> Result<crate::billing_reconcile::ReconcileOutcome, StoreError> {
        use crate::billing_reconcile::{reconcile_exact_target, RemoteSubscription};

        if subscription.id != subscription_id {
            return Err(StoreError);
        }
        let input = self
            .load_reconcile_input(user_id, Some(subscription_id))
            .await?;
        let invoices = load_paid_invoices(&subscription).await?;
        let remote = RemoteSubscription {
            subscription,
            invoices,
        };
        let outcome =
            reconcile_exact_target(subscription_id, input, &remote, now).ok_or(StoreError)?;
        self.store_paid_reconcile_outcome(user_id, &outcome).await?;
        Ok(outcome)
    }

    #[allow(dead_code)] // Caller activation is a separate slice.
    async fn reconcile_locked_subscription(
        &self,
        user_id: &str,
        subscription_id: &str,
        retrieve: impl AsyncFnOnce() -> Result<crate::stripe::Subscription, StoreError>,
        load_paid_invoices: impl AsyncFnOnce(
            &crate::stripe::Subscription,
        ) -> Result<Vec<crate::stripe::Invoice>, StoreError>,
        now: i64,
    ) -> Result<crate::billing_reconcile::ReconcileOutcome, StoreError> {
        use crate::billing_reconcile::{reconcile_exact_target, RemoteSubscription};
        self.run_owned_billing(async |client| {
            crate::billing_transaction_sql::reconcile_transaction(
                client,
                user_id,
                true,
                #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
                crate::billing_transaction_sql::ReconcileProbe::None,
                async |client| {
                    let input = self
                        .load_reconcile_input_on(client, user_id, Some(subscription_id))
                        .await?;
                    let subscription = retrieve().await?;
                    if subscription.id != subscription_id
                        || subscription.livemode
                        || input.stripe_customer_id.is_none()
                        || input.stripe_customer_id != subscription.customer
                    {
                        return Err(StoreError);
                    }
                    let invoices = load_paid_invoices(&subscription).await?;
                    let remote = RemoteSubscription {
                        subscription,
                        invoices,
                    };
                    reconcile_exact_target(subscription_id, input, &remote, now).ok_or(StoreError)
                },
            )
            .await
        })
        .await
    }

    // The dormant workerd controls exercise the original transaction and
    // its lock-order probes. Paid dispatch uses the account fence below.
    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    async fn store_reconcile_owned(
        &self,
        user_id: String,
        outcome: crate::billing_reconcile::ReconcileOutcome,
        probe: crate::billing_transaction_sql::ReconcileProbe,
    ) -> Result<(), StoreError> {
        self.store_reconcile_owned_inner(user_id, outcome, false, probe)
            .await
    }

    async fn store_reconcile_owned_inner(
        &self,
        user_id: String,
        outcome: crate::billing_reconcile::ReconcileOutcome,
        require_open_owner: bool,
        #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
        probe: crate::billing_transaction_sql::ReconcileProbe,
    ) -> Result<(), StoreError> {
        crate::billing_store_classification::validate_history_target(&outcome).map_err(|_| {
            self.statement_failed("api.db.statement_failed.store_reconcile_outcome")
        })?;
        self.run_owned_billing(async |client| {
            crate::billing_transaction_sql::apply_reconcile_transaction(
                client,
                user_id,
                outcome,
                require_open_owner,
                #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
                probe,
            )
            .await
        })
        .await
    }

    async fn run_owned_billing<T: 'static>(
        &self,
        work: impl AsyncFnOnce(&mut PgClient) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        #[cfg(target_arch = "wasm32")]
        let result = billing_budget::with_owned_connection_from(
            || {
                #[cfg(feature = "billing-owned-wasm-test")]
                let target = (
                    "127.0.0.1".to_owned(),
                    match self.trace_id.as_str() {
                        "worker-commit-ack-loss-test" | "worker-webhook-ack-test" => 15432,
                        "worker-cancel-test" => 15433,
                        _ => 5432,
                    },
                    if self.trace_id == billing_deadline_test::RESTRICTED_HISTORY_TRACE {
                        "host=127.0.0.1 user=billing_history_fixture password=ci-throwaway dbname=nntune_billing_ack sslmode=disable"
                    } else {
                        "host=127.0.0.1 user=postgres password=ci-throwaway dbname=nntune_billing_ack sslmode=disable application_name=owned_billing_reconcile_test"
                    }.to_owned(),
                );
                #[cfg(not(feature = "billing-owned-wasm-test"))]
                let target = {
                    let env = self.env.as_ref().ok_or(StoreError)?;
                    if trial_database_armed(env).ok_or(StoreError)? {
                        return Err(StoreError);
                    }
                    let hyperdrive = env.hyperdrive(HYPERDRIVE_BINDING).map_err(|_| StoreError)?;
                    (
                        hyperdrive.host().to_owned(),
                        hyperdrive.port(),
                        hyperdrive.connection_string(),
                    )
                };
                Ok(target)
            },
            |client| {
                #[cfg(feature = "billing-owned-wasm-test")]
                if let Some(observer) = &self.cancel_token_observer {
                    *observer.borrow_mut() = Some(client.cancel_token());
                }
                Box::pin(billing_budget::bootstrap_transaction(client))
            },
            work,
            #[cfg(feature = "billing-owned-wasm-test")]
            |expired| {
                if let Some(observer) = &self.work_deadline_observer {
                    observer.set(expired);
                }
            },
        )
        .await;
        #[cfg(not(target_arch = "wasm32"))]
        let result = billing_budget::BillingBudget::run(|budget| async move {
            let mut client = budget.connect(|| self.connect_owned()).await?;
            budget
                .bootstrap(|| billing_budget::bootstrap_transaction(&mut client))
                .await?;
            budget.work(|| Box::pin(work(&mut client))).await
        })
        .await;
        result.map_err(|_| self.statement_failed("api.db.statement_failed.store_reconcile_outcome"))
    }

    async fn load_reconcile_input_on(
        &self,
        client: &impl PgQuery,
        user_id: &str,
        target_subscription_id: Option<&str>,
    ) -> Result<crate::billing_reconcile::ReconcileInput, StoreError> {
        use crate::billing_reconcile as billing;
        let failed = || self.statement_failed("api.db.statement_failed.load_reconcile_input");
        let stripe_customer_id = client
            .query_typed_opt(
                billing::reconcile_account_select_statement(),
                &[(&user_id, Type::TEXT)],
            )
            .await
            .map_err(|_| failed())?
            .map(|row| row.try_get("stripe_customer_id"))
            .transpose()
            .map_err(|_| StoreError)?
            .flatten();
        // Require the exact selector even if both selectors return the same row.
        #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
        if self.webhook_ack_control()
            && target_subscription_id != Some(billing_webhook_ack_test::SUBSCRIPTION)
        {
            return Err(failed());
        }
        let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] = [
            (&user_id, Type::TEXT),
            (&target_subscription_id, Type::TEXT),
        ];
        let (selector, params) = if target_subscription_id.is_some() {
            (billing::reconcile_target_select_statement(), &params[..])
        } else {
            (billing::reconcile_live_select_statement(), &params[..1])
        };
        let live = client
            .query_typed_opt(selector, params)
            .await
            .map_err(|_| failed())?
            .map(|row| {
                Ok::<_, tokio_postgres::Error>(billing::LiveRow {
                    stripe_subscription_id: row.try_get("stripe_subscription_id")?,
                    stripe_customer_id: row.try_get("stripe_customer_id")?,
                    stripe_item_id: row.try_get("stripe_subscription_item_id")?,
                    stripe_price_id: row.try_get("stripe_price_id")?,
                    plan_id: row.try_get("plan_id")?,
                    status: row.try_get("status")?,
                    paid_through_unix: row.try_get("paid_through_unix")?,
                    paid_invoice_id: row.try_get("paid_invoice_id")?,
                    grace_until_unix: row.try_get("grace_until_unix")?,
                })
            })
            .transpose()
            .map_err(|_| StoreError)?;
        let bindings = client
            .query_typed(billing::price_bindings_select_statement(), &[])
            .await
            .map_err(|_| failed())?
            .into_iter()
            .map(|row| {
                Ok(billing::PriceBinding {
                    price_id: row.try_get("stripe_price_id")?,
                    plan_id: row.try_get("plan_id")?,
                    selectable: row.try_get("selectable")?,
                    livemode: row.try_get("livemode")?,
                })
            })
            .collect::<Result<Vec<_>, tokio_postgres::Error>>()
            .map_err(|_| StoreError)?;
        Ok(billing::ReconcileInput {
            livemode: false,
            stripe_customer_id,
            live,
            bindings,
        })
    }

    /// NEW-play acquisition. The account lock serializes privacy toggles,
    /// including when the session has no privacy row yet.
    #[allow(clippy::too_many_arguments)]
    async fn acquire_private_aware_lease(
        &self,
        user_id: &str,
        session_id: &str,
        track_id: &str,
        play_id: &str,
        now: u64,
        continuation_deadline: u64,
        takeover: bool,
        max_streams: u32,
    ) -> Result<crate::playback::LeaseAcquire, StoreError> {
        Self::bounded(
            async {
                let key = format!("play:{user_id}:{track_id}:{play_id}");
                if !crate::history_key::matches_owner_track(&key, user_id, track_id)
                    || !crate::history_key::valid_mark_time(now)
                {
                    return Err(StoreError);
                }
                let mut client = self.connect().await?;
                let tx = client.read_committed().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                if !lock_playback_account(&tx, user_id).await? {
                    return Err(StoreError);
                }
                classify_play_privacy(&tx, user_id, session_id, &key, now).await?;
                // The caller read the plan before the lock; a newer request
                // may have committed under a lowered cap since. Never widen
                // past the plan the account holds now.
                let max_streams = if max_streams > 1 {
                    max_streams.min(locked_concurrency_cap(&tx, user_id, now).await?)
                } else {
                    max_streams
                };
                // One stream (the private path, or a cap-1 plan) means one
                // live lease in all: refuse while any extra slot is live.
                if max_streams <= 1 {
                    let result = acquire_sole_playback_lease_on(
                        &tx,
                        user_id,
                        session_id,
                        track_id,
                        play_id,
                        now,
                        continuation_deadline,
                        takeover,
                    )
                    .await?;
                    return finish_lease_acquisition(tx, result).await;
                }
                // The account lock serializes slot choice with every other
                // acquisition for this user, so two new plays cannot pick
                // the same free slot or exceed the cap.
                let (result, _) = acquire_slotted_playback_lease_with_expiry(
                    &tx,
                    user_id,
                    session_id,
                    track_id,
                    play_id,
                    now,
                    continuation_deadline,
                    crate::playback::lease_expiry(now, continuation_deadline),
                    max_streams,
                    takeover,
                )
                .await?;
                finish_lease_acquisition(tx, result).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Race a store operation against the caller's budget, expiring to the
    /// opaque `StoreError`. Every `Store` method runs its connect plus
    /// statements inside this seam with the vault total: Hyperdrive pools
    /// in transaction mode and RESETs the backend on return, so the
    /// connect-time `SET statement_timeout` cannot bound later statements
    /// and each method re-bounds where its statements run. The budget stays
    /// a caller parameter (never a new literal) so native tests can race a
    /// short deadline without a database.
    async fn bounded<T>(
        operation: impl Future<Output = Result<T, StoreError>>,
        timeout_ms: u64,
    ) -> Result<T, StoreError> {
        with_deadline(operation, timeout_ms, StoreError).await
    }

    async fn delete_preference(
        &self,
        user_id: &str,
        kind: crate::target_identity::TargetKind,
        target: &str,
        love_only: bool,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::preference_rows::taste_delete_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&target, Type::TEXT),
                            (&love_only, Type::BOOL),
                        ],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.taste_delete"))?;
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                rows[0].try_get(0).map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// One account row for the Subsonic mount's identity: email drives
    /// `getLicense`, role drives the `getUser` admin/manager flags. A
    /// single query keeps one Hyperdrive connect per request.
    #[allow(dead_code)] // Used by the mount in the next slice.
    async fn subsonic_account(
        &self,
        user_id: &str,
    ) -> Result<Option<(String, String)>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT email, role FROM users WHERE id = $1",
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.subsonic_account")
                    })?;
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first()
                    .map(|row| {
                        Ok::<(String, String), StoreError>((
                            row.try_get("email").map_err(|_| StoreError)?,
                            row.try_get("role").map_err(|_| StoreError)?,
                        ))
                    })
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Member catalogue for the Subsonic mount's per-request snapshot:
    /// one membership probe feeds all three mirror reads, bound by
    /// `SUBSONIC_SNAPSHOT_CAP` instead of the native page size.
    #[allow(dead_code)] // Used by the mount in the next slice.
    async fn subsonic_member_catalogue(
        &self,
        user_id: &str,
    ) -> Result<
        (
            Vec<crate::catalogue::ArtistDbRow>,
            Vec<crate::catalogue::ReleaseDbRow>,
            Vec<crate::catalogue::TrackDbRow>,
        ),
        StoreError,
    > {
        self.subsonic_member_catalogue_with_cap(user_id, SUBSONIC_SNAPSHOT_CAP)
            .await
    }

    async fn subsonic_member_catalogue_with_cap(
        &self,
        user_id: &str,
        cap: i64,
    ) -> Result<
        (
            Vec<crate::catalogue::ArtistDbRow>,
            Vec<crate::catalogue::ReleaseDbRow>,
            Vec<crate::catalogue::TrackDbRow>,
        ),
        StoreError,
    > {
        Self::bounded(
            async {
                // Unnamed via `query_typed` (TWO-539, Hyperdrive pooled
                // backends).
                let membership_cap = cap.checked_mul(2).filter(|n| *n > 0).ok_or(StoreError)?;
                let membership_limit = membership_cap.checked_add(1).ok_or(StoreError)?;
                let limit = cap.checked_add(1).ok_or(StoreError)?;
                let mut client = self.connect().await?;
                let tx = client.read_only_snapshot().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await.map_err(|_| StoreError)?;
                let releases_sql = format!(
                    "SELECT CASE WHEN octet_length(release_mbid) <= 36 THEN release_mbid ELSE '' END AS release_mbid FROM ({}) AS membership LIMIT $2",
                    crate::catalogue::catalogue_member_releases_statement()
                );
                // Count at most cap + 1 rows in the database; reject the
                // sentinel before transferring membership rows.
                let admitted: bool = tx
                    .query_typed(
                        &subsonic_page_probe(&releases_sql),
                        &[(&user_id, Type::TEXT), (&membership_limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.subsonic_member_catalogue")
                    })?
                    .first().ok_or(StoreError)?.try_get(0).map_err(|_| StoreError)?;
                if !admitted { return Err(StoreError); }
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                self.run_preflight_hook("membership-release").await?;
                let member = tx
                    .query_typed(
                        &releases_sql,
                        &[(&user_id, Type::TEXT), (&membership_limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.subsonic_member_catalogue")
                    })?;
                require_complete_snapshot_page(member.len(), membership_cap)?;
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                {
                    let hook = self.test_mirror.as_ref().and_then(|m| m.membership_hook.borrow_mut().take());
                    if let Some(hook) = hook { hook().await?; }
                }
                let member: Vec<crate::catalogue::MembershipReleaseRow> = member
                    .iter()
                    .map(catalogue_member_release_from_row)
                    .collect::<Result<_, _>>()?;
                let member_releases = crate::catalogue::member_release_mbids(&member);
                let pairs_sql = format!(
                    "SELECT CASE WHEN octet_length(release_mbid) <= 36 THEN release_mbid ELSE '' END AS release_mbid, \
                     CASE WHEN octet_length(recording_mbid) <= 36 THEN recording_mbid ELSE '' END AS recording_mbid \
                     FROM ({}) AS membership LIMIT $2",
                    crate::catalogue::catalogue_member_track_pairs_statement()
                );
                let admitted: bool = tx
                    .query_typed(
                        &subsonic_page_probe(&pairs_sql),
                        &[(&user_id, Type::TEXT), (&membership_limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.subsonic_member_catalogue")
                    })?
                    .first().ok_or(StoreError)?.try_get(0).map_err(|_| StoreError)?;
                if !admitted { return Err(StoreError); }
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                self.run_preflight_hook("membership-pairs").await?;
                let pairs = tx
                    .query_typed(
                        &pairs_sql,
                        &[(&user_id, Type::TEXT), (&membership_limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.subsonic_member_catalogue")
                    })?;
                require_complete_snapshot_page(pairs.len(), membership_cap)?;
                let pairs: Vec<crate::catalogue::MembershipTrackPairRow> = pairs
                    .iter()
                    .map(catalogue_member_pair_from_row)
                    .collect::<Result<_, _>>()?;
                tx.commit().await.map_err(|_| StoreError)?;
                let member_pairs = crate::catalogue::member_pair_arrays(&pairs);
                if member_releases.is_empty() && member_pairs.is_empty() {
                    return Ok((Vec::new(), Vec::new(), Vec::new()));
                }
                self.require_mirror()?;
                let mut mirror = self.connect_mirror().await?;
                let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await.map_err(|_| StoreError)?;
                let statement_failed =
                    || self.statement_failed("api.db.statement_failed.subsonic_member_catalogue");
                let artist_preflight = subsonic_text_preflight(
                    crate::catalogue::artists_list_statement(),
                    &["mbid", "name", "sort_name", "type", "country"],
                    "$2",
                );
                let admitted: bool = tx.query_typed(&artist_preflight, &[(&member_releases, Type::TEXT_ARRAY), (&limit, Type::INT8)])
                    .await.map_err(|_| statement_failed())?.first().ok_or(StoreError)?.try_get(0).map_err(|_| StoreError)?;
                if !admitted { return Err(StoreError); }
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                self.run_preflight_hook("artist").await?;
                let artist_rows = tx
                    .query_typed(
                        crate::catalogue::artists_list_statement(),
                        &[(&member_releases, Type::TEXT_ARRAY), (&limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| statement_failed())?;
                require_complete_snapshot_page(artist_rows.len(), cap)?;
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                {
                    let hook = self.test_mirror.as_ref().and_then(|m| m.mirror_hook.borrow_mut().take());
                    if let Some(hook) = hook { hook().await?; }
                }
                let artist_rows: Vec<crate::catalogue::ArtistDbRow> = artist_rows
                    .iter()
                    .map(catalogue_artist_from_row)
                    .collect::<Result<_, _>>()?;
                let release_preflight = subsonic_text_preflight(
                    crate::catalogue::releases_list_statement(),
                    &["mbid", "title", "release_type", "artist_mbid", "artist_name"],
                    "$2",
                );
                let admitted: bool = tx.query_typed(&release_preflight, &[(&member_releases, Type::TEXT_ARRAY), (&limit, Type::INT8)])
                    .await.map_err(|_| statement_failed())?.first().ok_or(StoreError)?.try_get(0).map_err(|_| StoreError)?;
                if !admitted { return Err(StoreError); }
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                self.run_preflight_hook("release").await?;
                let release_rows = tx
                    .query_typed(
                        crate::catalogue::releases_list_statement(),
                        &[(&member_releases, Type::TEXT_ARRAY), (&limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| statement_failed())?;
                require_complete_snapshot_page(release_rows.len(), cap)?;
                let release_rows: Vec<crate::catalogue::ReleaseDbRow> = release_rows
                    .iter()
                    .map(catalogue_release_from_row)
                    .collect::<Result<_, _>>()?;
                let (pair_releases, pair_recordings) =
                    crate::catalogue::member_pair_columns(&member_pairs);
                let track_preflight = subsonic_text_preflight(
                    crate::catalogue::tracks_list_statement(),
                    &["release_mbid", "recording_mbid", "title", "release_title", "artist_mbid", "artist_name"],
                    "$3",
                );
                let admitted: bool = tx.query_typed(&track_preflight, &[(&pair_releases, Type::TEXT_ARRAY), (&pair_recordings, Type::TEXT_ARRAY), (&limit, Type::INT8)])
                    .await.map_err(|_| statement_failed())?.first().ok_or(StoreError)?.try_get(0).map_err(|_| StoreError)?;
                if !admitted { return Err(StoreError); }
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                self.run_preflight_hook("track").await?;
                let track_rows = tx
                    .query_typed(
                        crate::catalogue::tracks_list_statement(),
                        &[
                            (&pair_releases, Type::TEXT_ARRAY),
                            (&pair_recordings, Type::TEXT_ARRAY),
                            (&limit, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| statement_failed())?;
                require_complete_snapshot_page(track_rows.len(), cap)?;
                let track_rows: Vec<crate::catalogue::TrackDbRow> = track_rows
                    .iter()
                    .map(catalogue_track_from_row)
                    .collect::<Result<_, _>>()?;
                tx.commit().await.map_err(|_| StoreError)?;
                let mut track_rows =
                    crate::catalogue::retain_member_track_occurrences(track_rows, &member_pairs);
                crate::subsonic_dispatch::link_album_artists(&release_rows, &mut track_rows);
                Ok((artist_rows, release_rows, track_rows))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
    async fn run_preflight_hook(&self, phase: &'static str) -> Result<(), StoreError> {
        let hook = self.test_mirror.as_ref().and_then(|mirror| {
            let mut slot = mirror.preflight_hook.borrow_mut();
            if slot
                .as_ref()
                .is_some_and(|(selected, _)| *selected == phase)
            {
                slot.take().map(|(_, hook)| hook)
            } else {
                None
            }
        });
        if let Some(hook) = hook {
            hook().await?;
        }
        Ok(())
    }

    /// The request's idle app connection, else a fresh [`Self::connect_owned`].
    async fn connect(&self) -> Result<crate::postgres::PooledClient<'_>, StoreError> {
        // Re-run the arming gate per checkout: trial and smoke connections redial.
        let gate = self.env.as_ref().map(trial_database_armed);
        #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
        let gate = TEST_GATE.get().or(gate);
        let shared = reuses_app_connection(gate);
        let slot = shared.then_some(&self.app_client);
        if let Some(client) = slot.and_then(crate::postgres::AppClientSlot::take_open) {
            return Ok(crate::postgres::PooledClient::new(client, slot));
        }
        let client = self.connect_owned().await?;
        Ok(crate::postgres::PooledClient::new(client, slot))
    }

    /// A fresh connection outside the slot, for the owned billing `BEGIN`.
    async fn connect_owned(&self) -> Result<PgClient, StoreError> {
        #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
        if self.webhook_ack_control() {
            return Self::bounded(billing_webhook_ack_test::connect(), TOTAL_TIMEOUT_MS).await;
        }
        #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
        if TEST_GATE.get() == Some(None) {
            return Err(StoreError);
        }
        #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
        if let Some(client) = self.test_client.borrow_mut().take() {
            return Ok(PgClient::new(client));
        }
        #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
        if let Some(connect) = &self.test_connect {
            return connect().await.map(PgClient::new);
        }
        let env = self.env.as_ref().ok_or(StoreError)?;
        // The phase in progress when the connect fails (or the deadline
        // fires) names the `api.db.connect_failed.*` record below; the
        // caller still sees only the opaque `StoreError`.
        let reached = std::cell::Cell::new("api.db.connect_failed.binding");
        // One overall budget encloses dial, handshake and driver spawn: the
        // handshake consumes the time left after dial rather than resetting
        // the clock. Hyperdrive RESETs each pooled backend when it returns,
        // so a session SET here would cost a round trip and bound nothing;
        // each Store method races its statements through Self::bounded.
        let connected = with_deadline(
            async {
                let client = if trial_database_armed(env).ok_or(StoreError)? {
                    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
                    {
                        reached.set("api.db.connect_failed.trial_identity");
                        let smoke_role = crate::production_smoke::production_smoke_deadline(env)
                            .map(|_| {
                                env_string_raw(env, "PRIVATE_TRIAL_APP_DB_ROLE").ok_or(StoreError)
                            })
                            .transpose()?;
                        handlers::private_trial::registration::connect_stage_role(
                            env,
                            handlers::private_trial::worker::APP_BINDING,
                            smoke_role
                                .as_deref()
                                .unwrap_or(handlers::private_trial::worker::APP_ROLE),
                        )
                        .await
                        .map(PgClient::new)
                        .map_err(|_| StoreError)?
                    }
                    #[cfg(not(all(
                        target_arch = "wasm32",
                        feature = "encrypted-upload-caller"
                    )))]
                    return Err(StoreError);
                } else {
                    let hyperdrive = env.hyperdrive(HYPERDRIVE_BINDING).map_err(|_| StoreError)?;
                    reached.set("api.db.connect_failed.socket");
                    let socket = worker::Socket::builder()
                        .secure_transport(worker::SecureTransport::StartTls)
                        .connect(hyperdrive.host(), hyperdrive.port())
                        .map_err(|_| StoreError)?;
                    // The builder connect is synchronous; the actual dial
                    // completes when the socket opens, bounded by the vault
                    // dial budget shared with the test-connection probe.
                    reached.set("api.db.connect_failed.dial");
                    with_deadline(
                        async { socket.opened().await.map(|_| ()).map_err(|_| StoreError) },
                        DIAL_TIMEOUT_MS,
                        StoreError,
                    )
                    .await?;
                    reached.set("api.db.connect_failed.handshake");
                    let config: tokio_postgres::Config = hyperdrive
                        .connection_string()
                        .parse()
                        .map_err(|_| StoreError)?;
                    let (client, connection) = config
                        .connect_raw(socket, worker::postgres_tls::PassthroughTls)
                        .await
                        .map(|(client, connection)| (PgClient::new(client), connection))
                        .map_err(|_| StoreError)?;
                    // The driver outlives the handler but still belongs to this request.
                    // Own its resolved trace and normalized build identity in the task.
                    let trace_id = self.trace_id.clone();
                    let build_sha = build_sha_from_env(env);
                    wasm_bindgen_futures::spawn_local(async move {
                        let _ =
                            Self::connection_diagnostic(connection, &trace_id, &build_sha).await;
                    });
                    client
                };
                Ok(client)
            },
            TOTAL_TIMEOUT_MS,
            StoreError,
        )
        .await;
        if connected.is_err() {
            let _ = Self::db_failure(
                reached.get(),
                &self.trace_id,
                &build_sha_from_env(env),
                None,
            );
        }
        connected
    }

    /// Keyset mirror page over member pairs, probing `limit + 1` rows.
    async fn mirror_track_page(
        &self,
        pairs: &[(String, String)],
        cursor: Option<&crate::catalogue::TrackCursor>,
        limit: usize,
    ) -> Result<crate::catalogue::TrackPage, StoreError> {
        if pairs.is_empty() {
            return Ok(crate::catalogue::TrackPage {
                rows: Vec::new(),
                next: None,
            });
        }
        self.require_mirror()?;
        let (pair_releases, pair_recordings) = crate::catalogue::member_pair_columns(pairs);
        let bound = i64::try_from(limit.saturating_add(1)).map_err(|_| StoreError)?;
        let release = cursor.map(|c| c.release_mbid.clone());
        let medium = cursor.map(|c| c.medium_no);
        let track = cursor.map(|c| c.track_no);
        let mirror = self.connect_mirror().await?;
        let rows = mirror
            .query_typed(
                crate::catalogue::tracks_page_statement(),
                &[
                    (&pair_releases, Type::TEXT_ARRAY),
                    (&pair_recordings, Type::TEXT_ARRAY),
                    (&release, Type::TEXT),
                    (&medium, Type::INT2),
                    (&track, Type::INT2),
                    (&bound, Type::INT8),
                ],
            )
            .await
            .map_err(|_| self.statement_failed("api.db.statement_failed.catalogue_tracks"))?;
        let rows: Vec<crate::catalogue::TrackDbRow> = rows
            .iter()
            .map(catalogue_track_from_row)
            .collect::<Result<_, _>>()?;
        let page = crate::catalogue::cut_track_page(rows, limit).ok_or(StoreError)?;
        Ok(crate::catalogue::TrackPage {
            rows: crate::catalogue::retain_member_track_occurrences(page.rows, pairs),
            next: page.next,
        })
    }

    fn require_mirror(&self) -> Result<(), StoreError> {
        match self.mirror_binding {
            MirrorBinding::Configured => Ok(()),
            MirrorBinding::Unconfigured => Err(self.statement_failed("api.db.mirror_unconfigured")),
        }
    }

    /// Mirror-cluster connection for the MusicBrainz enrichment reads (ADR
    /// 0002 §1): same dial/handshake/timeout shape as [`Self::connect`],
    /// against the `MB_DB` binding instead of `HYPERDRIVE`. Failure phases
    /// are the `mirror_*` literals so an incident names the cluster that
    /// refused; empty app results never need a mirror connection.
    async fn connect_mirror(&self) -> Result<PgClient, StoreError> {
        #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
        if let Some(mirror) = &self.test_mirror {
            mirror.attempts.set(mirror.attempts.get() + 1);
            return mirror.client.borrow_mut().take().ok_or(StoreError)?;
        }
        let env = self.env.as_ref().ok_or(StoreError)?;
        // The phase in progress when the connect fails (or the deadline
        // fires) names the `api.db.connect_failed.mirror_*` record below;
        // the caller still sees only the opaque `StoreError`.
        let reached = std::cell::Cell::new("api.db.connect_failed.mirror_binding");
        let connected = with_deadline(
            async {
                let hyperdrive = env
                    .hyperdrive(MIRROR_HYPERDRIVE_BINDING)
                    .map_err(|_| StoreError)?;
                reached.set("api.db.connect_failed.mirror_socket");
                let socket = worker::Socket::builder()
                    .secure_transport(worker::SecureTransport::StartTls)
                    .connect(hyperdrive.host(), hyperdrive.port())
                    .map_err(|_| StoreError)?;
                reached.set("api.db.connect_failed.mirror_dial");
                with_deadline(
                    async { socket.opened().await.map(|_| ()).map_err(|_| StoreError) },
                    DIAL_TIMEOUT_MS,
                    StoreError,
                )
                .await?;
                reached.set("api.db.connect_failed.mirror_handshake");
                let config: tokio_postgres::Config = hyperdrive
                    .connection_string()
                    .parse()
                    .map_err(|_| StoreError)?;
                let (client, connection) = config
                    .connect_raw(socket, worker::postgres_tls::PassthroughTls)
                    .await
                    .map(|(client, connection)| (PgClient::new(client), connection))
                    .map_err(|_| StoreError)?;
                let trace_id = self.trace_id.clone();
                let build_sha = build_sha_from_env(env);
                wasm_bindgen_futures::spawn_local(async move {
                    let _ = Self::connection_diagnostic(connection, &trace_id, &build_sha).await;
                });
                Ok(client)
            },
            TOTAL_TIMEOUT_MS,
            StoreError,
        )
        .await;
        if connected.is_err() {
            let _ = Self::db_failure(
                reached.get(),
                &self.trace_id,
                &build_sha_from_env(env),
                None,
            );
        }
        connected
    }

    /// Read the recording-duration rung from a configured mirror. An
    /// absent binding or key needs no probe; configured failures propagate.
    async fn mb_duration_for(&self, mbid: Option<&str>) -> Result<Option<u64>, StoreError> {
        let Some(mbid) = mbid else {
            return Ok(None);
        };
        if self.mirror_binding == MirrorBinding::Unconfigured {
            return Ok(None);
        }
        let mirror = self.connect_mirror().await?;
        let rows = mirror
            .query_typed(
                crate::meter_sink::track_meter_meta_mirror_statement(),
                &[(&mbid, Type::TEXT)],
            )
            .await
            .map_err(|_| StoreError)?;
        if rows.len() > 1 {
            return Err(StoreError);
        }
        match rows.first() {
            None => Ok(None),
            Some(row) => {
                let duration: Option<i32> =
                    row.try_get("mb_duration_ms").map_err(|_| StoreError)?;
                Ok(duration.and_then(|v| u64::try_from(v).ok()))
            }
        }
    }

    /// Map one `billing_operations` row to its single-flight shape: the
    /// payload fields parse tolerantly (a corrupt payload degrades to no
    /// reuse, never to a blocked flight).
    fn checkout_op_from_row(
        row: &tokio_postgres::Row,
    ) -> Result<crate::billing_reconcile::StoredCheckoutOp, StoreError> {
        if row.try_get::<_, &str>("kind").map_err(|_| StoreError)? != "checkout" {
            return Err(StoreError);
        }
        let payload: String = row.try_get("request_payload").map_err(|_| StoreError)?;
        let (price_id, session_id) =
            crate::billing_reconcile::parse_checkout_operation_payload(&payload);
        let subscription: Option<String> = row
            .try_get("stripe_subscription_id")
            .map_err(|_| StoreError)?;
        Ok(crate::billing_reconcile::StoredCheckoutOp {
            id: row.try_get("id").map_err(|_| StoreError)?,
            user_id: row.try_get("user_id").map_err(|_| StoreError)?,
            state: row.try_get("state").map_err(|_| StoreError)?,
            price_id,
            session_id,
            subscription_id: subscription,
            replayable: row.try_get("replayable").map_err(|_| StoreError)?,
        })
    }

    /// The member's hidden songs and artists, read on a connection the caller holds.
    async fn hidden_rows(
        &self,
        db: &impl crate::postgres::PgQuery,
        user_id: &str,
    ) -> Result<Vec<crate::preference_rows::HiddenRow>, StoreError> {
        let rows = db
            .query_typed(
                crate::preference_rows::hidden_list_statement(),
                &[(&user_id, Type::TEXT)],
            )
            .await
            .map_err(|_| self.statement_failed("api.db.statement_failed.hidden_list"))?;
        rows.iter()
            .map(|row| {
                Ok(crate::preference_rows::HiddenRow {
                    kind: row.try_get("kind").map_err(|_| StoreError)?,
                    mbid: row.try_get("mbid").map_err(|_| StoreError)?,
                    title: row.try_get("title").map_err(|_| StoreError)?,
                    artist: row.try_get("artist").map_err(|_| StoreError)?,
                })
            })
            .collect()
    }

    /// Opaque `StoreError` for a failed statement, after an
    /// `api.db.statement_failed.<operation>` record (`event` names it).
    fn statement_failed(&self, event: &str) -> StoreError {
        let build_sha = self
            .env
            .as_ref()
            .map(build_sha_from_env)
            .unwrap_or_else(|| crate::logging::BUILD_SHA_UNKNOWN.to_string());
        let _ = Self::db_failure(event, &self.trace_id, &build_sha, None);
        StoreError
    }

    /// One more read on the response's mirror transaction. Credits only add to
    /// a hit, so a failed read is recorded and each keeps its release artist.
    async fn attach_credits<T: crate::catalogue_credit::Credited>(
        &self,
        db: &impl crate::postgres::PgQuery,
        hits: &mut [T],
    ) {
        let recordings: Vec<&str> = hits.iter().filter_map(|hit| hit.recording()).collect();
        let read = crate::catalogue_credit::Credits::read(db, &recordings).await;
        if let Ok(credits) = read.inspect_err(|_| {
            self.statement_failed("api.db.statement_failed.catalogue_credit");
        }) {
            credits.apply(hits);
        }
    }

    /// Fixed-shape Postgres error class for a dead driver task: the 5-char
    /// `SqlState` code only, never the message/detail (which can carry host,
    /// role or other identifiers). Anything that is not exactly five ASCII
    /// alphanumerics maps to `None` so only the fixed shape can reach logs.
    fn sqlstate_of(code: Option<&tokio_postgres::error::SqlState>) -> Option<String> {
        let code = code?.code().to_string();
        (code.len() == 5 && code.bytes().all(|b| b.is_ascii_alphanumeric())).then_some(code)
    }

    async fn connection_diagnostic<F, E>(
        connection: F,
        trace_id: &str,
        build_sha: &str,
    ) -> Option<String>
    where
        F: std::future::Future<Output = Result<(), E>>,
        E: DriverErrorCode,
    {
        match connection.await {
            Ok(()) => None,
            Err(err) => Self::db_failure(
                "api.db.connection_error",
                trace_id,
                build_sha,
                err.sqlstate(),
            ),
        }
    }

    /// Names which headless playback open failed; the caller still sees
    /// only the opaque `StoreError`.
    fn record_open_failure<T>(
        &self,
        event: &str,
        opened: Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        if opened.is_err() {
            let build_sha = self
                .env
                .as_ref()
                .map(build_sha_from_env)
                .unwrap_or_default();
            let _ = Self::db_failure(event, &self.trace_id, &build_sha, None);
        }
        opened
    }

    /// The one database-failure record shape. No detail in logs: driver
    /// errors can carry host/role strings, so only the fixed event name
    /// says where it failed, plus the optional fixed-shape `sqlstate`
    /// 5-char code (never message/detail).
    fn db_failure(
        event: &str,
        trace_id: &str,
        build_sha: &str,
        sqlstate: Option<String>,
    ) -> Option<String> {
        let mut fields = serde_json::json!({"error_class": "service_unavailable", "build_sha": build_sha, "release": build_sha});
        if let Some(code) = sqlstate {
            fields["sqlstate"] = serde_json::Value::String(code);
        }
        emit_record(crate::logging::Level::Error, event, trace_id, fields)
    }
}

fn taste_row_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::preference_rows::TasteDbRow, StoreError> {
    Ok(crate::preference_rows::TasteDbRow {
        kind: row.try_get("kind").map_err(|_| StoreError)?,
        target_id: row.try_get("target_id").map_err(|_| StoreError)?,
        signal: row.try_get("signal").map_err(|_| StoreError)?,
        snooze_until: row.try_get("snooze_until").map_err(|_| StoreError)?,
        created_at: row.try_get("created_at").map_err(|_| StoreError)?,
        updated_at: row.try_get("updated_at").map_err(|_| StoreError)?,
    })
}

fn like_row_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::preference_rows::LikeRow, StoreError> {
    Ok(crate::preference_rows::LikeRow {
        created_at: row.try_get(0).map_err(|_| StoreError)?,
        kind: row.try_get(1).map_err(|_| StoreError)?,
        target_id: row.try_get(2).map_err(|_| StoreError)?,
    })
}

fn member_settings_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::preference_rows::MemberSettings, StoreError> {
    use crate::preference_rows::{Gender, StreamingQuality};

    let quality: String = row.try_get("streaming_quality").map_err(|_| StoreError)?;
    let gender: Option<String> = row.try_get("gender").map_err(|_| StoreError)?;
    Ok(crate::preference_rows::MemberSettings {
        show_unavailable: row.try_get("show_unavailable").map_err(|_| StoreError)?,
        tailored_recommendations: row
            .try_get("tailored_recommendations")
            .map_err(|_| StoreError)?,
        streaming_quality: StreamingQuality::parse(&quality).ok_or(StoreError)?,
        mono_audio: row.try_get("mono_audio").map_err(|_| StoreError)?,
        country: row.try_get("country").map_err(|_| StoreError)?,
        birthday: row.try_get("birthday").map_err(|_| StoreError)?,
        gender: gender
            .map(|value| Gender::parse(&value).ok_or(StoreError))
            .transpose()?,
        email_news: row.try_get("email_news").map_err(|_| StoreError)?,
        email_new_music: row.try_get("email_new_music").map_err(|_| StoreError)?,
        autoplay: row.try_get("autoplay").map_err(|_| StoreError)?,
    })
}

fn exclusion_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::preference_rows::ExclusionRow, StoreError> {
    Ok(crate::preference_rows::ExclusionRow {
        kind: row.try_get(0).map_err(|_| StoreError)?,
        target_id: row.try_get(1).map_err(|_| StoreError)?,
        created_at: row.try_get(2).map_err(|_| StoreError)?,
    })
}

fn user_from_row(row: &tokio_postgres::Row) -> Result<UserRecord, StoreError> {
    Ok(UserRecord {
        id: row.try_get("id").map_err(|_| StoreError)?,
        email: row.try_get("email").map_err(|_| StoreError)?,
        created_at: u64_of(row.try_get("created_at").map_err(|_| StoreError)?)?,
    })
}

/// One `invite_codes` row (migration 0033). Expects the extended
/// column set; `issuer_email` is present only in the by-hash lookup's
/// join, so a missing column mappers to `None` there.
fn invite_from_row(row: &tokio_postgres::Row) -> Result<InviteRecord, StoreError> {
    let opt_u64 = |name: &str| -> Result<Option<u64>, StoreError> {
        row.try_get::<_, Option<i64>>(name)
            .map_err(|_| StoreError)?
            .map(u64_of)
            .transpose()
    };
    Ok(InviteRecord {
        id: row.try_get("id").map_err(|_| StoreError)?,
        code_hash: row.try_get("code_hash").map_err(|_| StoreError)?,
        used: row.try_get("used").map_err(|_| StoreError)?,
        created_at: u64_of(row.try_get("created_at").map_err(|_| StoreError)?)?,
        issued_by: row.try_get("issued_by").map_err(|_| StoreError)?,
        kind: row.try_get("kind").map_err(|_| StoreError)?,
        email: row.try_get("email").map_err(|_| StoreError)?,
        expires_at: u64_of(row.try_get("expires_at").map_err(|_| StoreError)?)?,
        redeemed_by: row.try_get("redeemed_by").map_err(|_| StoreError)?,
        redeemed_at: opt_u64("redeemed_at")?,
        revoked_at: opt_u64("revoked_at")?,
        revoked_by: row.try_get("revoked_by").map_err(|_| StoreError)?,
        window_id: row.try_get("window_id").map_err(|_| StoreError)?,
        issuer_email: row.try_get("issuer_email").ok().flatten(),
        signup_checked_at: None,
        require_active_admin_issuer: false,
        owner_bootstrap: false,
    })
}

const INVITE_COLUMNS: &str = "invite_codes.id, invite_codes.code_hash, invite_codes.used, \
    invite_codes.created_at, invite_codes.issued_by, invite_codes.kind, invite_codes.email, \
    invite_codes.expires_at, invite_codes.redeemed_by, invite_codes.redeemed_at, \
    invite_codes.revoked_at, invite_codes.revoked_by, invite_codes.window_id";

fn credential_from_row(row: &tokio_postgres::Row) -> Result<PasskeyCredential, StoreError> {
    Ok(PasskeyCredential {
        cred_id_b64url: row.try_get("cred_id").map_err(|_| StoreError)?,
        user_id: row.try_get("user_id").map_err(|_| StoreError)?,
        public_key: row.try_get("public_key").map_err(|_| StoreError)?,
        sign_count: u32_of(row.try_get("sign_count").map_err(|_| StoreError)?)?,
        registered_at: u64_of(row.try_get("registered_at").map_err(|_| StoreError)?)?,
    })
}

const CREDENTIAL_COLUMNS: &str = "cred_id, user_id, public_key, sign_count, registered_at";

pub(crate) const NATIVE_REST_COLUMNS: &str =
    "id, user_id, label, key_prefix, key_hmac, pepper_version, \
     scopes, created_at, expires_at, last_used_at, revoked_at, created_from_ip";

/// Map a `native_rest_credentials` row (migration 0019). Stored scopes
/// that no longer parse are a data-corruption signal: the row fails
/// closed (`StoreError`, never an authenticated caller) rather than
/// authorizing a narrowed or widened set.
pub(crate) fn native_credential_from_row(
    row: &tokio_postgres::Row,
) -> Result<NativeCredentialRow, StoreError> {
    let scopes: Vec<String> = row.try_get("scopes").map_err(|_| StoreError)?;
    let mut parsed = Vec::with_capacity(scopes.len());
    for scope in &scopes {
        parsed.push(crate::native_rest::Scope::parse(scope).ok_or(StoreError)?);
    }
    let revoked_at: Option<i64> = row.try_get("revoked_at").map_err(|_| StoreError)?;
    let last_used_at: Option<i64> = row.try_get("last_used_at").map_err(|_| StoreError)?;
    Ok(NativeCredentialRow {
        record: crate::native_rest::NativeRestRecord {
            id: row.try_get("id").map_err(|_| StoreError)?,
            user_id: row.try_get("user_id").map_err(|_| StoreError)?,
            key_prefix: row.try_get("key_prefix").map_err(|_| StoreError)?,
            key_hmac: row.try_get("key_hmac").map_err(|_| StoreError)?,
            pepper_version: u32::try_from(
                row.try_get::<_, i32>("pepper_version")
                    .map_err(|_| StoreError)?,
            )
            .map_err(|_| StoreError)?,
            scopes: parsed,
            created_at: u64_of(row.try_get("created_at").map_err(|_| StoreError)?)?,
            expires_at: u64_of(row.try_get("expires_at").map_err(|_| StoreError)?)?,
            revoked_at: revoked_at.map(u64_of).transpose()?,
        },
        label: row.try_get("label").map_err(|_| StoreError)?,
        created_from_ip: row.try_get("created_from_ip").map_err(|_| StoreError)?,
        last_used_at: last_used_at.map(u64_of).transpose()?,
    })
}

/// Map one app-side library page row (migration 0035, no mirror data) to
/// the catalogue page row. Selected ids arrive as `text`; the unnest
/// ordinal arrives as bigint, the job array as `TEXT[]`.
fn catalogue_library_page_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::LibraryPageRow, StoreError> {
    Ok(crate::catalogue::LibraryPageRow {
        job_id: row.try_get("job_id").map_err(|_| StoreError)?,
        release_mbid: row.try_get("release_mbid").map_err(|_| StoreError)?,
        recording_mbids: row.try_get("recording_mbids").map_err(|_| StoreError)?,
        recording_mbid: row.try_get("recording_mbid").map_err(|_| StoreError)?,
        recording_ord: row.try_get("recording_ord").map_err(|_| StoreError)?,
        recording_job_match: row.try_get("recording_job_match").map_err(|_| StoreError)?,
    })
}

/// Map one mirror recording hit (title, duration by recording MBID) to the
/// catalogue hit. `mbid::text` arrives lowercase; assembly normalizes both
/// sides through `enrichment_key` anyway.
fn catalogue_library_recording_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::LibraryRecordingHit, StoreError> {
    Ok(crate::catalogue::LibraryRecordingHit {
        recording_mbid: row.try_get("recording_mbid").map_err(|_| StoreError)?,
        title: row.try_get("recording_title").map_err(|_| StoreError)?,
        duration_ms: row.try_get("duration_ms").map_err(|_| StoreError)?,
    })
}

/// Map one mirror occurrence hit (medium/track position for a
/// (release, recording) pair) to the catalogue hit.
fn catalogue_library_track_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::LibraryTrackHit, StoreError> {
    Ok(crate::catalogue::LibraryTrackHit {
        release_mbid: row.try_get("release_mbid").map_err(|_| StoreError)?,
        recording_mbid: row.try_get("recording_mbid").map_err(|_| StoreError)?,
        medium_no: row.try_get("medium_no").map_err(|_| StoreError)?,
        track_no: row.try_get("track_no").map_err(|_| StoreError)?,
        artist_mbid: row.try_get("artist_mbid").map_err(|_| StoreError)?,
        artist_name: row.try_get("artist_name").map_err(|_| StoreError)?,
    })
}

/// Map one mirror release hit (title with artist) to the catalogue hit.
fn catalogue_library_release_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::LibraryReleaseHit, StoreError> {
    Ok(crate::catalogue::LibraryReleaseHit {
        release_mbid: row.try_get("release_mbid").map_err(|_| StoreError)?,
        title: row.try_get("release_title").map_err(|_| StoreError)?,
        artist_mbid: row.try_get("artist_mbid").map_err(|_| StoreError)?,
        artist_name: row.try_get("artist_name").map_err(|_| StoreError)?,
        performers: row.try_get("performers").ok().flatten(),
    })
}

const SESSION_BY_ID_SQL: &str = "SELECT id, user_id, created_at, expires_at, \
     rotation_counter, revoked FROM sessions WHERE id = $1";

/// `query_opt`'s rule: more than one row is an error.
fn one_session(rows: &[tokio_postgres::Row]) -> Result<Option<SessionRecord>, StoreError> {
    if rows.len() > 1 {
        return Err(StoreError);
    }
    rows.first().map(session_record_from_row).transpose()
}

fn session_record_from_row(row: &tokio_postgres::Row) -> Result<SessionRecord, StoreError> {
    let counter: i32 = row.try_get("rotation_counter").map_err(|_| StoreError)?;
    Ok(SessionRecord {
        id: row.try_get("id").map_err(|_| StoreError)?,
        user_id: row.try_get("user_id").map_err(|_| StoreError)?,
        created_at: u64_of(row.try_get("created_at").map_err(|_| StoreError)?)?,
        expires_at: u64_of(row.try_get("expires_at").map_err(|_| StoreError)?)?,
        rotation_counter: u32::try_from(counter).map_err(|_| StoreError)?,
        revoked: row.try_get("revoked").map_err(|_| StoreError)?,
    })
}

/// Map an `mb_artist` row to the catalogue row (`country` is `CHAR(2)`,
/// cast to text in SQL like the mirror worker's lookup).
fn catalogue_artist_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::ArtistDbRow, StoreError> {
    Ok(crate::catalogue::ArtistDbRow {
        mbid: row.try_get("mbid").map_err(|_| StoreError)?,
        name: row.try_get("name").map_err(|_| StoreError)?,
        sort_name: row.try_get("sort_name").map_err(|_| StoreError)?,
        artist_type: row.try_get("type").map_err(|_| StoreError)?,
        country: row.try_get("country").map_err(|_| StoreError)?,
    })
}

/// Map an artist-joined `mb_release` row to the catalogue row.
fn catalogue_release_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::ReleaseDbRow, StoreError> {
    Ok(crate::catalogue::ReleaseDbRow {
        mbid: row.try_get("mbid").map_err(|_| StoreError)?,
        title: row.try_get("title").map_err(|_| StoreError)?,
        release_type: row.try_get("release_type").map_err(|_| StoreError)?,
        year: row.try_get("year").map_err(|_| StoreError)?,
        artist_mbid: row.try_get("artist_mbid").map_err(|_| StoreError)?,
        artist_name: row.try_get("artist_name").map_err(|_| StoreError)?,
    })
}

/// Map a native release read (`releases_list_with_group_statement`,
/// `release_read_statement`) to its row plus release group.
fn catalogue_release_with_group_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::ReleaseWithGroup, StoreError> {
    Ok(crate::catalogue::ReleaseWithGroup {
        row: catalogue_release_from_row(row)?,
        release_group_mbid: row.try_get("release_group_mbid").map_err(|_| StoreError)?,
    })
}

/// Map a fully joined `mb_track` occurrence row to the catalogue row.
fn catalogue_track_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::TrackDbRow, StoreError> {
    Ok(crate::catalogue::TrackDbRow {
        release_mbid: row.try_get("release_mbid").map_err(|_| StoreError)?,
        recording_mbid: row.try_get("recording_mbid").map_err(|_| StoreError)?,
        title: row.try_get("title").map_err(|_| StoreError)?,
        duration_ms: row.try_get("duration_ms").map_err(|_| StoreError)?,
        medium_no: row.try_get("medium_no").map_err(|_| StoreError)?,
        track_no: row.try_get("track_no").map_err(|_| StoreError)?,
        release_title: row.try_get("release_title").map_err(|_| StoreError)?,
        artist_mbid: row.try_get("artist_mbid").map_err(|_| StoreError)?,
        artist_name: row.try_get("artist_name").map_err(|_| StoreError)?,
    })
}

/// Map one app-side member release row to the catalogue row.
fn catalogue_member_release_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::MembershipReleaseRow, StoreError> {
    Ok(crate::catalogue::MembershipReleaseRow {
        release_mbid: row.try_get("release_mbid").map_err(|_| StoreError)?,
    })
}

/// Map one app-side member (release, recording) pair row to the catalogue
/// row.
fn catalogue_member_pair_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::MembershipTrackPairRow, StoreError> {
    Ok(crate::catalogue::MembershipTrackPairRow {
        release_mbid: row.try_get("release_mbid").map_err(|_| StoreError)?,
        recording_mbid: row.try_get("recording_mbid").map_err(|_| StoreError)?,
    })
}

/// Map one release-detail track row (recording columns only; the release
/// context joins in [`crate::catalogue::assemble_release_detail`]).
fn catalogue_release_track_from_row(
    row: &tokio_postgres::Row,
) -> Result<crate::catalogue::ReleaseTrackDbRow, StoreError> {
    Ok(crate::catalogue::ReleaseTrackDbRow {
        recording_mbid: row.try_get("recording_mbid").map_err(|_| StoreError)?,
        title: row.try_get("title").map_err(|_| StoreError)?,
        duration_ms: row.try_get("duration_ms").map_err(|_| StoreError)?,
        medium_no: row.try_get("medium_no").map_err(|_| StoreError)?,
        track_no: row.try_get("track_no").map_err(|_| StoreError)?,
        artist_mbid: row.try_get("artist_mbid").map_err(|_| StoreError)?,
        artist_name: row.try_get("artist_name").map_err(|_| StoreError)?,
    })
}

enum ClaimOutcome {
    Count(u64),
    Expired(i64),
}

/// Shared by standalone claims and registration's transaction: keep every
/// single-use predicate and its bind order identical across both paths.
async fn claim_single_use_on(
    client: &impl PgQuery,
    candidate: SingleUseClaim<'_>,
) -> Result<ClaimOutcome, StoreError> {
    let statement = candidate.statement();
    // Unnamed via `query_typed` (TWO-434): registration finish runs these
    // claims through Hyperdrive, where a named `sN` statement can fail.
    type Param<'a> = (&'a (dyn tokio_postgres::types::ToSql + Sync), Type);
    let rows = match &candidate {
        SingleUseClaim::MagicLink { record, now } => {
            let expires = i64_of(record.expires_at).map_err(|_| StoreError)?;
            let now = i64_of(*now).map_err(|_| StoreError)?;
            let params: [Param<'_>; 5] = [
                (&record.token_hash, Type::TEXT),
                (&record.user_id, Type::TEXT),
                (&record.email, Type::TEXT),
                (&expires, Type::INT8),
                (&now, Type::INT8),
            ];
            client.query_typed(statement, &params[..]).await
        }
        SingleUseClaim::Challenge { record, now } => {
            let expires = i64_of(record.expires_at).map_err(|_| StoreError)?;
            let now = i64_of(*now).map_err(|_| StoreError)?;
            let params: [Param<'_>; 5] = [
                (&record.id, Type::TEXT),
                (&record.rp_id, Type::TEXT),
                (&record.origin, Type::TEXT),
                (&expires, Type::INT8),
                (&now, Type::INT8),
            ];
            client.query_typed(statement, &params[..]).await
        }
        SingleUseClaim::Invite { record } => {
            // The spend stamps come from `prepare_invite_redemption`;
            // a record without them was never prepared and must not
            // claim (bind would otherwise spend as user "" at 0).
            let (Some(redeemed_by), Some(redeemed_at)) =
                (record.redeemed_by.as_deref(), record.redeemed_at)
            else {
                return Err(StoreError);
            };
            let redeemed_at = i64_of(redeemed_at).map_err(|_| StoreError)?;
            let params: [Param<'_>; 3] = [
                (&record.code_hash, Type::TEXT),
                (&redeemed_by, Type::TEXT),
                (&redeemed_at, Type::INT8),
            ];
            client.query_typed(statement, &params[..]).await
        }
    }
    .map_err(|_| StoreError)?;
    if matches!(candidate, SingleUseClaim::Invite { .. }) {
        return match rows.as_slice() {
            [] => Ok(ClaimOutcome::Count(0)),
            [row] => match row.try_get("expired_id").map_err(|_| StoreError)? {
                Some(id) => Ok(ClaimOutcome::Expired(id)),
                None => Ok(ClaimOutcome::Count(1)),
            },
            _ => Err(StoreError),
        };
    }
    Ok(ClaimOutcome::Count(rows.len() as u64))
}

async fn try_observe_invite_expiry(client: &mut impl PgConnect, id: i64) {
    // Isolate the audit from both enrollment and the outward denial. Bound
    // the query server-side too, in case the client stops awaiting it.
    const AUDIT_BUDGET_MS: u64 = 1_000;
    let _ = PgStore::bounded(
        async {
            let tx = client.transaction().await.map_err(|_| StoreError)?;
            tx.set_local_statement_timeout(500)
                .await
                .map_err(|_| StoreError)?;
            tx.query_typed(
                include_str!("observe_invite_expiry.sql"),
                &[(&id, Type::INT8)],
            )
            .await
            .map_err(|_| StoreError)?;
            tx.commit().await.map_err(|_| StoreError)
        },
        AUDIT_BUDGET_MS,
    )
    .await;
}

struct InviteLookup(Option<tokio_postgres::Row>);

impl InviteLookup {
    async fn resolve(
        self,
        client: &mut impl PgConnect,
    ) -> Result<Option<InviteRecord>, StoreError> {
        let Some(row) = self.0 else { return Ok(None) };
        let mut invite = invite_from_row(&row)?;
        invite.expires_at = u64_of(row.try_get("effective_expires_at")?)?;
        let now = u64_of(row.try_get("live_now")?)?;
        invite.signup_checked_at = Some(now);
        if invite.status(now) == "expired"
            && row
                .try_get::<_, Option<i64>>("expiry_observed_at")?
                .is_none()
        {
            try_observe_invite_expiry(client, invite.id).await;
        }
        Ok(Some(invite))
    }
}

async fn invite_by_hash_on(
    client: &impl PgQuery,
    code_hash: &str,
) -> Result<InviteLookup, StoreError> {
    let statement = format!(
        "SELECT {INVITE_COLUMNS}, issuer.email AS issuer_email, invite_codes.expiry_observed_at,
                LEAST(invite_codes.expires_at, w.ends_at) AS effective_expires_at, live_now
         FROM invite_codes
         LEFT JOIN users issuer ON issuer.id = invite_codes.issued_by
         LEFT JOIN invite_windows w ON w.id = invite_codes.window_id
         CROSS JOIN (SELECT floor(extract(epoch FROM clock_timestamp()))::bigint AS live_now) tick
         WHERE invite_codes.code_hash = $1
           AND (invite_codes.kind = 'admin' OR (invite_codes.kind = 'member' AND w.starts_at <= live_now))"
    );
    let row = client
        .query_typed_opt(&statement, &[(&code_hash, Type::TEXT)])
        .await?;
    Ok(InviteLookup(row))
}

async fn insert_credential_on(
    client: &impl PgQuery,
    credential: &PasskeyCredential,
) -> Result<(), StoreError> {
    client.query_typed(
        "INSERT INTO webauthn_credentials (cred_id, user_id, public_key, sign_count, registered_at) \
         VALUES ($1, $2, $3, $4, $5)",
        &[
            (&credential.cred_id_b64url, Type::TEXT),
            (&credential.user_id, Type::TEXT),
            (&credential.public_key.as_slice(), Type::BYTEA),
            (&i64::from(credential.sign_count), Type::INT8),
            (&i64_of(credential.registered_at)?, Type::INT8),
        ],
    ).await.map_err(|_| StoreError)?;
    Ok(())
}

async fn invite_issuer_deadline_on(
    transaction: &impl PgQuery,
    invite: &InviteRecord,
) -> Result<Option<i64>, StoreError> {
    let Some(issuer) = invite.issued_by.as_deref() else {
        return Ok(None);
    };
    let params = [(
        &issuer as &(dyn tokio_postgres::types::ToSql + Sync),
        Type::TEXT,
    )];
    let Some(actor) = transaction
        .query_typed_opt(
            "SELECT role FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE",
            &params,
        )
        .await?
    else {
        return Ok(None);
    };
    if invite.kind == crate::auth::INVITE_KIND_ADMIN
        && crate::admin::is_admin_role(actor.try_get("role")?)
    {
        return Ok(Some(i64::MAX));
    }
    if invite.require_active_admin_issuer {
        return Ok(None);
    }
    let statement = format!(
        "{} FOR SHARE",
        crate::billing::subscription_live_select_statement()
    );
    let Some(row) = transaction.query_typed_opt(&statement, &params).await? else {
        return Ok(None);
    };
    Ok(crate::billing::active_paid_invite_end(
        member_invite_entitlement(&row, row.try_get("plan_id")?)?,
    ))
}

async fn complete_registration_on(
    client: &mut impl PgConnect,
    challenge: &PasskeyChallenge,
    magic: &MagicLinkRecord,
    invite: Option<&InviteRecord>,
    invite_audit: Option<&AuditEvent>,
    credential: &PasskeyCredential,
    now: u64,
) -> Result<(), StoreError> {
    if !cfg!(test) && invite.is_none() {
        return Err(StoreError);
    }
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    let owner_bootstrap = invite.is_some_and(|record| record.owner_bootstrap);
    if owner_bootstrap {
        // Serialize the no-admin predicate with every users writer, including
        // the protected operator promotion. Acquire before any row locks.
        transaction
            .query_typed("LOCK TABLE users IN SHARE ROW EXCLUSIVE MODE", &[])
            .await?;
    }
    // Reaping locks parents before cascading to proofs. Take the compatible
    // enrollment lock first, so a reaper skips us even after our proofs expire.
    let parent = transaction
        .query_typed(
            "SELECT id FROM users WHERE id = $1 FOR KEY SHARE",
            &[(&credential.user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    // `query_opt`'s rule: exactly one parent row, else the claim fails.
    if parent.len() != 1 {
        return Err(StoreError);
    }
    // Lock the issuer and live billing row before the invite. Issuance and
    // erasure also acquire the user first. A committed lapse or demotion
    // wins over a stale preflight, and state cannot change during enrollment.
    let issuer_deadline = if let Some(record) = invite.filter(|_| !owner_bootstrap) {
        Some(
            invite_issuer_deadline_on(&transaction, record)
                .await?
                .ok_or(StoreError)?,
        )
    } else {
        None
    };
    let mut claims = vec![
        SingleUseClaim::Challenge {
            record: challenge,
            now,
        },
        SingleUseClaim::MagicLink { record: magic, now },
    ];
    if let Some(record) = invite {
        claims.push(SingleUseClaim::Invite { record });
    }
    for claim in claims {
        match claim_single_use_on(&transaction, claim).await? {
            ClaimOutcome::Expired(id) => {
                // No credential or proof may survive the denial. The expiry
                // audit is independent and must not keep these locks held.
                transaction.rollback().await.map_err(|_| StoreError)?;
                try_observe_invite_expiry(client, id).await;
                return Err(StoreError);
            }
            ClaimOutcome::Count(n) if n != 1 => return Err(StoreError),
            ClaimOutcome::Count(_) => {}
        }
    }
    if let Some(record) = invite {
        let audit = invite_audit.ok_or(StoreError)?;
        let stamped = if owner_bootstrap {
            transaction.query_typed(
                "WITH promoted AS (
                   UPDATE users SET role = 'admin', invite_code_hash = i.code_hash
                   FROM invite_codes i WHERE users.id = $1 AND i.code_hash = $2
                     AND i.kind = 'admin' AND i.issued_by IS NULL
                     AND i.email = $3 AND users.email = $3 AND users.deleting_at IS NULL
                     AND users.role = 'member'
                     AND NOT EXISTS (SELECT 1 FROM users WHERE role = 'admin')
                   RETURNING users.id
                 )
                 INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details)
                 SELECT id, 'user.role_changed', TRUE, $4, $5, id,
                        '{\"old\":\"member\",\"new\":\"admin\",\"via\":\"owner-invite\"}'::jsonb
                 FROM promoted RETURNING subject_user_id",
                &[
                    (&credential.user_id, Type::TEXT),
                    (&record.code_hash, Type::TEXT),
                    (&magic.email, Type::TEXT),
                    (&audit.source_ip, Type::TEXT),
                    (&i64_of(audit.at)?, Type::INT8),
                ],
            ).await?
        } else {
            // Recheck the issuer and its deadline with the invite and window locked.
            transaction
            .query_typed(
                "UPDATE users SET invited_by = i.issued_by, invite_code_hash = i.code_hash
                 FROM invite_codes i WHERE users.id = $1 AND i.code_hash = $2
                   AND i.issued_by = $3 AND $4 > floor(extract(epoch FROM clock_timestamp()))::bigint
                 RETURNING users.id",
                &[
                    (&credential.user_id, Type::TEXT),
                    (&record.code_hash, Type::TEXT),
                    (&record.issued_by, Type::TEXT),
                    (&issuer_deadline, Type::INT8),
                ],
            )
            .await?
        };
        if stamped.len() != 1 {
            return Err(StoreError);
        }
        transaction
            .query_typed(
                "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
                 SELECT $1, $2, $3, $4, CASE WHEN kind = 'member' THEN redeemed_at ELSE $5 END, $6, $7::jsonb \
                 FROM invite_codes WHERE code_hash = $8",
                &[
                    (&audit.user_id, Type::TEXT),
                    (&audit.action, Type::TEXT),
                    (&audit.ok, Type::BOOL),
                    (&audit.source_ip, Type::TEXT),
                    (&i64_of(audit.at)?, Type::INT8),
                    (&audit.subject_user_id, Type::TEXT),
                    (&audit.details, Type::TEXT),
                    (&record.code_hash, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
    }
    insert_credential_on(&transaction, credential).await?;
    // Any earlier error or deadline drops the transaction and rolls back
    // every claim before another request can observe a partial enrollment.
    transaction.commit().await.map_err(|_| StoreError)
}

async fn reap_unverified_users_on(
    client: &mut impl PgConnect,
    now: u64,
    ttl_secs: u64,
    protected_user_id: Option<&str>,
) -> Result<(), StoreError> {
    let cutoff = i64_of(now.saturating_sub(ttl_secs))?;
    let now = i64_of(now)?;
    let transaction = client.read_committed().await.map_err(|_| StoreError)?;
    // Signup-path statements run unnamed via `query_typed` (TWO-434, same
    // Hyperdrive reason as the mint path): no `sN` prepared statement can
    // collide on, or go missing from, a pooled backend between round-trips.
    let candidates = transaction
        .query_typed(
            &handlers::lock_unverified_users_sql(),
            &[
                (&cutoff, Type::INT8),
                (&protected_user_id, Type::TEXT),
                (&now, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    let ids = candidates
        .iter()
        .map(|row| row.try_get::<_, String>("id").map_err(|_| StoreError))
        .collect::<Result<Vec<_>, _>>()?;
    #[cfg(all(test, not(target_arch = "wasm32")))]
    reaper_selection_pause().await;
    if !ids.is_empty() {
        // Enrollment may commit between the selection snapshot and its parent
        // lock. A second READ COMMITTED statement sees that credential before
        // deleting; holding the parent locks prevents a new enrollment racing it.
        transaction
            .query_typed(
                &handlers::reap_unverified_users_sql(),
                &[
                    (&cutoff, Type::INT8),
                    (&protected_user_id, Type::TEXT),
                    (&now, Type::INT8),
                    (&ids, Type::TEXT_ARRAY),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
    }
    transaction.commit().await.map_err(|_| StoreError)
}

async fn prune_expired_challenges_on(client: &impl PgQuery, now: u64) -> Result<(), StoreError> {
    // Enrollment may hold a challenge while waiting on a later claim. Do not
    // stall unrelated auth starts once it expires; a later prune retries it.
    client
        .query_typed(
            "DELETE FROM auth_challenges WHERE id IN (\
             SELECT id FROM auth_challenges WHERE expires_at <= $1 \
             FOR UPDATE SKIP LOCKED)",
            &[(&i64_of(now)?, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?;
    Ok(())
}

/// Admin role write (migration 0028): serialize every admin write,
/// re-read the actor's role locked, lock the subject row, then the
/// UPDATE and its extended audit row commit together or not at all.
/// The subject lock is what makes the audited old value the value
/// actually replaced: a concurrent writer either committed before the
/// lock (and the locked read sees its value) or waits behind it.
///
/// The actor re-check closes the guard race: the handler's fresh role
/// read happened outside this transaction, so two admins could pass
/// the guard concurrently and demote each other to zero admins. The
/// shared `admin_writes` advisory lock runs admin writes one at a
/// time in a fixed lock order (serialization, then actor row, then
/// subject row — settings writes take their per-key lock last), so
/// opposing demotions cannot deadlock: the first commits, and the
/// second then re-reads its actor role as `member` and applies
/// nothing. The actor row lock additionally fences against any other
/// writer of the actor's role until commit. A missing subject writes
/// and audits nothing, and so does a subject scheduled for deletion:
/// ADR 0002 rule 3 fences every writer once `deleting_at` is set, and
/// a role granted here would stay effective (the admin guard reads
/// the role fresh per request) until erasure.
async fn admin_set_user_role_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    subject_user_id: &str,
    new_role: &str,
    source_ip: &str,
    now: u64,
) -> Result<AdminWriteOutcome, StoreError> {
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "SELECT pg_advisory_xact_lock(hashtext('admin_writes'))",
            &[],
        )
        .await
        .map_err(|_| StoreError)?;
    let actor = transaction
        .query_typed(
            "SELECT role FROM users WHERE id = $1 FOR UPDATE",
            &[(&actor_user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if actor.len() > 1 {
        return Err(StoreError);
    }
    let actor_role: Option<String> = actor
        .first()
        .map(|row| row.try_get::<_, String>("role").map_err(|_| StoreError))
        .transpose()?;
    if !crate::admin::is_admin_role(actor_role.as_deref()) {
        return Ok(AdminWriteOutcome::ActorNotAdmin);
    }
    let locked = transaction
        .query_typed(
            "SELECT role, deleting_at IS NOT NULL AS deleting \
             FROM users WHERE id = $1 FOR UPDATE",
            &[(&subject_user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if locked.len() > 1 {
        return Err(StoreError);
    }
    let Some(previous) = locked
        .first()
        .map(|row| row.try_get::<_, String>("role").map_err(|_| StoreError))
        .transpose()?
    else {
        return Ok(AdminWriteOutcome::SubjectMissing);
    };
    // The fence is read under the subject row lock, so a deletion
    // scheduled concurrently either committed first (and is seen
    // here) or waits behind this transaction.
    if locked[0]
        .try_get::<_, bool>("deleting")
        .map_err(|_| StoreError)?
    {
        return Ok(AdminWriteOutcome::AccountDeleting);
    }
    transaction
        .query_typed(
            "UPDATE users SET role = $2 WHERE id = $1",
            &[(&subject_user_id, Type::TEXT), (&new_role, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
             VALUES ($1, $2, TRUE, $3, $4, $5, jsonb_build_object('old', $6, 'new', $7))",
            &[
                (&actor_user_id, Type::TEXT),
                (&crate::admin::ROLE_CHANGED_AUDIT_ACTION, Type::TEXT),
                (
                    &crate::vault::sanitize_source_ip(Some(source_ip)),
                    Type::TEXT,
                ),
                (&i64_of(now)?, Type::INT8),
                (&subject_user_id, Type::TEXT),
                (&previous, Type::TEXT),
                (&new_role, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    transaction.commit().await.map_err(|_| StoreError)?;
    Ok(AdminWriteOutcome::Applied(Some(previous)))
}

/// Admin settings write (migration 0028): one transaction, like the
/// role write, under the same fixed lock order — the shared
/// `admin_writes` serialization lock first (so a demotion committed
/// before this write holds the lock is visible to the actor re-check,
/// and any later demotion queues behind this commit), then the actor
/// row, then the per-key advisory lock. That per-key lock serializes
/// writers of the same key — including concurrent first writes of an
/// absent key, where there is no row for `FOR UPDATE` to serialize
/// on — so the subsequent locked read returns the value this write
/// actually replaces (including a just-committed one) for the audit
/// row and the response. An actor demoted before the re-check writes
/// and audits nothing.
async fn admin_set_app_setting_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    key: &str,
    new_value: &str,
    source_ip: &str,
    now: u64,
) -> Result<AdminWriteOutcome, StoreError> {
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "SELECT pg_advisory_xact_lock(hashtext('admin_writes'))",
            &[],
        )
        .await
        .map_err(|_| StoreError)?;
    let actor = transaction
        .query_typed(
            "SELECT role FROM users WHERE id = $1 FOR UPDATE",
            &[(&actor_user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if actor.len() > 1 {
        return Err(StoreError);
    }
    let actor_role: Option<String> = actor
        .first()
        .map(|row| row.try_get::<_, String>("role").map_err(|_| StoreError))
        .transpose()?;
    if !crate::admin::is_admin_role(actor_role.as_deref()) {
        return Ok(AdminWriteOutcome::ActorNotAdmin);
    }
    transaction
        .query_typed(
            "SELECT pg_advisory_xact_lock(hashtext('app_settings:' || $1))",
            &[(&key, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let locked = transaction
        .query_typed(
            "SELECT value FROM app_settings WHERE key = $1 FOR UPDATE",
            &[(&key, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if locked.len() > 1 {
        return Err(StoreError);
    }
    let previous: Option<String> = locked
        .first()
        .map(|row| row.try_get::<_, String>("value").map_err(|_| StoreError))
        .transpose()?;
    transaction
        .query_typed(
            "INSERT INTO app_settings (key, value, updated_at, updated_by) VALUES ($1, $2, $3, $4) \
             ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, \
               updated_at = EXCLUDED.updated_at, updated_by = EXCLUDED.updated_by",
            &[
                (&key, Type::TEXT),
                (&new_value, Type::TEXT),
                (&i64_of(now)?, Type::INT8),
                (&actor_user_id, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
             VALUES ($1, $2, TRUE, $3, $4, NULL, jsonb_build_object('key', $5, 'old', $6, 'new', $7))",
            &[
                (&actor_user_id, Type::TEXT),
                (&crate::admin::SETTINGS_CHANGED_AUDIT_ACTION, Type::TEXT),
                (
                    &crate::vault::sanitize_source_ip(Some(source_ip)),
                    Type::TEXT,
                ),
                (&i64_of(now)?, Type::INT8),
                (&key, Type::TEXT),
                (&previous, Type::TEXT),
                (&new_value, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    transaction.commit().await.map_err(|_| StoreError)?;
    Ok(AdminWriteOutcome::Applied(previous))
}

/// Read one stored admin job row (migration 0034) from a locked SELECT:
/// `None` for unknown ids and pipeline rows (the readers fence on
/// `source = 'admin'`, so the pipeline ledger never leaks through).
/// `file_count`/`segment_count` are INTEGER columns, so they decode as
/// `i32` — tokio-postgres rejects an INT4 column for `i64`, even on
/// NULL, which would fail every accepted-job read closed.
fn stored_admin_ingest_job_from(
    row: &tokio_postgres::Row,
    has_original: bool,
) -> Result<StoredAdminIngestJob, StoreError> {
    let file_count: Option<i64> = row
        .try_get::<_, Option<i32>>("file_count")
        .map_err(|_| StoreError)?
        .map(i64::from);
    let segment_count: Option<i64> = row
        .try_get::<_, Option<i32>>("segment_count")
        .map_err(|_| StoreError)?
        .map(i64::from);
    Ok(StoredAdminIngestJob {
        job_id: row.try_get("id").map_err(|_| StoreError)?,
        db_status: row.try_get("status").map_err(|_| StoreError)?,
        accepted_at: u64_of(row.try_get("accepted_at").map_err(|_| StoreError)?)?,
        nzb_bytes: u64_of(row.try_get("nzb_bytes").map_err(|_| StoreError)?)?,
        file_count: file_count.map(u64_of).transpose()?,
        segment_count: segment_count.map(u64_of).transpose()?,
        failure_reason: row.try_get("failure_reason").map_err(|_| StoreError)?,
        has_original,
        uploader_user_id: row.try_get("user_id").map_err(|_| StoreError)?,
    })
}

/// Admin ingest upload (migration 0034): one transaction, like the role
/// and settings writes, under the same fixed lock order — the shared
/// `admin_writes` serialization lock first (so a demotion committed
/// before this upload holds the lock is visible to the actor re-check,
/// and concurrent same-content uploads serialize instead of racing),
/// then the actor row. The content-derived id converges duplicates:
/// the locked re-select finds the pre-existing row, so the replay
/// writes nothing new except its own audit row; only the first attempt
/// inserts the job, the original and the accepted audit shape.
async fn admin_ingest_upload_on(
    client: &mut impl PgConnect,
    attempt: &AdminIngestAttempt,
) -> Result<AdminIngestUploadOutcome, StoreError> {
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "SELECT pg_advisory_xact_lock(hashtext('admin_writes'))",
            &[],
        )
        .await
        .map_err(|_| StoreError)?;
    // The actor row locks here so a deletion scheduled concurrently
    // either committed first (and is seen below) or waits behind this
    // transaction. ADR 0002 rule 3 fences every writer of user-owned
    // state: the upload's job/original rows carry the actor's id under
    // an ON DELETE RESTRICT FK, so a deleting actor is refused like any
    // other fenced writer (typed 409, nothing written or audited),
    // exactly like the role write fences its deleting subject.
    let actor = transaction
        .query_typed(
            "SELECT role, deleting_at IS NOT NULL AS deleting FROM users WHERE id = $1 FOR UPDATE",
            &[(&attempt.actor_user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if actor.len() > 1 {
        return Err(StoreError);
    }
    let actor_role: Option<String> = actor
        .first()
        .map(|row| row.try_get::<_, String>("role").map_err(|_| StoreError))
        .transpose()?;
    if !crate::admin::is_admin_role(actor_role.as_deref()) {
        return Ok(AdminIngestUploadOutcome::ActorNotAdmin);
    }
    if actor
        .first()
        .map(|row| row.try_get::<_, bool>("deleting"))
        .transpose()
        .map_err(|_| StoreError)?
        .unwrap_or(false)
    {
        return Ok(AdminIngestUploadOutcome::AccountDeleting);
    }
    let existing = transaction
        .query_typed(
            "SELECT id, status, accepted_at, nzb_bytes, file_count, segment_count, \
             failure_reason, user_id FROM ingest_jobs WHERE id = $1 AND source = 'admin'",
            &[(&attempt.job_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if existing.len() > 1 {
        return Err(StoreError);
    }
    // The audit outcome for this attempt: fresh acceptances and
    // rejections name themselves, replays converge. A duplicate of a
    // rejected upload re-attaches the stored reason below.
    let outcome: &str = match (&attempt.failure, existing.first()) {
        (None, None) => "accepted",
        (Some(_), None) => "rejected",
        (_, Some(_)) => "duplicate",
    };
    if let Some(row) = existing.first() {
        let has_original = transaction
            .query_typed(
                "SELECT 1 FROM ingest_originals WHERE job_id = $1",
                &[(&attempt.job_id, Type::TEXT)],
            )
            .await
            .map_err(|_| StoreError)?;
        let job = stored_admin_ingest_job_from(row, !has_original.is_empty())?;
        let reason_code = job.failure_reason.as_deref();
        if let Some(reason) = reason_code {
            transaction
                .query_typed(
                    "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
                     VALUES ($1, $2, TRUE, $3, $4, NULL, jsonb_build_object('job_id', $5, 'outcome', $6, 'reason_code', $7))",
                    &[
                        (&attempt.actor_user_id, Type::TEXT),
                        (
                            &crate::admin_ingest::INGEST_UPLOAD_AUDIT_ACTION,
                            Type::TEXT,
                        ),
                        (
                            &crate::vault::sanitize_source_ip(Some(&attempt.source_ip)),
                            Type::TEXT,
                        ),
                        (&i64_of(attempt.now)?, Type::INT8),
                        (&attempt.job_id, Type::TEXT),
                        (&outcome, Type::TEXT),
                        (&reason, Type::TEXT),
                    ],
                )
                .await
                .map_err(|_| StoreError)?;
        } else {
            transaction
                .query_typed(
                    "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
                     VALUES ($1, $2, TRUE, $3, $4, NULL, jsonb_build_object('job_id', $5, 'outcome', $6))",
                    &[
                        (&attempt.actor_user_id, Type::TEXT),
                        (
                            &crate::admin_ingest::INGEST_UPLOAD_AUDIT_ACTION,
                            Type::TEXT,
                        ),
                        (
                            &crate::vault::sanitize_source_ip(Some(&attempt.source_ip)),
                            Type::TEXT,
                        ),
                        (&i64_of(attempt.now)?, Type::INT8),
                        (&attempt.job_id, Type::TEXT),
                        (&outcome, Type::TEXT),
                    ],
                )
                .await
                .map_err(|_| StoreError)?;
        }
        transaction.commit().await.map_err(|_| StoreError)?;
        return Ok(AdminIngestUploadOutcome::Stored {
            job,
            deduplicated: true,
        });
    }
    let db_status = if attempt.failure.is_some() {
        "failed"
    } else {
        "queued"
    };
    // INTEGER columns bind `i32` (like every other INTEGER write in
    // this file, e.g. the KEK version below): an `i64` param against an
    // INTEGER column depends on assignment-cast tolerance the reads
    // above already refuse, so both sides speak the column width.
    let file_count = attempt
        .file_count
        .map(|v| i32::try_from(v).map_err(|_| StoreError))
        .transpose()?;
    let segment_count = attempt
        .segment_count
        .map(|v| i32::try_from(v).map_err(|_| StoreError))
        .transpose()?;
    let failure_reason = attempt.failure.map(|reason| reason.as_str().to_string());
    transaction
        .query_typed(
            "INSERT INTO ingest_jobs (id, user_id, idempotency_key, accepted_at, status, \
             source, content_sha256, nzb_bytes, file_count, segment_count, failure_reason) \
             VALUES ($1, $2, $3, $4, $5, 'admin', $6, $7, $8, $9, $10)",
            &[
                (&attempt.job_id, Type::TEXT),
                (&attempt.actor_user_id, Type::TEXT),
                (&attempt.idempotency_key, Type::TEXT),
                (&i64_of(attempt.now)?, Type::INT8),
                (&db_status, Type::TEXT),
                (&attempt.content_sha256_hex, Type::TEXT),
                (&i64_of(attempt.nzb_bytes)?, Type::INT8),
                (&file_count, Type::INT4),
                (&segment_count, Type::INT4),
                (&failure_reason, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    if let Some(envelope) = &attempt.original {
        transaction
            .query_typed(
                "INSERT INTO ingest_originals (job_id, content_sha256, nzb_bytes, \
                 nzb_ref_encrypted, nzb_ref_envelope_version, nzb_ref_kek_version, \
                 nzb_ref_dek_wrapped_nonce, nzb_ref_dek_wrapped, nzb_ref_payload_nonce, \
                 nzb_ref_payload_format, created_at) \
                 VALUES ($1, $2, $3, $4, 2, $5, $6, $7, $8, 1, $9)",
                &[
                    (&attempt.job_id, Type::TEXT),
                    (&attempt.content_sha256_hex, Type::TEXT),
                    (&i64_of(attempt.nzb_bytes)?, Type::INT8),
                    (&envelope.ciphertext.as_slice(), Type::BYTEA),
                    (
                        &i32::try_from(attempt.kek_version).map_err(|_| StoreError)?,
                        Type::INT4,
                    ),
                    (&envelope.dek_wrapped_nonce.as_slice(), Type::BYTEA),
                    (&envelope.dek_wrapped.as_slice(), Type::BYTEA),
                    (&envelope.payload_nonce.as_slice(), Type::BYTEA),
                    (&i64_of(attempt.now)?, Type::INT8),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
    }
    if let Some(reason) = failure_reason.as_deref() {
        transaction
            .query_typed(
                "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
                 VALUES ($1, $2, TRUE, $3, $4, NULL, jsonb_build_object('job_id', $5, 'outcome', $6, 'reason_code', $7))",
                &[
                    (&attempt.actor_user_id, Type::TEXT),
                    (
                        &crate::admin_ingest::INGEST_UPLOAD_AUDIT_ACTION,
                        Type::TEXT,
                    ),
                    (
                        &crate::vault::sanitize_source_ip(Some(&attempt.source_ip)),
                        Type::TEXT,
                    ),
                    (&i64_of(attempt.now)?, Type::INT8),
                    (&attempt.job_id, Type::TEXT),
                    (&outcome, Type::TEXT),
                    (&reason, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
    } else {
        transaction
            .query_typed(
                "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
                 VALUES ($1, $2, TRUE, $3, $4, NULL, jsonb_build_object('job_id', $5, 'outcome', $6))",
                &[
                    (&attempt.actor_user_id, Type::TEXT),
                    (
                        &crate::admin_ingest::INGEST_UPLOAD_AUDIT_ACTION,
                        Type::TEXT,
                    ),
                    (
                        &crate::vault::sanitize_source_ip(Some(&attempt.source_ip)),
                        Type::TEXT,
                    ),
                    (&i64_of(attempt.now)?, Type::INT8),
                    (&attempt.job_id, Type::TEXT),
                    (&outcome, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
    }
    let stored = transaction
        .query_typed(
            "SELECT id, status, accepted_at, nzb_bytes, file_count, segment_count, \
             failure_reason, user_id FROM ingest_jobs WHERE id = $1 AND source = 'admin'",
            &[(&attempt.job_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if stored.len() != 1 {
        return Err(StoreError);
    }
    let job = stored_admin_ingest_job_from(&stored[0], attempt.original.is_some())?;
    transaction.commit().await.map_err(|_| StoreError)?;
    Ok(AdminIngestUploadOutcome::Stored {
        job,
        deduplicated: false,
    })
}

/// Store-level admin ingest delete (migration 0034, no route serves
/// it): the original goes first, then the job, under the actor
/// re-check — the `RESTRICT` order. A second delete of the same id
/// reports `Missing`; a re-upload afterwards lands a fresh row. No
/// audit row: deletion writes no new observable state.
async fn admin_ingest_delete_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    job_id: &str,
) -> Result<AdminIngestDeleteOutcome, StoreError> {
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "SELECT pg_advisory_xact_lock(hashtext('admin_writes'))",
            &[],
        )
        .await
        .map_err(|_| StoreError)?;
    let actor = transaction
        .query_typed(
            "SELECT role FROM users WHERE id = $1 FOR UPDATE",
            &[(&actor_user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if actor.len() > 1 {
        return Err(StoreError);
    }
    let actor_role: Option<String> = actor
        .first()
        .map(|row| row.try_get::<_, String>("role").map_err(|_| StoreError))
        .transpose()?;
    if !crate::admin::is_admin_role(actor_role.as_deref()) {
        return Ok(AdminIngestDeleteOutcome::ActorNotAdmin);
    }
    transaction
        .query_typed(
            "DELETE FROM ingest_originals WHERE job_id IN \
             (SELECT id FROM ingest_jobs WHERE id = $1 AND source = 'admin')",
            &[(&job_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    // `RETURNING id`: a DELETE without RETURNING yields no result
    // rows, so the emptiness check below would always report Missing
    // even when the transaction just removed the job.
    let deleted = transaction
        .query_typed(
            "DELETE FROM ingest_jobs WHERE id = $1 AND source = 'admin' RETURNING id",
            &[(&job_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if deleted.len() > 1 {
        return Err(StoreError);
    }
    transaction.commit().await.map_err(|_| StoreError)?;
    if deleted.is_empty() {
        return Ok(AdminIngestDeleteOutcome::Missing);
    }
    Ok(AdminIngestDeleteOutcome::Deleted)
}
/// Re-read the actor's role under the admin-write serialization lock;
/// shared first step of every admin write transaction. The actor row
/// lock fences against any other writer of the actor's role until
/// commit (see `admin_set_user_role_on` for the full lock order).
async fn admin_actor_locked(
    transaction: &impl PgQuery,
    actor_user_id: &str,
) -> Result<bool, StoreError> {
    transaction
        .query_typed(
            "SELECT pg_advisory_xact_lock(hashtext('admin_writes'))",
            &[],
        )
        .await
        .map_err(|_| StoreError)?;
    let actor = transaction
        .query_typed(
            "SELECT role FROM users WHERE id = $1 FOR UPDATE",
            &[(&actor_user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if actor.len() > 1 {
        return Err(StoreError);
    }
    let actor_role: Option<String> = actor
        .first()
        .map(|row| row.try_get::<_, String>("role").map_err(|_| StoreError))
        .transpose()?;
    Ok(crate::admin::is_admin_role(actor_role.as_deref()))
}

/// Admin invite issue (migration 0033): the INSERT and its
/// `invite.issued` audit row commit together under the shared
/// admin-write locks. The audit row references the invite by the
/// returned row id only — code plaintext and hash never appear in it.
async fn admin_issue_invite_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    record: &InviteRecord,
    source_ip: &str,
    now: u64,
) -> Result<AdminInviteIssueOutcome, StoreError> {
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    if !admin_actor_locked(&transaction, actor_user_id).await? {
        return Ok(AdminInviteIssueOutcome::ActorNotAdmin);
    }
    let rows = transaction
        .query_typed(
            "INSERT INTO invite_codes (code_hash, used, created_at, issued_by, kind, email, expires_at) \
             VALUES ($1, FALSE, $2, $3, $4, $5, $6) RETURNING id",
            &[
                (&record.code_hash, Type::TEXT),
                (&i64_of(record.created_at)?, Type::INT8),
                (&actor_user_id, Type::TEXT),
                (&record.kind, Type::TEXT),
                (&record.email, Type::TEXT),
                (&i64_of(record.expires_at)?, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    if rows.len() != 1 {
        return Err(StoreError);
    }
    let invite_id: i64 = rows[0].try_get("id").map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
             VALUES ($1, $2, TRUE, $3, $4, NULL, \
               jsonb_build_object('invite_id', $5, 'kind', $6, 'email_bound', $7, 'expires_at', $8))",
            &[
                (&actor_user_id, Type::TEXT),
                (&crate::auth::INVITE_ISSUED_AUDIT_ACTION, Type::TEXT),
                (
                    &crate::vault::sanitize_source_ip(Some(source_ip)),
                    Type::TEXT,
                ),
                (&i64_of(now)?, Type::INT8),
                (&invite_id, Type::INT8),
                (&record.kind, Type::TEXT),
                (&record.email.is_some(), Type::BOOL),
                (&i64_of(record.expires_at)?, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    transaction.commit().await.map_err(|_| StoreError)?;
    Ok(AdminInviteIssueOutcome::Issued(invite_id))
}

/// Commit the whole batch under the same role lock as single issuance.
async fn admin_issue_invite_batch_on(
    client: &mut impl PgConnect,
    actor: &str,
    hashes: &[String],
    source_ip: &str,
    now: u64,
    expires_at: u64,
) -> Result<handlers::AdminInviteBatchOutcome, StoreError> {
    use handlers::AdminInviteBatchOutcome as Outcome;
    if !(1..=handlers::ADMIN_INVITE_BATCH_MAX).contains(&hashes.len()) {
        return Err(StoreError);
    }
    let transaction = client.transaction().await?;
    if !admin_actor_locked(&transaction, actor).await? {
        return Ok(Outcome::ActorNotAdmin);
    }
    // The guard already holds the actor row lock; deletion cannot mark it before commit.
    let actor_row = transaction
        .query_typed_one(
            "SELECT deleting_at IS NOT NULL FROM users WHERE id = $1",
            &[(&actor, Type::TEXT)],
        )
        .await?;
    if actor_row.try_get::<_, bool>(0)? {
        return Ok(Outcome::AccountDeleting);
    }
    let row = transaction
        .query_typed_one(
            "WITH issued AS (
                 INSERT INTO invite_codes (code_hash, used, created_at, issued_by, kind, expires_at)
                 SELECT hash, FALSE, $2, $3, $4, $5 FROM unnest($1::text[]) AS t(hash) RETURNING id
             ), audited AS (
                 INSERT INTO audit_log (user_id, action, ok, source_ip, at, details)
                 SELECT $3, $6, TRUE, $7, $2, jsonb_build_object('invite_id', id) FROM issued RETURNING 1
             ) SELECT count(*) FROM audited",
            &[
                (&hashes, Type::TEXT_ARRAY),
                (&i64_of(now)?, Type::INT8),
                (&actor, Type::TEXT),
                (&crate::auth::INVITE_KIND_ADMIN, Type::TEXT),
                (&i64_of(expires_at)?, Type::INT8),
                (&crate::auth::INVITE_ISSUED_AUDIT_ACTION, Type::TEXT),
                (
                    &crate::vault::sanitize_source_ip(Some(source_ip)),
                    Type::TEXT,
                ),
            ],
        )
        .await?;
    if row.try_get::<_, i64>(0)? != hashes.len() as i64 {
        return Err(StoreError);
    }
    transaction.commit().await?;
    Ok(Outcome::Issued)
}

impl From<tokio_postgres::Error> for StoreError {
    fn from(_: tokio_postgres::Error) -> Self {
        StoreError
    }
}

// NULL coverage is unknown. Count the union, not the sum of invoice spans.
const MEMBER_PAID_SECONDS_SQL: &str =
    "(SELECT COALESCE(sum(extract(epoch FROM upper(span) - lower(span))), 0)
    FROM unnest((SELECT range_agg(covered_periods) FROM paid_invoice_history
      WHERE user_id = $1 AND amount_cents > 0 AND paid_at <= statement_timestamp())) AS span)";
const MEMBER_PAID_MONTH_SECONDS: i64 = 30 * 86_400;

fn member_invite_setting(
    row: &tokio_postgres::Row,
    key: crate::admin::SettingKey,
) -> Result<i64, StoreError> {
    key.resolve(row.try_get(key.as_str())?)
        .map(i64::from)
        .ok_or(StoreError)
}

fn member_invite_entitlement<'a>(
    row: &'a tokio_postgres::Row,
    plan_id: &'a str,
) -> Result<crate::billing::SubscriptionView<'a>, StoreError> {
    Ok(crate::billing::SubscriptionView {
        plan_id,
        status: row.try_get("status")?,
        cancel_at_period_end: row.try_get("cancel_at_period_end")?,
        paid_through_at_unix: row.try_get("paid_through_at_unix")?,
        grace_until_unix: row.try_get("grace_until_unix")?,
        current_period_end_unix: None,
    })
}

async fn member_invite_summary_on(
    client: &impl PgQuery,
    issuer: &str,
) -> Result<Option<handlers::MemberInviteSummary>, StoreError> {
    use crate::admin::SettingKey;
    use handlers::{MemberInviteOpenWindow, MemberInviteSummary, MemberInviteWindowBounds};
    let live = crate::billing::subscription_live_select_statement();
    // A single statement supplies both the MVCC snapshot and clock. Do not
    // take issuance locks or call any invite lookup that can audit expiry.
    let sql = format!("WITH instant AS (SELECT floor(extract(epoch FROM statement_timestamp()))::bigint AS now),
        entitlement AS ({live})
        SELECT instant.now, e.*, w.starts_at AS open_start, w.ends_at AS open_end,
          n.starts_at AS next_start, n.ends_at AS next_end,
          (SELECT value FROM app_settings WHERE key = 'invite_member_min_paid_months') AS invite_member_min_paid_months,
          (SELECT value FROM app_settings WHERE key = 'invite_member_per_window') AS invite_member_per_window,
          u.invite_issuance_restricted_at IS NULL AS unrestricted,
          floor({MEMBER_PAID_SECONDS_SQL})::bigint AS paid_seconds,
          (SELECT count(*) FROM invite_codes WHERE window_id = w.id AND issued_by = $1) AS used
        FROM instant LEFT JOIN entitlement e ON TRUE
        LEFT JOIN invite_windows w ON int8range(w.starts_at, w.ends_at, '[)') @> instant.now
        LEFT JOIN LATERAL (
          SELECT starts_at, ends_at FROM invite_windows
          WHERE starts_at > instant.now AND ends_at > starts_at ORDER BY starts_at LIMIT 1
        ) n ON TRUE
        JOIN users u ON u.id = $1 AND u.deleting_at IS NULL");
    let Some(row) = client
        .query_typed_opt(&sql, &[(&issuer, Type::TEXT)])
        .await?
    else {
        return Ok(None);
    };
    let required_paid_seconds = member_invite_setting(&row, SettingKey::InviteMemberMinPaidMonths)?
        * MEMBER_PAID_MONTH_SECONDS;
    let per_window_limit = member_invite_setting(&row, SettingKey::InviteMemberPerWindow)?;
    let paid_seconds = row.try_get("paid_seconds")?;
    let view = row
        .try_get::<_, Option<&str>>("plan_id")?
        .map(|plan_id| member_invite_entitlement(&row, plan_id))
        .transpose()?;
    let now: i64 = row.try_get("now")?;
    let entitled = view
        .and_then(crate::billing::active_paid_invite_end)
        .is_some_and(|end| now < end);
    let bounds = |start, end| -> Result<_, StoreError> {
        Ok(match row.try_get(start)? {
            Some(starts_at) => Some(MemberInviteWindowBounds {
                starts_at,
                ends_at: row.try_get(end)?,
            }),
            None => None,
        })
    };
    let used: i64 = row.try_get("used")?;
    Ok(Some(MemberInviteSummary {
        paid_seconds,
        required_paid_seconds,
        entitled,
        eligible: entitled
            && row.try_get::<_, bool>("unrestricted")?
            && paid_seconds >= required_paid_seconds,
        per_window_limit,
        open_window: bounds("open_start", "open_end")?.map(|bounds| MemberInviteOpenWindow {
            bounds,
            used,
            remaining: (per_window_limit - used).max(0),
        }),
        next_window: bounds("next_start", "next_end")?,
    }))
}

async fn member_invite_history_on(
    client: &impl PgQuery,
    issuer: &str,
    before: Option<i64>,
) -> Result<Option<handlers::MemberInviteHistory>, StoreError> {
    use handlers::{MemberInviteHistory, MemberInviteHistoryEntry};
    const PAGE_SIZE: usize = 50;
    // One statement fences deletion; a NULL invite distinguishes an empty page.
    let rows = client
        .query_typed(
            "SELECT page.id, page.created_at, LEAST(page.expires_at, w.ends_at) AS expires_at,
                    page.redeemed, page.revoked, floor(extract(epoch FROM now()))::bigint AS now
             FROM users u LEFT JOIN LATERAL (
                 SELECT i.id, i.created_at, i.expires_at, i.window_id,
                        (i.used OR i.redeemed_at IS NOT NULL) AS redeemed,
                        (i.revoked_at IS NOT NULL) AS revoked
                 FROM invite_codes i
                 WHERE i.issued_by = u.id AND i.kind = 'member' AND ($2 IS NULL OR i.id < $2)
                 ORDER BY i.id DESC LIMIT $3
             ) page ON TRUE
             LEFT JOIN invite_windows w ON w.id = page.window_id
             WHERE u.id = $1 AND u.deleting_at IS NULL
             ORDER BY page.id DESC",
            &[
                (&issuer, Type::TEXT),
                (&before, Type::INT8),
                (&((PAGE_SIZE + 1) as i64), Type::INT8),
            ],
        )
        .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    let mut invites = Vec::with_capacity(rows.len().min(PAGE_SIZE));
    for row in rows.iter().take(PAGE_SIZE) {
        let Some(id) = row.try_get("id")? else { break };
        let expires_at = u64_of(row.try_get("expires_at")?)?;
        invites.push(MemberInviteHistoryEntry {
            id,
            created_at: u64_of(row.try_get("created_at")?)?,
            expires_at,
            status: crate::auth::InviteStatus::at(
                u64_of(row.try_get("now")?)?,
                expires_at,
                row.try_get("redeemed")?,
                row.try_get("revoked")?,
            ),
        });
    }
    let next_cursor = (rows.len() > PAGE_SIZE).then(|| invites[PAGE_SIZE - 1].id.to_string());
    Ok(Some(MemberInviteHistory {
        invites,
        next_cursor,
    }))
}

async fn member_issue_invite_on(
    client: &mut impl PgConnect,
    issuer: &str,
    code_hash: &str,
    source_ip: &str,
) -> Result<MemberInviteIssueOutcome, StoreError> {
    use crate::admin::SettingKey;
    use MemberInviteIssueOutcome as Outcome;
    let tx = client.read_committed().await?;
    tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS).await?;
    // Serialize spending and fence erasure without blocking FK checks.
    let issuer_lock = "SELECT invite_issuance_restricted_at FROM users
        WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE";
    use tokio_postgres::types::ToSql;
    let member: [(&(dyn ToSql + Sync), Type); 1] = [(&issuer, Type::TEXT)];
    let Some(actor) = tx.query_typed_opt(issuer_lock, &member).await? else {
        return Ok(Outcome::AccountDeleting);
    };
    if actor.try_get::<_, Option<i64>>(0)?.is_some() {
        return Ok(Outcome::Restricted);
    }
    // Shared locks fence early close and billing updates without serializing issuers.
    let live = crate::billing::subscription_live_select_statement();
    let sql = format!("WITH open_window AS (
          SELECT id, starts_at, ends_at FROM invite_windows
          WHERE int8range(starts_at, ends_at, '[)') @> floor(extract(epoch FROM statement_timestamp()))::bigint FOR SHARE
        ), entitlement AS ({live} FOR SHARE)
        SELECT w.*, e.*, floor(extract(epoch FROM clock_timestamp()))::bigint AS now,
          (SELECT value FROM app_settings WHERE key = 'invite_member_min_paid_months' FOR SHARE) AS invite_member_min_paid_months,
          (SELECT value FROM app_settings WHERE key = 'invite_member_per_window' FOR SHARE) AS invite_member_per_window,
          (SELECT value FROM app_settings WHERE key = 'invite_default_expiry_days' FOR SHARE) AS invite_default_expiry_days
        FROM entitlement e LEFT JOIN open_window w ON TRUE");
    let Some(gate) = tx.query_typed_opt(&sql, &member).await? else {
        return Ok(Outcome::Ineligible);
    };
    let view = member_invite_entitlement(&gate, gate.try_get("plan_id")?)?;
    let now: i64 = gate.try_get("now")?;
    let Some(paid_end) = crate::billing::active_paid_invite_end(view).filter(|end| now < *end)
    else {
        return Ok(Outcome::Ineligible);
    };
    let Some(window_id): Option<i64> = gate.try_get("id")? else {
        return Ok(Outcome::WindowClosed);
    };
    let setting = |key| member_invite_setting(&gate, key);
    let cap = setting(SettingKey::InviteMemberPerWindow)?;
    let threshold = setting(SettingKey::InviteMemberMinPaidMonths)? * MEMBER_PAID_MONTH_SECONDS;
    let policy = tx
        .query_typed_one(
            &format!("SELECT CASE
           WHEN $3 = 0 OR EXISTS (SELECT 1 FROM invite_codes WHERE window_id = $2
             AND issued_by = $1 OFFSET greatest($3 - 1, 0) LIMIT 1) THEN 'quota'
           WHEN $4 > 0 AND {MEMBER_PAID_SECONDS_SQL} < $4 THEN 'history' END, floor(extract(epoch FROM clock_timestamp()))::bigint"),
            &[
                (&issuer, Type::TEXT),
                (&window_id, Type::INT8),
                (&cap, Type::INT8),
                (&threshold, Type::INT8),
            ],
        )
        .await?;
    match policy.try_get(0)? {
        Some("quota") => return Ok(Outcome::QuotaExhausted),
        Some("history") => return Ok(Outcome::Ineligible),
        None => (),
        _ => return Err(StoreError),
    }
    let now: i64 = policy.try_get(1)?;
    let starts_at: i64 = gate.try_get("starts_at")?;
    let ends_at: i64 = gate.try_get("ends_at")?;
    let refuse = |at| {
        if at >= paid_end {
            return Some(Outcome::Ineligible);
        }
        if !(starts_at..ends_at).contains(&at) {
            return Some(Outcome::WindowClosed);
        }
        None
    };
    if let Some(reason) = refuse(now) {
        return Ok(reason);
    }
    let expires_at = ends_at.min(now + setting(SettingKey::InviteDefaultExpiryDays)? * 86_400);
    let ip = crate::vault::sanitize_source_ip(Some(source_ip));
    let id = tx
        .query_typed_one(
            "WITH issued AS (
           INSERT INTO invite_codes (code_hash, created_at, issued_by, kind, expires_at, window_id)
           VALUES ($1, $2, $3, 'member', $4, $5) RETURNING id
         ) INSERT INTO audit_log (user_id, action, ok, source_ip, at, details)
          SELECT $3, 'invite.issued', TRUE, $6, $2, jsonb_build_object('invite_id', id, 'kind', 'member', 'window_id', $5)
         FROM issued RETURNING (details->>'invite_id')::bigint",
            &[
                (&code_hash, Type::TEXT),
                (&now, Type::INT8),
                (&issuer, Type::TEXT),
                (&expires_at, Type::INT8),
                (&window_id, Type::INT8),
                (&ip, Type::TEXT),
            ],
        )
        .await?
        .try_get(0)?;
    // Writes can wait on locks. Check against the live DB clock before commit.
    let clock = "SELECT floor(extract(epoch FROM clock_timestamp()))::bigint";
    let after = tx.query_typed_one(clock, &[]).await?;
    if let Some(reason) = refuse(after.try_get(0)?) {
        tx.rollback().await?;
        return Ok(reason);
    }
    tx.commit().await?;
    Ok(Outcome::Issued { id, expires_at })
}

/// Admin invite revoke (migration 0033): the conditional UPDATE and
/// its `invite.revoked` audit row commit together. The invite row is
/// locked first, so a redemption claim executing concurrently either
/// committed first (and the locked read sees the spend) or waits and
/// then loses to the committed `revoked_at` — revocation wins the
/// race whenever it commits before the claim's UPDATE.
async fn admin_revoke_invite_on(
    client: &mut impl PgConnect,
    actor_user_id: &str,
    invite_id: i64,
    source_ip: &str,
    now: u64,
) -> Result<AdminInviteRevokeOutcome, StoreError> {
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    if !admin_actor_locked(&transaction, actor_user_id).await? {
        return Ok(AdminInviteRevokeOutcome::ActorNotAdmin);
    }
    let locked = transaction
        .query_typed(
            "SELECT used, redeemed_at, revoked_at FROM invite_codes WHERE id = $1 FOR UPDATE",
            &[(&invite_id, Type::INT8)],
        )
        .await
        .map_err(|_| StoreError)?;
    if locked.len() > 1 {
        return Err(StoreError);
    }
    let Some(row) = locked.first() else {
        return Ok(AdminInviteRevokeOutcome::Missing);
    };
    let used: bool = row.try_get("used").map_err(|_| StoreError)?;
    let redeemed_at: Option<i64> = row.try_get("redeemed_at").map_err(|_| StoreError)?;
    let revoked_at: Option<i64> = row.try_get("revoked_at").map_err(|_| StoreError)?;
    if used || redeemed_at.is_some() {
        return Ok(AdminInviteRevokeOutcome::AlreadyRedeemed);
    }
    if revoked_at.is_some() {
        return Ok(AdminInviteRevokeOutcome::AlreadyRevoked);
    }
    transaction
        .query_typed(
            "UPDATE invite_codes SET revoked_at = $2, revoked_by = $3 WHERE id = $1",
            &[
                (&invite_id, Type::INT8),
                (&i64_of(now)?, Type::INT8),
                (&actor_user_id, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    transaction
        .query_typed(
            "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) \
             VALUES ($1, $2, TRUE, $3, $4, NULL, jsonb_build_object('invite_id', $5))",
            &[
                (&actor_user_id, Type::TEXT),
                (&crate::auth::INVITE_REVOKED_AUDIT_ACTION, Type::TEXT),
                (
                    &crate::vault::sanitize_source_ip(Some(source_ip)),
                    Type::TEXT,
                ),
                (&i64_of(now)?, Type::INT8),
                (&invite_id, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    transaction.commit().await.map_err(|_| StoreError)?;
    Ok(AdminInviteRevokeOutcome::Revoked)
}

fn invite_window_from_row(row: &tokio_postgres::Row) -> Result<InviteWindow, StoreError> {
    Ok(InviteWindow {
        id: row.try_get("id").map_err(|_| StoreError)?,
        starts_at: row.try_get("starts_at").map_err(|_| StoreError)?,
        ends_at: row.try_get("ends_at").map_err(|_| StoreError)?,
        created_by: row.try_get("created_by").map_err(|_| StoreError)?,
        note: row.try_get("note").map_err(|_| StoreError)?,
    })
}

async fn admin_list_invites_on(
    client: &impl PgQuery,
    issuer: Option<&str>,
    status: Option<&str>,
    now: u64,
    limit: usize,
) -> Result<Vec<InviteRecord>, StoreError> {
    // Match InviteRecord::status (redeemed > revoked > expired > active).
    let status_predicate = match status {
        Some("redeemed") => "(redeemed_at IS NOT NULL OR used)",
        Some("revoked") => "(redeemed_at IS NULL AND NOT used AND revoked_at IS NOT NULL)",
        Some("expired") => {
            "(redeemed_at IS NULL AND NOT used AND revoked_at IS NULL AND expires_at <= $2)"
        }
        Some("active") => {
            "(redeemed_at IS NULL AND NOT used AND revoked_at IS NULL AND expires_at > $2)"
        }
        _ => "TRUE",
    };
    // Project the current deadline once for both the filter and the returned row.
    // The member's window is retained on close; stored invite expiry is untouched.
    let statement = format!(
        "SELECT * FROM (
            SELECT i.id, i.code_hash, i.used, i.created_at, i.issued_by, i.kind, i.email,
                   CASE WHEN i.kind = 'member' THEN LEAST(i.expires_at, w.ends_at)
                        ELSE i.expires_at END AS expires_at,
                   i.redeemed_by, i.redeemed_at, i.revoked_at, i.revoked_by, i.window_id
            FROM invite_codes i LEFT JOIN invite_windows w ON w.id = i.window_id
         ) ledger
         WHERE ($1::text IS NULL OR issued_by = $1) AND {status_predicate}
         ORDER BY id DESC LIMIT $3"
    );
    let rows = client
        .query_typed(
            &statement,
            &[
                (&issuer, Type::TEXT),
                (&i64_of(now)?, Type::INT8),
                (&i64::try_from(limit).map_err(|_| StoreError)?, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter().map(invite_from_row).collect()
}

async fn admin_list_invite_windows_on(
    client: &impl PgQuery,
) -> Result<Vec<InviteWindow>, StoreError> {
    let rows = client
        .query_typed(
            "SELECT id, starts_at, ends_at, created_by, note FROM invite_windows ORDER BY id DESC LIMIT 200",
            &[],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter().map(invite_window_from_row).collect()
}

async fn admin_write_invite_window_on(
    client: &mut impl PgConnect,
    actor: &str,
    write: InviteWindowWrite<'_>,
    source_ip: &str,
    now: u64,
) -> Result<InviteWindowOutcome, StoreError> {
    use InviteWindowOutcome as Outcome;
    let transaction = client.transaction().await.map_err(|_| StoreError)?;
    if !admin_actor_locked(&transaction, actor).await? {
        return Ok(Outcome::ActorNotAdmin);
    }
    let now = i64_of(now)?;
    let (row, action) = match write {
        InviteWindowWrite::Schedule(schedule) => {
            if schedule.starts_at < 0
                || schedule.starts_at >= schedule.ends_at
                || schedule
                    .note
                    .as_deref()
                    .is_some_and(|note| note.len() > 512 || note.contains('\0'))
            {
                return Ok(Outcome::InvalidSchedule);
            }
            let inserted = transaction
                .query_typed_opt(
                    "INSERT INTO invite_windows (starts_at, ends_at, created_by, note) \
                     VALUES ($1, $2, $3, $4) RETURNING id, starts_at, ends_at, created_by, note",
                    &[
                        (&schedule.starts_at, Type::INT8),
                        (&schedule.ends_at, Type::INT8),
                        (&actor, Type::TEXT),
                        (&schedule.note, Type::TEXT),
                    ],
                )
                .await;
            match inserted {
                Ok(Some(row)) => (row, "invite.window_scheduled"),
                Err(err)
                    if err.as_db_error().is_some_and(|db| {
                        db.code() == &tokio_postgres::error::SqlState::EXCLUSION_VIOLATION
                            && db.constraint() == Some("invite_windows_no_overlap")
                    }) =>
                {
                    return Ok(Outcome::Overlap)
                }
                _ => return Err(StoreError),
            }
        }
        InviteWindowWrite::Close(id) => {
            // Request timestamps can arrive out of order under the lock. Use the
            // committed close audit to recognize a prior close even with stale `now`.
            let shortened = transaction
                .query_typed_opt(
                    "UPDATE invite_windows AS w SET ends_at = GREATEST(w.starts_at, $2) \
                     WHERE w.id = $1 AND w.ends_at > GREATEST(w.starts_at, $2) \
                       AND NOT EXISTS (SELECT 1 FROM audit_log a \
                           WHERE a.action = 'invite.window_closed' AND a.at = w.ends_at \
                             AND a.details->'window_id' = to_jsonb(w.id)) \
                     RETURNING id, starts_at, ends_at, created_by, note",
                    &[(&id, Type::INT8), (&now, Type::INT8)],
                )
                .await
                .map_err(|_| StoreError)?;
            let Some(row) = shortened else {
                // Already ended or empty: return the retained row without another audit.
                let existing = transaction
                    .query_typed_opt(
                        "SELECT id, starts_at, ends_at, created_by, note FROM invite_windows WHERE id = $1",
                        &[(&id, Type::INT8)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                return match existing {
                    Some(row) => Ok(Outcome::Window(invite_window_from_row(&row)?)),
                    None => Ok(Outcome::Missing),
                };
            };
            let starts_at: i64 = row.try_get("starts_at").map_err(|_| StoreError)?;
            (
                row,
                if now < starts_at {
                    "invite.window_cancelled"
                } else {
                    "invite.window_closed"
                },
            )
        }
    };
    let window = invite_window_from_row(&row)?;
    transaction
        .query_typed(
            "INSERT INTO audit_log (user_id, action, ok, source_ip, at, details) \
             VALUES ($1, $2, TRUE, $3, $4, jsonb_build_object('window_id', $5, 'starts_at', $6, 'ends_at', $7))",
            &[
                (&actor, Type::TEXT), (&action, Type::TEXT),
                (&crate::vault::sanitize_source_ip(Some(source_ip)), Type::TEXT),
                (&now, Type::INT8), (&window.id, Type::INT8),
                (&window.starts_at, Type::INT8), (&window.ends_at, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    transaction.commit().await.map_err(|_| StoreError)?;
    Ok(Outcome::Window(window))
}

impl Store for PgStore {
    fn trace_id(&self) -> &str {
        &self.trace_id
    }

    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    fn webhook_ack_control(&self) -> bool {
        self.env.is_none()
            && matches!(
                self.trace_id.as_str(),
                "worker-webhook-ack-test" | "worker-webhook-retry-test"
            )
    }

    async fn mark_private_play(
        &self,
        user_id: &str,
        track_id: &str,
        key: &str,
        marked_at: u64,
    ) -> Result<(), StoreError> {
        // Adapted from PR #982's preserved patch.
        if !crate::history_key::matches_owner_track(key, user_id, track_id)
            || !crate::history_key::valid_mark_time(marked_at)
        {
            return Err(StoreError);
        }
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                let tx = client.read_committed().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                let rows = tx
                    .query_typed(
                        crate::preference_rows::private_play_mark_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&key, Type::TEXT),
                            (&i64_of(marked_at)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                self.run_preflight_hook("private-play-mark").await?;
                tx.commit().await.map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn private_play_marked(
        &self,
        user_id: &str,
        track_id: &str,
        key: &str,
    ) -> Result<bool, StoreError> {
        if !crate::history_key::matches_owner_track(key, user_id, track_id) {
            return Err(StoreError);
        }
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::preference_rows::private_play_probe_statement(),
                        &[(&user_id, Type::TEXT), (&key, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                rows[0].try_get(0).map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn history_list(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::preference_rows::HistoryDbRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::preference_rows::history_list_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.history_list"))?;
                rows.iter()
                    .map(|row| {
                        let key: String = row.try_get("idempotency_key").map_err(|_| StoreError)?;
                        let play_id =
                            crate::history_key::play_id_from_key(&key).ok_or(StoreError)?;
                        Ok(crate::preference_rows::HistoryDbRow {
                            play_id,
                            track_id: row.try_get("track_id").map_err(|_| StoreError)?,
                            played_at: row.try_get("recorded_at").map_err(|_| StoreError)?,
                            stream_seconds: row
                                .try_get("stream_seconds")
                                .map_err(|_| StoreError)?,
                        })
                    })
                    .collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn private_session_active(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::preference_rows::private_session_active_statement(),
                        &[(&user_id, Type::TEXT), (&session_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                rows[0].try_get(0).map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn upsert_private_session(
        &self,
        user_id: &str,
        session_id: &str,
        expires_at: u64,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                let transaction = client.read_committed().await.map_err(|_| StoreError)?;
                transaction
                    .set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                if transaction
                    .query_typed(
                        crate::account_deletion::PRIVATE_SESSION_ACCOUNT_FENCE_SQL,
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?
                    .len()
                    != 1
                {
                    return Err(StoreError);
                }
                transaction
                    .query_typed(
                        crate::preference_rows::private_session_upsert_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&session_id, Type::TEXT),
                            (&i64_of(expires_at)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                self.run_preflight_hook("private-session-upsert").await?;
                transaction.commit().await.map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn delete_private_session(
        &self,
        user_id: &str,
        session_id: &str,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                let transaction = client.read_committed().await.map_err(|_| StoreError)?;
                transaction
                    .set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                if transaction
                    .query_typed(
                        crate::account_deletion::PRIVATE_SESSION_ACCOUNT_FENCE_SQL,
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?
                    .len()
                    != 1
                {
                    return Err(StoreError);
                }
                transaction
                    .query_typed(
                        crate::preference_rows::private_session_delete_statement(),
                        &[(&user_id, Type::TEXT), (&session_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
                self.run_preflight_hook("private-session-delete").await?;
                transaction.commit().await.map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn taste_list(
        &self,
        user_id: &str,
        now: u64,
    ) -> Result<Vec<crate::preference_rows::TasteDbRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::preference_rows::taste_list_statement(),
                        &[(&user_id, Type::TEXT), (&i64_of(now)?, Type::INT8)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.taste_list"))?;
                rows.iter().map(taste_row_from_row).collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn likes_list(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::preference_rows::LikeRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::preference_rows::likes_list_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.likes_list"))?;
                rows.iter().map(like_row_from_row).collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn like_delete(
        &self,
        user_id: &str,
        kind: crate::target_identity::TargetKind,
        target: &str,
    ) -> Result<bool, StoreError> {
        self.delete_preference(user_id, kind, target, true).await
    }

    async fn taste_delete(
        &self,
        user_id: &str,
        kind: crate::target_identity::TargetKind,
        target: &str,
    ) -> Result<bool, StoreError> {
        self.delete_preference(user_id, kind, target, false).await
    }

    async fn taste_upsert(
        &self,
        user_id: &str,
        kind: crate::target_identity::TargetKind,
        target: &str,
        signal: crate::taste_signal::TasteSignal,
        snooze_until: Option<u64>,
        now: u64,
    ) -> Result<crate::preference_rows::TasteDbRow, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let snooze_until = snooze_until.map(i64_of).transpose()?;
                let rows = client
                    .query_typed(
                        crate::preference_rows::taste_upsert_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&target, Type::TEXT),
                            (&signal.as_str(), Type::TEXT),
                            (&snooze_until, Type::INT8),
                            (&i64_of(now)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.taste_upsert"))?;
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                taste_row_from_row(&rows[0])
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn import_like(
        &self,
        user_id: &str,
        kind: crate::target_identity::TargetKind,
        target: &str,
        now: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                client
                    .query_typed_opt(
                        crate::preference_rows::import_like_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&target, Type::TEXT),
                            (&i64_of(now)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.import_like"))?
                    .ok_or(StoreError)?
                    .try_get(0)
                    .map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn taste_get(
        &self,
        user_id: &str,
        kind: crate::target_identity::TargetKind,
        target: &str,
    ) -> Result<Option<crate::preference_rows::TasteDbRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::preference_rows::taste_get_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&target, Type::TEXT),
                        ],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.taste_get"))?;
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first().map(taste_row_from_row).transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn catalogue_member_target(
        &self,
        user_id: &str,
        kind: crate::target_identity::TargetKind,
        target: &str,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let target = match kind {
                    crate::target_identity::TargetKind::Track => target.to_owned(),
                    crate::target_identity::TargetKind::Release => {
                        if !crate::catalogue::is_catalogue_mbid(target) {
                            return Ok(false);
                        }
                        crate::target_identity::canonical_target_id(target)
                    }
                };
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::catalogue::member_target_statement(kind),
                        &[(&user_id, Type::TEXT), (&target, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.member_target"))?;
                Ok(!rows.is_empty())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn owned_track_target(&self, user_id: &str, target: &str) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::catalogue::owned_track_target_statement(),
                        &[(&user_id, Type::TEXT), (&target, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.owned_track"))?;
                Ok(!rows.is_empty())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn resolve_member_track(
        &self,
        user_id: &str,
        target: &str,
    ) -> Result<Option<String>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::catalogue::resolve_member_track_statement(),
                        &[(&user_id, Type::TEXT), (&target, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.member_target"))?;
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                rows[0].try_get("target_id").map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    fn browser_playback_enabled(&self) -> bool {
        self.env
            .as_ref()
            .is_some_and(private_browser_custody::can_open)
    }

    async fn browser_play_access(
        &self,
        user_id: &str,
        policy: &crate::private_listening::PrivateListening,
    ) -> Option<handlers::BrowserPlayAccess> {
        use handlers::BrowserPlayAccess;

        const SQL: &str = concat!(
            "SELECT EXISTS (SELECT 1 FROM users WHERE id = $1 AND deleting_at IS NOT NULL) AS deleting, (",
            include_str!("private_listening_access.sql"),
            ") AS allowed",
        );
        Self::bounded(
            async {
                let client = self.connect().await?;
                let row = client
                    .query_typed_one(
                        SQL,
                        &[
                            (&user_id, Type::TEXT),
                            (&policy.owner_user_id, Type::TEXT),
                            (&policy.invite_ids, Type::INT8_ARRAY),
                        ],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.browser_play_access")
                    })?;
                let deleting: bool = row.try_get("deleting").map_err(|_| StoreError)?;
                let allowed: bool = row.try_get("allowed").map_err(|_| StoreError)?;
                Ok(match (deleting, allowed) {
                    (true, _) => BrowserPlayAccess::Deleting,
                    (false, true) => BrowserPlayAccess::Allowed,
                    (false, false) => BrowserPlayAccess::Denied,
                })
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
        .ok()
    }

    async fn session_with_browser_play_access(
        &self,
        id: &str,
        signed_user_id: &str,
        policy: &crate::private_listening::PrivateListening,
    ) -> Result<
        Option<(
            crate::session::SessionRecord,
            Option<handlers::BrowserPlayAccess>,
        )>,
        StoreError,
    > {
        use handlers::BrowserPlayAccess;

        const SQL: &str = concat!(
            "SELECT id, user_id, created_at, expires_at, rotation_counter, revoked, ",
            "EXISTS (SELECT 1 FROM users WHERE id = $1 AND deleting_at IS NOT NULL) AS deleting, ",
            "CASE WHEN user_id = $1 AND NOT revoked THEN (",
            include_str!("private_listening_access.sql"),
            ") ELSE false END AS allowed FROM public.sessions WHERE id = $4",
        );
        Self::bounded(
            async {
                use crate::slow_steps::{timed, Steps};
                let steps = Steps::new(&self.trace_id, "access");
                let client = timed(Some(&steps), "connected_ms", self.connect()).await?;
                let row = client
                    .query_typed_opt(
                        SQL,
                        &[
                            (&signed_user_id, Type::TEXT),
                            (&policy.owner_user_id, Type::TEXT),
                            (&policy.invite_ids, Type::INT8_ARRAY),
                            (&id, Type::TEXT),
                        ],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.browser_play_access")
                    })?;
                row.as_ref()
                    .map(|row| {
                        let deleting: bool = row.try_get("deleting").map_err(|_| StoreError)?;
                        let allowed: bool = row.try_get("allowed").map_err(|_| StoreError)?;
                        let access = match (deleting, allowed) {
                            (true, _) => BrowserPlayAccess::Deleting,
                            (false, true) => BrowserPlayAccess::Allowed,
                            (false, false) => BrowserPlayAccess::Denied,
                        };
                        Ok((session_record_from_row(row)?, Some(access)))
                    })
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn browser_playable_tracks(
        &self,
        user_id: &str,
        policy: &crate::private_listening::PrivateListening,
        recordings: Option<&[&str]>,
    ) -> Result<crate::catalogue::Playable, StoreError> {
        use private_browser_worker::Settings;
        Self::bounded(
            async {
                let Some(settings) = self.env.as_ref().and_then(Settings::load) else {
                    return Ok(Default::default());
                };
                let mut db = self.connect().await?;
                if recordings.is_some() {
                    let found = crate::private_catalogue_playable::playable_tracks(
                        &db,
                        user_id,
                        policy,
                        settings.scope(),
                        recordings,
                    )
                    .await?;
                    return Ok(found.into_iter().collect());
                }
                let tx = db.read_committed().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                let all = crate::private_catalogue_playable::playable_tracks(
                    &tx,
                    user_id,
                    policy,
                    settings.scope(),
                    None,
                )
                .await?;
                tx.commit().await.map_err(|_| StoreError)?;
                if all.len() > crate::private_catalogue_playable::CATALOGUE_MAX {
                    let _ = emit_record(
                        crate::logging::Level::Error,
                        "api.catalogue.playable_too_large",
                        &self.trace_id,
                        serde_json::json!({"limit": crate::private_catalogue_playable::CATALOGUE_MAX}),
                    );
                    return Err(StoreError);
                }
                Ok(all.into_iter().collect())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn member_settings(
        &self,
        user_id: &str,
    ) -> Result<crate::preference_rows::MemberSettings, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                let row = db
                    .query_typed_opt(
                        &crate::preference_rows::member_settings_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                row.as_ref()
                    .map_or(Ok(Default::default()), member_settings_from_row)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn put_member_settings(
        &self,
        user_id: &str,
        patch: &crate::preference_rows::SettingsPatch,
        now: u64,
    ) -> Result<crate::preference_rows::MemberSettings, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                let quality = patch.streaming_quality.map(|q| q.as_str());
                let (country, set_country) = match &patch.country {
                    Some(value) => (value.as_deref(), true),
                    None => (None, false),
                };
                let (birthday, set_birthday) = match &patch.birthday {
                    Some(value) => (value.as_deref(), true),
                    None => (None, false),
                };
                let (gender, set_gender) = match &patch.gender {
                    Some(value) => (value.map(|g| g.as_str()), true),
                    None => (None, false),
                };
                let now = i64_of(now)?;
                db.query_typed_opt(
                    &crate::preference_rows::put_member_settings_statement(),
                    &[
                        (&user_id, Type::TEXT),
                        (&now, Type::INT8),
                        (&patch.show_unavailable, Type::BOOL),
                        (&patch.tailored_recommendations, Type::BOOL),
                        (&quality, Type::TEXT),
                        (&patch.mono_audio, Type::BOOL),
                        (&patch.email_news, Type::BOOL),
                        (&patch.email_new_music, Type::BOOL),
                        (&country, Type::TEXT),
                        (&set_country, Type::BOOL),
                        (&birthday, Type::TEXT),
                        (&set_birthday, Type::BOOL),
                        (&gender, Type::TEXT),
                        (&set_gender, Type::BOOL),
                        (&patch.autoplay, Type::BOOL),
                    ],
                )
                .await
                .map_err(|_| StoreError)?
                .as_ref()
                .map(member_settings_from_row)
                .ok_or(StoreError)?
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn account_export_data(
        &self,
        user_id: &str,
    ) -> Result<Option<crate::preference_rows::AccountExportData>, StoreError> {
        use crate::preference_rows as rows;

        Self::bounded(
            async {
                let mut db = self.connect().await?;
                let tx = db.read_only_snapshot().await.map_err(|_| StoreError)?;
                let owner = [(
                    &user_id as &(dyn tokio_postgres::types::ToSql + Sync),
                    Type::TEXT,
                )];
                let Some(account) = tx
                    .query_typed_opt(rows::export_account_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                else {
                    return Ok(None);
                };
                let account = rows::ExportAccount {
                    id: account.try_get("id").map_err(|_| StoreError)?,
                    email: account.try_get("email").map_err(|_| StoreError)?,
                    created_at: account.try_get("created_at").map_err(|_| StoreError)?,
                    deleting_at: account.try_get("deleting_at").map_err(|_| StoreError)?,
                };
                let sign_in_methods = tx
                    .query_typed(rows::export_sign_in_methods_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                    .iter()
                    .map(|row| {
                        Ok(rows::ExportSignInMethod {
                            cred_id: row.try_get(0).map_err(|_| StoreError)?,
                            registered_at: row.try_get(1).map_err(|_| StoreError)?,
                            sign_count: row.try_get(2).map_err(|_| StoreError)?,
                        })
                    })
                    .collect::<Result<_, StoreError>>()?;
                let likes = tx
                    .query_typed(rows::export_likes_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                    .iter()
                    .map(like_row_from_row)
                    .collect::<Result<_, _>>()?;
                let listens = tx
                    .query_typed(rows::export_listens_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                    .iter()
                    .map(|row| {
                        Ok(rows::ExportListen {
                            playback_id: row.try_get(0).map_err(|_| StoreError)?,
                            track_id: row.try_get(1).map_err(|_| StoreError)?,
                            event: row.try_get(2).map_err(|_| StoreError)?,
                            recorded_at: row.try_get(3).map_err(|_| StoreError)?,
                        })
                    })
                    .collect::<Result<_, StoreError>>()?;
                let settings = tx
                    .query_typed_opt(&rows::member_settings_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                    .as_ref()
                    .map_or(Ok(Default::default()), member_settings_from_row)?;
                let exclusions = tx
                    .query_typed(rows::taste_exclusions_list_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                    .iter()
                    .map(exclusion_from_row)
                    .collect::<Result<_, _>>()?;
                let saved = tx
                    .query_typed(rows::export_saved_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                    .iter()
                    .map(|row| {
                        let track_ids: Option<String> =
                            row.try_get("track_ids").map_err(|_| StoreError)?;
                        Ok(rows::ExportSaved {
                            kind: row.try_get("kind").map_err(|_| StoreError)?,
                            item_id: row.try_get("item_id").map_err(|_| StoreError)?,
                            title: row.try_get("title").map_err(|_| StoreError)?,
                            subtitle: row.try_get("subtitle").map_err(|_| StoreError)?,
                            art_path: row.try_get("art_path").map_err(|_| StoreError)?,
                            track_ids: track_ids
                                .iter()
                                .flat_map(|ids| ids.split('\u{1f}'))
                                .filter(|id| !id.is_empty())
                                .map(str::to_owned)
                                .collect(),
                            saved_at: row.try_get("saved_at").map_err(|_| StoreError)?,
                            pinned_at: row.try_get("pinned_at").map_err(|_| StoreError)?,
                        })
                    })
                    .collect::<Result<_, StoreError>>()?;
                let hidden = tx
                    .query_typed(rows::export_hidden_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                    .iter()
                    .map(|row| {
                        Ok(rows::ExportHidden {
                            kind: row.try_get("kind").map_err(|_| StoreError)?,
                            mbid: row.try_get("mbid").map_err(|_| StoreError)?,
                            title: row.try_get("title").map_err(|_| StoreError)?,
                            artist: row.try_get("artist").map_err(|_| StoreError)?,
                            created_at: row.try_get("created_at").map_err(|_| StoreError)?,
                        })
                    })
                    .collect::<Result<_, StoreError>>()?;
                let signals = tx
                    .query_typed(rows::export_signals_statement(), &owner)
                    .await
                    .map_err(|_| StoreError)?
                    .iter()
                    .map(taste_row_from_row)
                    .collect::<Result<_, _>>()?;
                Ok(Some(rows::AccountExportData {
                    account,
                    sign_in_methods,
                    likes,
                    listens,
                    settings,
                    exclusions,
                    saved,
                    hidden,
                    signals,
                }))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn taste_exclusions_list(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::preference_rows::ExclusionRow>, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                let rows = db
                    .query_typed(
                        crate::preference_rows::taste_exclusions_list_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                rows.iter().map(exclusion_from_row).collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn taste_exclusion_put(
        &self,
        user_id: &str,
        kind: crate::preference_rows::ExclusionKind,
        target_id: &str,
        now: u64,
    ) -> Result<Option<crate::preference_rows::ExclusionRow>, StoreError> {
        Self::bounded(
            async {
                let mut db = self.connect().await?;
                let tx = db.transaction().await.map_err(|_| StoreError)?;
                tx.query_typed_opt(
                    crate::preference_rows::taste_exclusion_fence_statement(),
                    &[(&user_id, Type::TEXT)],
                )
                .await
                .map_err(|_| StoreError)?
                .ok_or(StoreError)?;
                let rows = tx
                    .query_typed(
                        crate::preference_rows::taste_exclusion_put_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&target_id, Type::TEXT),
                            (&i64_of(now)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                tx.commit().await.map_err(|_| StoreError)?;
                rows.first().map(exclusion_from_row).transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn taste_exclusion_delete(
        &self,
        user_id: &str,
        kind: crate::preference_rows::ExclusionKind,
        target_id: &str,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                let row = db
                    .query_typed_opt(
                        crate::preference_rows::taste_exclusion_delete_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&target_id, Type::TEXT),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                row.ok_or(StoreError)?.try_get(0).map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn library_list(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::preference_rows::LibraryItem>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                library_items(&client, user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(feature = "browser-playback-worker"))]
    async fn member_playlists(
        &self,
        user_id: &str,
        now: u64,
        command: crate::member_playlists::Command<'_>,
    ) -> Result<crate::member_playlists::Outcome, StoreError> {
        Self::bounded(
            async {
                let mut db = self.connect().await?;
                crate::member_playlists::execute(&mut db, user_id, now, command)
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.member_playlists"))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn library_save(
        &self,
        user_id: &str,
        draft: &crate::preference_rows::LibraryDraft,
    ) -> Result<Option<crate::preference_rows::LibraryItem>, StoreError> {
        use crate::preference_rows as rows;
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                let tx = client.read_committed().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                library_fence(&tx, user_id).await?;
                let saved = tx
                    .query_typed_opt(
                        rows::library_save_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&draft.kind.as_str(), Type::TEXT),
                            (&draft.id, Type::TEXT),
                            (&draft.title, Type::TEXT),
                            (&draft.subtitle, Type::TEXT),
                            (&draft.art_path, Type::TEXT),
                            (&draft.track_ids, Type::TEXT_ARRAY),
                            (&draft.saved_at, Type::INT8),
                            (&rows::LIBRARY_MAX_ITEMS, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?
                    .map(|row| library_item(&row))
                    .transpose()?;
                tx.commit().await.map_err(|_| StoreError)?;
                Ok(saved)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn library_remove(
        &self,
        user_id: &str,
        kind: crate::preference_rows::LibraryKind,
        id: &str,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                client
                    .execute_typed(
                        crate::preference_rows::library_remove_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&id, Type::TEXT),
                        ],
                    )
                    .await
                    .map(drop)
                    .map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn library_pin(
        &self,
        user_id: &str,
        kind: crate::preference_rows::LibraryKind,
        id: &str,
        pinned: bool,
    ) -> Result<Option<crate::preference_rows::LibraryItem>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                client
                    .query_typed_opt(
                        crate::preference_rows::library_pin_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&id, Type::TEXT),
                            (&pinned, Type::BOOL),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?
                    .map(|row| library_item(&row))
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn library_import(
        &self,
        user_id: &str,
        drafts: &[crate::preference_rows::LibraryDraft],
    ) -> Result<Vec<crate::preference_rows::LibraryItem>, StoreError> {
        use crate::preference_rows as rows;
        let drafts = serde_json::to_string(drafts).map_err(|_| StoreError)?;
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                let tx = client.read_committed().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                library_fence(&tx, user_id).await?;
                tx.query_typed(
                    rows::library_import_statement(),
                    &[
                        (&user_id, Type::TEXT),
                        (&drafts, Type::TEXT),
                        (&rows::LIBRARY_MAX_ITEMS, Type::INT8),
                    ],
                )
                .await
                .map_err(|_| StoreError)?;
                let items = library_items(&tx, user_id).await?;
                tx.commit().await.map_err(|_| StoreError)?;
                Ok(items)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(feature = "browser-playback-worker"))]
    async fn catalogue_playlist_artists(
        &self,
        recordings: &[String],
    ) -> Result<Vec<String>, StoreError> {
        Self::bounded(
            async {
                self.require_mirror()?;
                let db = self.connect_mirror().await?;
                crate::catalogue_detail::playlist_artists(&db, recordings)
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.playlist_artists"))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn hidden_list(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::preference_rows::HiddenRow>, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                self.hidden_rows(&db, user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn hidden_put(
        &self,
        user_id: &str,
        kind: crate::preference_rows::HiddenKind,
        mbid: &str,
        title: &str,
        artist: &str,
        now: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                let row = db
                    .query_typed_opt(
                        crate::preference_rows::hidden_put_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&kind.as_str(), Type::TEXT),
                            (&mbid, Type::TEXT),
                            (&title, Type::TEXT),
                            (&artist, Type::TEXT),
                            (&(crate::preference_rows::HIDDEN_LIMIT as i64), Type::INT8),
                            (&i64_of(now)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.hidden_put"))?;
                row.ok_or(StoreError)?
                    .try_get("saved")
                    .map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn hidden_delete(
        &self,
        user_id: &str,
        kind: crate::preference_rows::HiddenKind,
        mbid: &str,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                db.query_typed_opt(
                    crate::preference_rows::hidden_delete_statement(),
                    &[
                        (&user_id, Type::TEXT),
                        (&kind.as_str(), Type::TEXT),
                        (&mbid, Type::TEXT),
                    ],
                )
                .await
                .map_err(|_| self.statement_failed("api.db.statement_failed.hidden_delete"))?
                .map(drop)
                .ok_or(StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn open_browser_playback(
        &self,
        claims: &crate::session::SessionClaims,
        input: &crate::private_playback::browser::BrowserStart,
        cfg: &Config,
    ) -> Result<Option<handlers::browser_playback_relay::BrowserReceipt>, StoreError> {
        use private_browser_worker::{service, Settings};
        Self::bounded(
            async {
                let Some(settings) = self.env.as_ref().and_then(Settings::load) else {
                    return Ok(None);
                };
                let Some(service) = service(cfg) else {
                    return Ok(None);
                };
                use crate::slow_steps::{timed, Steps};
                let steps = Steps::new(&self.trace_id, "open");
                let mut db = timed(Some(&steps), "connected_ms", self.connect()).await?;
                Ok(service
                    .open_browser(
                        &mut db,
                        claims,
                        input,
                        settings.scope(),
                        private_browser_worker::now,
                        Some(&steps),
                    )
                    .await?
                    .map(|receipt| receipt.relay().clone()))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(feature = "browser-playback-worker"))]
    async fn device_sync(
        &self,
        user_id: &str,
        sync: &crate::member_devices::Sync,
    ) -> Result<crate::member_devices::SyncOutcome, StoreError> {
        use crate::member_devices as devices;
        Self::bounded(
            async {
                let db = self.connect().await?;
                let state = sync.state.as_ref();
                let track_id = state.and_then(|state| state.track_id.as_deref());
                let position_ms = state.and_then(|state| state.position_ms);
                let paused = state.is_none_or(|state| state.paused);
                let volume = state.map_or(100, |state| i16::from(state.volume));
                let has_state = state.is_some();
                let written = db
                    .query_typed_one(
                        devices::UPSERT_SQL,
                        &[
                            (&user_id, Type::TEXT),
                            (&sync.device_id, Type::TEXT),
                            (&sync.label, Type::TEXT),
                            (&sync.kind.as_str(), Type::TEXT),
                            (&has_state, Type::BOOL),
                            (&track_id, Type::TEXT),
                            (&position_ms, Type::INT4),
                            (&paused, Type::BOOL),
                            (&volume, Type::INT2),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if written
                    .try_get::<_, i64>("accounts")
                    .map_err(|_| StoreError)?
                    == 0
                {
                    return Err(StoreError);
                }
                if written
                    .try_get::<_, i64>("written")
                    .map_err(|_| StoreError)?
                    == 0
                {
                    return Ok(devices::SyncOutcome::Throttled);
                }
                let mut views = Vec::new();
                for row in db
                    .query_typed(
                        devices::LIST_SQL,
                        &[(&user_id, Type::TEXT), (&sync.device_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?
                {
                    let state_ago_ms: Option<i64> =
                        row.try_get("state_ago_ms").map_err(|_| StoreError)?;
                    views.push(devices::DeviceView {
                        device_id: row.try_get("device_id").map_err(|_| StoreError)?,
                        label: row.try_get("label").map_err(|_| StoreError)?,
                        kind: devices::DeviceKind::parse(
                            &row.try_get::<_, String>("kind").map_err(|_| StoreError)?,
                        )
                        .ok_or(StoreError)?,
                        is_self: row.try_get("is_self").map_err(|_| StoreError)?,
                        seen_ago_ms: row.try_get("seen_ago_ms").map_err(|_| StoreError)?,
                        state: match state_ago_ms {
                            None => None,
                            Some(state_ago_ms) => Some(devices::StateView {
                                track_id: row.try_get("track_id").map_err(|_| StoreError)?,
                                position_ms: row.try_get("position_ms").map_err(|_| StoreError)?,
                                paused: row.try_get("paused").map_err(|_| StoreError)?,
                                volume: row.try_get("volume").map_err(|_| StoreError)?,
                                state_ago_ms,
                            }),
                        },
                    });
                }
                let mut commands = Vec::new();
                for row in db
                    .query_typed(
                        devices::POP_SQL,
                        &[(&user_id, Type::TEXT), (&sync.device_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?
                {
                    let args: String = row.try_get("args").map_err(|_| StoreError)?;
                    commands.push(devices::PendingCommand {
                        id: row.try_get("id").map_err(|_| StoreError)?,
                        kind: row.try_get("kind").map_err(|_| StoreError)?,
                        args: serde_json::from_str(&args).map_err(|_| StoreError)?,
                    });
                }
                Ok(devices::SyncOutcome::Synced(devices::SyncReply {
                    devices: views,
                    commands,
                }))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(feature = "browser-playback-worker"))]
    async fn device_command(
        &self,
        user_id: &str,
        target: &str,
        command: &crate::member_devices::Command,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                Ok(db
                    .query_typed_opt(
                        crate::member_devices::COMMAND_SQL,
                        &[
                            (&user_id, Type::TEXT),
                            (&target, Type::TEXT),
                            (&command.kind(), Type::TEXT),
                            (&command.args_json(), Type::TEXT),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?
                    .is_some())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(feature = "browser-playback-worker"))]
    async fn device_remove(&self, user_id: &str, device_id: &str) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                db.execute_typed(
                    crate::member_devices::REMOVE_SQL,
                    &[(&user_id, Type::TEXT), (&device_id, Type::TEXT)],
                )
                .await
                .map_err(|_| StoreError)?;
                Ok(())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn open_service_playback(
        &self,
        user_id: &str,
        credential_id: &str,
        track_id: &str,
        session_id: &str,
        renewal: bool,
        cfg: &Config,
    ) -> Result<
        crate::private_playback::browser::ServiceOpen<
            handlers::browser_playback_relay::BrowserReceipt,
        >,
        StoreError,
    > {
        use crate::private_playback::browser::ServiceOpen;
        use private_browser_worker::{service, Settings};
        // Headless playback is the only mount; the flag also gates resolution.
        if !cfg.headless_playback {
            return Ok(ServiceOpen::NotService);
        }
        let opened = Self::bounded(
            async {
                let (Some(settings), Some(service)) =
                    (self.env.as_ref().and_then(Settings::load), service(cfg))
                else {
                    return Ok(ServiceOpen::NotService);
                };
                let mut db = self.connect().await?;
                Ok(service
                    .open_service_key(
                        &mut db,
                        user_id,
                        credential_id,
                        track_id,
                        session_id,
                        renewal,
                        settings.scope(),
                        private_browser_worker::now,
                    )
                    .await?
                    .map(|receipt| receipt.relay().clone()))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await;
        self.record_open_failure("api.plays.service_open_failed", opened)
    }

    async fn open_live_playback(
        &self,
        user_id: &str,
        track_id: &str,
        session_id: &str,
        cfg: &Config,
    ) -> Result<
        crate::private_playback::browser::ServiceOpen<crate::private_playback::live::LiveReceipt>,
        StoreError,
    > {
        use crate::private_playback::browser::ServiceOpen;
        use private_browser_worker::service;
        if !cfg.headless_playback {
            return Ok(ServiceOpen::NotService);
        }
        let opened = Self::bounded(
            async {
                let Some(service) = service(cfg) else {
                    return Ok(ServiceOpen::NotService);
                };
                let mut db = self.connect().await?;
                service
                    .open_live_key(
                        &mut db,
                        user_id,
                        track_id,
                        session_id,
                        private_browser_worker::now,
                    )
                    .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await;
        self.record_open_failure("api.plays.live_open_failed", opened)
    }

    async fn browser_playback_receipt(
        &self,
        claims: &crate::session::SessionClaims,
        path: &str,
        cfg: &Config,
    ) -> Result<
        Option<(
            handlers::browser_playback_relay::BrowserReceipt,
            Option<crate::playback::LeaseRow>,
        )>,
        StoreError,
    > {
        use private_browser_worker::{service, Settings};
        Self::bounded(
            async {
                let Some(settings) = self.env.as_ref().and_then(Settings::load) else {
                    return Ok(None);
                };
                let Some(service) = service(cfg) else {
                    return Ok(None);
                };
                let db = self.connect().await?;
                Ok(service
                    .load_browser(
                        &db,
                        claims,
                        path,
                        settings.scope(),
                        private_browser_worker::now,
                    )
                    .await?
                    .map(|(receipt, lease)| (receipt.relay().clone(), lease)))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn private_listening_access(
        &self,
        user_id: &str,
        owner_user_id: &str,
        invite_ids: &[i64],
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::private_listening::ACCESS_SQL,
                        &[
                            (&user_id, Type::TEXT),
                            (&owner_user_id, Type::TEXT),
                            (&invite_ids, Type::INT8_ARRAY),
                        ],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.private_listening")
                    })?;
                let [row] = rows.as_slice() else {
                    return Err(StoreError);
                };
                row.try_get(0).map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn user_by_email(&self, email: &str) -> Result<Option<UserRecord>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // The mint-path statements (here, insert_user,
                // insert_session) run unnamed via `query_typed`: one
                // Parse/Bind/Execute/Sync round-trip, so no `sN` prepared
                // statement name can collide on, or go missing from, a
                // Hyperdrive-pooled backend between round-trips.
                let rows = client
                    .query_typed(
                        "SELECT id, email, created_at FROM users WHERE email = $1",
                        &[(&email, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.user_by_email"))?;
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first().map(user_from_row).transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn insert_user(&self, user: &UserRecord) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                client
                    .query_typed(
                        "INSERT INTO users (id, email, created_at) VALUES ($1, $2, $3)",
                        &[
                            (&user.id, Type::TEXT),
                            (&user.email, Type::TEXT),
                            (&i64_of(user.created_at)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.insert_user"))?;
                Ok(())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn insert_challenge(
        &self,
        challenge: &PasskeyChallenge,
        user_id: Option<&str>,
        purpose: &str,
    ) -> Result<(), StoreError> {
        Self::bounded(async {
        let client = self.connect().await?;
        client
            .query_typed(
                "INSERT INTO auth_challenges (id, user_id, rp_id, origin, expires_at, consumed, purpose) \
                 VALUES ($1, $2, $3, $4, $5, FALSE, $6)",
                &[
                    (&challenge.id, Type::TEXT),
                    (&user_id, Type::TEXT),
                    (&challenge.rp_id, Type::TEXT),
                    (&challenge.origin, Type::TEXT),
                    (&i64_of(challenge.expires_at)?, Type::INT8),
                    (&purpose, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        Ok(())
        }, TOTAL_TIMEOUT_MS).await
    }

    async fn challenge_by_id(&self, id: &str) -> Result<Option<ChallengeRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT id, user_id, rp_id, origin, expires_at, consumed, purpose \
                 FROM auth_challenges WHERE id = $1",
                        &[(&id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                // `query_opt`'s rule: more than one row is an error.
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first()
                    .map(|r| {
                        let expires_at: i64 = r.try_get("expires_at").map_err(|_| StoreError)?;
                        let expires_at = u64_of(expires_at)?;
                        Ok(ChallengeRow {
                            challenge: PasskeyChallenge {
                                id: r.try_get("id").map_err(|_| StoreError)?,
                                rp_id: r.try_get("rp_id").map_err(|_| StoreError)?,
                                origin: r.try_get("origin").map_err(|_| StoreError)?,
                                // The schema stores expiry only; nothing downstream
                                // authorizes on issue time.
                                issued_at: expires_at.saturating_sub(auth::CHALLENGE_TTL_SECS),
                                expires_at,
                                consumed: r.try_get("consumed").map_err(|_| StoreError)?,
                            },
                            user_id: r.try_get("user_id").map_err(|_| StoreError)?,
                            purpose: r.try_get("purpose").map_err(|_| StoreError)?,
                        })
                    })
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn insert_credential(&self, credential: &PasskeyCredential) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                insert_credential_on(&client, credential).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn complete_registration(
        &self,
        challenge: &PasskeyChallenge,
        magic: &MagicLinkRecord,
        invite: Option<&InviteRecord>,
        invite_audit: Option<&AuditEvent>,
        credential: &PasskeyCredential,
        now: u64,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                complete_registration_on(
                    &mut client,
                    challenge,
                    magic,
                    invite,
                    invite_audit,
                    credential,
                    now,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn credential_by_id(
        &self,
        cred_id_b64url: &str,
    ) -> Result<Option<PasskeyCredential>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let sql = format!(
                    "SELECT {CREDENTIAL_COLUMNS} FROM webauthn_credentials WHERE cred_id = $1"
                );
                let row = client
                    .query_typed_opt(&sql, &[(&cred_id_b64url, Type::TEXT)])
                    .await
                    .map_err(|_| StoreError)?;
                row.map(|r| credential_from_row(&r)).transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn credentials_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<PasskeyCredential>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let sql = format!(
                    "SELECT {CREDENTIAL_COLUMNS} FROM webauthn_credentials WHERE user_id = $1"
                );
                let rows = client
                    .query_typed(&sql, &[(&user_id, Type::TEXT)])
                    .await
                    .map_err(|_| StoreError)?;
                rows.iter().map(credential_from_row).collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn advance_sign_count(
        &self,
        cred_id_b64url: &str,
        expected: u32,
        new: u32,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "UPDATE webauthn_credentials SET sign_count = $3 \
                 WHERE cred_id = $1 AND sign_count = $2 RETURNING cred_id",
                        &[
                            (&cred_id_b64url, Type::TEXT),
                            (&i64::from(expected), Type::INT8),
                            (&i64::from(new), Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(rows.len() == 1)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    // Per-user prune avoids a global scan; enrollment-held tokens retry on a later issuance.
    async fn insert_magic(&self, record: &MagicLinkRecord) -> Result<(), StoreError> {
        Self::bounded(async {
        let client = self.connect().await?;
        client
            .query_typed(
                "WITH pruned AS (DELETE FROM magic_link_tokens WHERE user_id = $2 AND expires_at <= $4 \
                 AND token_hash IN (SELECT token_hash FROM magic_link_tokens \
                 WHERE user_id = $2 AND expires_at <= $4 FOR UPDATE SKIP LOCKED)) \
                 INSERT INTO magic_link_tokens (token_hash, user_id, email, issued_at, expires_at, used) \
                 VALUES ($1, $2, $3, $4, $5, FALSE)",
                &[
                    (&record.token_hash, Type::TEXT),
                    (&record.user_id, Type::TEXT),
                    (&record.email, Type::TEXT),
                    (&i64_of(record.issued_at)?, Type::INT8),
                    (&i64_of(record.expires_at)?, Type::INT8),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        Ok(())
        }, TOTAL_TIMEOUT_MS).await
    }

    async fn magic_by_hash(&self, token_hash: &str) -> Result<Option<MagicLinkRecord>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT token_hash, user_id, email, issued_at, expires_at, used \
                 FROM magic_link_tokens WHERE token_hash = $1",
                        &[(&token_hash, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                // `query_opt`'s rule: more than one row is an error.
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first()
                    .map(|r| {
                        Ok(MagicLinkRecord {
                            token_hash: r.try_get("token_hash").map_err(|_| StoreError)?,
                            user_id: r.try_get("user_id").map_err(|_| StoreError)?,
                            email: r.try_get("email").map_err(|_| StoreError)?,
                            issued_at: u64_of(r.try_get("issued_at").map_err(|_| StoreError)?)?,
                            expires_at: u64_of(r.try_get("expires_at").map_err(|_| StoreError)?)?,
                            used: r.try_get("used").map_err(|_| StoreError)?,
                        })
                    })
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    // Staging-only code-seam outbox (migration 0018): one latest-token
    // row per synthetic mailbox. Read-only retrieval never touches this
    // table beyond the SELECT below.
    async fn record_qa_issued_code(
        &self,
        email: &str,
        token: &str,
        now: u64,
    ) -> Result<(), StoreError> {
        Self::bounded(async {
        let client = self.connect().await?;
        client
            .query_typed(
                "INSERT INTO qa_issued_codes (email, token, issued_at) VALUES ($1, $2, $3) \
                 ON CONFLICT (email) DO UPDATE SET token = EXCLUDED.token, issued_at = EXCLUDED.issued_at",
                &[
                    (&email, Type::TEXT),
                    (&token, Type::TEXT),
                    (&i64_of(now)?, Type::INT8),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        Ok(())
        }, TOTAL_TIMEOUT_MS).await
    }

    async fn qa_issued_code(&self, email: &str) -> Result<Option<QaIssuedCode>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT token, issued_at FROM qa_issued_codes WHERE email = $1",
                        &[(&email, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                // `query_opt`'s rule: more than one row is an error.
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first()
                    .map(|r| {
                        Ok(QaIssuedCode {
                            token: r.try_get("token").map_err(|_| StoreError)?,
                            issued_at: u64_of(r.try_get("issued_at").map_err(|_| StoreError)?)?,
                        })
                    })
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn ingest_jobs_today(&self, user_id: &str, now: u64) -> Result<u64, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Daily count derived from accepted `ingest_jobs` rows
                // (the daily fold table was dropped in migration 0026).
                // `accepted_at` is BIGINT epoch seconds (the 0022 converged
                // shape), so the UTC day is epoch/86400 — exactly the
                // fake's epoch-day key; no local-time skew is possible.
                // Pipeline rows only: admin-upload rows (migration 0034)
                // carry the uploading admin's id for the FK/fence, and
                // counting them here would burn the ordinary daily
                // intake allowance on admin activity.
                let rows = client
                    .query_typed(
                        "SELECT COUNT(*)::BIGINT AS ingest_jobs FROM ingest_jobs WHERE user_id = $1 \
                         AND accepted_at / 86400 = $2 / 86400 AND source = 'pipeline'",
                        &[(&user_id, Type::TEXT), (&i64_of(now)?, Type::INT8)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                // `query_opt`'s rule: more than one row is an error.
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                match rows.first() {
                    None => Ok(0),
                    Some(row) => u64_of(row.try_get("ingest_jobs").map_err(|_| StoreError)?),
                }
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn seed_qa_ingest_usage(
        &self,
        user_id: &str,
        now: u64,
        ingest_jobs: u64,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Seed as synthetic accepted `ingest_jobs` rows for the day (the
                // count above derives from them): deterministic QA idempotency
                // keys make a reseed a no-op that never lowers the count.
                client
                    .query_typed(
                        "INSERT INTO ingest_jobs (user_id, idempotency_key, accepted_at, status) \
                 SELECT $1, 'qa-seed:' || g, $2, 'done' FROM generate_series(1, $3) AS g \
                 ON CONFLICT (user_id, idempotency_key) DO NOTHING",
                        &[
                            (&user_id, Type::TEXT),
                            (&i64_of(now)?, Type::INT8),
                            (&i64_of(ingest_jobs)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn plans(&self) -> Result<Vec<PlanRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(crate::billing::plans_select_statement(), &[])
                    .await
                    .map_err(|_| StoreError)?;
                rows.iter()
                    .map(|r| {
                        let price_cents: i32 = r.try_get("price_cents").map_err(|_| StoreError)?;
                        let stream_hours: i32 =
                            r.try_get("stream_hours_month").map_err(|_| StoreError)?;
                        let concurrent: i32 = r
                            .try_get("max_concurrent_streams")
                            .map_err(|_| StoreError)?;
                        Ok(PlanRow {
                            id: r.try_get("id").map_err(|_| StoreError)?,
                            price_cents: u64_of(i64::from(price_cents))?,
                            stream_hours_month: u64_of(i64::from(stream_hours))?,
                            max_concurrent_streams: u64_of(i64::from(concurrent))?,
                        })
                    })
                    .collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn subscription_snapshot(
        &self,
        user_id: &str,
    ) -> Result<(Option<SubscriptionRow>, bool), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::billing::subscription_live_select_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                // `query_opt`'s rule: the live-slot partial unique allows
                // at most one row; more is an error, never a guess.
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                let live = rows
                    .first()
                    .map(|r| {
                        Ok::<SubscriptionRow, StoreError>(SubscriptionRow {
                            plan_id: r.try_get("plan_id").map_err(|_| StoreError)?,
                            status: r.try_get("status").map_err(|_| StoreError)?,
                            cancel_at_period_end: r
                                .try_get("cancel_at_period_end")
                                .map_err(|_| StoreError)?,
                            paid_through_at_unix: r
                                .try_get("paid_through_at_unix")
                                .map_err(|_| StoreError)?,
                            grace_until_unix: r
                                .try_get("grace_until_unix")
                                .map_err(|_| StoreError)?,
                            current_period_end_unix: r
                                .try_get("current_period_end_unix")
                                .map_err(|_| StoreError)?,
                        })
                    })
                    .transpose()?;
                // The ever-existed probe only matters when the live slot
                // is empty (a live row already proves history), so skip
                // the second query for subscribed users.
                let ever = if live.is_some() {
                    true
                } else {
                    let any = client
                        .query_typed(
                            crate::billing::subscription_any_select_statement(),
                            &[(&user_id, Type::TEXT)],
                        )
                        .await
                        .map_err(|_| StoreError)?;
                    !any.is_empty()
                };
                Ok((live, ever))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn live_subscription(
        &self,
        user_id: &str,
    ) -> Result<Option<crate::playback::SubscriptionRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::billing::subscription_live_select_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                // The live-slot partial unique guarantees at most one
                // row; more is a schema violation, never "pick one".
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                match rows.first() {
                    None => Ok(None),
                    Some(row) => Ok(Some(crate::playback::SubscriptionRow {
                        plan_id: row.try_get("plan_id").map_err(|_| StoreError)?,
                        status: row.try_get("status").map_err(|_| StoreError)?,
                        cancel_at_period_end: row
                            .try_get("cancel_at_period_end")
                            .map_err(|_| StoreError)?,
                        paid_through_at_unix: row
                            .try_get("paid_through_at_unix")
                            .map_err(|_| StoreError)?,
                        grace_until_unix: row
                            .try_get("grace_until_unix")
                            .map_err(|_| StoreError)?,
                        current_period_end_unix: row
                            .try_get("current_period_end_unix")
                            .map_err(|_| StoreError)?,
                    })),
                }
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn ever_subscribed(&self, user_id: &str) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::billing::subscription_ever_paid_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                rows[0].try_get("ever_paid").map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn plan_caps(
        &self,
        plan_id: &str,
    ) -> Result<Option<crate::plan_limits::PlanCaps>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::plan_limits::plan_caps_select_statement(),
                        &[(&plan_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                match rows.first() {
                    None => Ok(None),
                    Some(row) => {
                        let hours = u64::try_from(
                            row.try_get::<_, i32>("stream_hours_month")
                                .map_err(|_| StoreError)?,
                        )
                        .map_err(|_| StoreError)?;
                        let concurrent = u32::try_from(
                            row.try_get::<_, i32>("max_concurrent_streams")
                                .map_err(|_| StoreError)?,
                        )
                        .map_err(|_| StoreError)?;
                        Ok(Some(crate::plan_limits::caps_from_plan_row(
                            hours, concurrent,
                        )))
                    }
                }
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn stream_seconds_month(
        &self,
        user_id: &str,
        period_month: &str,
    ) -> Result<u64, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::ledger::ledger_monthly_total_statement(),
                        &[(&user_id, Type::TEXT), (&period_month, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                // The aggregate always yields exactly one row (COALESCE 0).
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                u64_of(rows[0].try_get("stream_seconds").map_err(|_| StoreError)?)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn monthly_stream_seconds(
        &self,
        user_id: &str,
        period_month: &str,
    ) -> Result<u64, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::ledger::ledger_monthly_total_statement(),
                        &[(&user_id, Type::TEXT), (&period_month, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                // The aggregate always yields exactly one row (COALESCE 0).
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                u64_of(rows[0].try_get("stream_seconds").map_err(|_| StoreError)?)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn record_listen_event(
        &self,
        owner: &str,
        event: &crate::listen_history::ListenEventBody,
        now: u64,
    ) -> Result<crate::listen_history::WriteOutcome, StoreError> {
        Self::bounded(
            async {
                let now = i64::try_from(now).map_err(|_| StoreError)?;
                let mut client = self.connect().await?;
                crate::listen_history::record(&mut client, owner, event, now)
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.listen_write"))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn export_listen_events(
        &self,
        owner: &str,
        before: Option<&crate::listen_history::ExportCursor>,
    ) -> Result<Vec<crate::listen_history::ListenRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::listen_history::export(&client, owner, before)
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.listen_export"))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn clear_listen_events(&self, owner: &str) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::listen_history::clear(&mut client, owner)
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.listen_clear"))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn playback_lease(
        &self,
        user_id: &str,
    ) -> Result<Option<crate::playback::LeaseRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let row = query_playback_lease_row(&client, user_id).await?;
                Ok(row)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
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
        max_streams: u32,
    ) -> Result<crate::playback::LeaseAcquire, StoreError> {
        self.acquire_private_aware_lease(
            user_id,
            session_id,
            track_id,
            play_id,
            now,
            continuation_deadline,
            takeover,
            max_streams,
        )
        .await
    }

    async fn playback_lease_slots(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::playback::SlotRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                query_playback_lease_slots(&client, user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn touch_playback_lease(
        &self,
        user_id: &str,
        session_id: &str,
        play_id: &str,
        epoch: u64,
        now: u64,
        expires_at: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                holder_lease_update(
                    &client,
                    [
                        crate::playback::playback_lease_touch_statement(),
                        crate::playback::playback_lease_slot_touch_statement(),
                    ],
                    &[
                        (&user_id, Type::TEXT),
                        (&session_id, Type::TEXT),
                        (&play_id, Type::TEXT),
                        (&i64_of(epoch)?, Type::INT8),
                        (&i64_of(expires_at)?, Type::INT8),
                        (&i64_of(now)?, Type::INT8),
                    ],
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn release_playback_lease(
        &self,
        user_id: &str,
        session_id: &str,
        play_id: &str,
        epoch: u64,
        now: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                holder_lease_update(
                    &client,
                    [
                        crate::playback::playback_lease_release_statement(),
                        crate::playback::playback_lease_slot_release_statement(),
                    ],
                    &[
                        (&user_id, Type::TEXT),
                        (&session_id, Type::TEXT),
                        (&play_id, Type::TEXT),
                        (&i64_of(epoch)?, Type::INT8),
                        (&i64_of(now)?, Type::INT8),
                    ],
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn track_meta(
        &self,
        user_id: &str,
        track_id: &str,
        duration_only: bool,
    ) -> Result<crate::meter_sink::TrackMeterMeta, StoreError> {
        // A non-UUID track has no `tracks` row to read (and the cast
        // would fail the query besides): meter it on the fallback
        // rung via the all-None meta, without a database round trip.
        if !crate::meter_sink::is_uuid_shaped(track_id) {
            return Ok(crate::meter_sink::TrackMeterMeta::default());
        }
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::meter_sink::track_meter_meta_app_statement(),
                        &[(&track_id, Type::TEXT), (&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                let Some(row) = rows.first() else {
                    return Ok(crate::meter_sink::TrackMeterMeta {
                        mb_duration_ms: self.mb_duration_for(Some(track_id)).await?,
                        ..Default::default()
                    });
                };
                let u64_of_i32 = |v: Option<i32>| v.and_then(|v| u64::try_from(v).ok());
                let u64_of_i64 = |v: Option<i64>| v.and_then(|v| u64::try_from(v).ok());
                let track_mbid: Option<String> =
                    row.try_get("track_mbid").map_err(|_| StoreError)?;
                let ambiguous: bool = row
                    .try_get("occurrence_ambiguous")
                    .map_err(|_| StoreError)?;
                // A recording-only match cannot identify one of several artifacts.
                let (track_duration_ms, bitrate_kbps, file_bytes) = if ambiguous {
                    (None, None, None)
                } else {
                    (
                        u64_of_i32(row.try_get("track_duration_ms").map_err(|_| StoreError)?),
                        u64_of_i32(row.try_get("bitrate_kbps").map_err(|_| StoreError)?),
                        u64_of_i64(row.try_get("file_bytes").map_err(|_| StoreError)?),
                    )
                };
                Ok(crate::meter_sink::TrackMeterMeta {
                    track_duration_ms,
                    mb_duration_ms: if duration_only && track_duration_ms.is_some_and(|ms| ms > 0) {
                        None
                    } else {
                        self.mb_duration_for(track_mbid.as_deref()).await?
                    },
                    bitrate_kbps,
                    file_bytes,
                })
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn record_play_window(
        &self,
        window: &crate::ledger::PlayWindow,
    ) -> Result<crate::meter_sink::PlayWindowOutcome, StoreError> {
        use crate::meter_sink::PlayWindowOutcome;
        Self::bounded(
            async {
                let client = self.connect().await?;
                let file_bytes = window.file_bytes.map(i64_of).transpose()?;
                let duration_ms = window.duration_ms.map(i64_of).transpose()?;
                let affected = client
                    .execute_typed(
                        crate::ledger::ledger_play_window_upsert_statement(),
                        &[
                            (&window.idempotency_key, Type::TEXT),
                            (&window.user_id, Type::TEXT),
                            (&window.track_id, Type::TEXT),
                            (&window.period_month, Type::TEXT),
                            (
                                &i32::try_from(window.stream_seconds).map_err(|_| StoreError)?,
                                Type::INT4,
                            ),
                            (&i64_of(window.bytes_served)?, Type::INT8),
                            (&i64_of(window.recorded_at)?, Type::INT8),
                            (&file_bytes, Type::INT8),
                            (&duration_ms, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if affected == 1 {
                    return Ok(PlayWindowOutcome::Written);
                }
                if affected > 1 {
                    return Err(StoreError);
                }
                // Zero rows is ambiguous by design (statement docs):
                // a stored row already covering this union is a
                // convergent duplicate; anything else means the writer
                // fence refused the write (deleting/nonexistent user)
                // — terminal for the sink, never retried behind a
                // deletion. Disambiguate with the select-by-key probe
                // the statement contract prescribes.
                let rows = client
                    .query_typed(
                        crate::ledger::ledger_select_by_key_statement(),
                        &[(&window.idempotency_key, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                match rows.first() {
                    Some(row) => {
                        let stored_bytes: i64 =
                            row.try_get("bytes_served").map_err(|_| StoreError)?;
                        if u64_of(stored_bytes)? >= window.bytes_served {
                            Ok(PlayWindowOutcome::Covered)
                        } else {
                            Ok(PlayWindowOutcome::Fenced)
                        }
                    }
                    None => Ok(PlayWindowOutcome::Fenced),
                }
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn invite_by_hash(&self, code_hash: &str) -> Result<Option<InviteRecord>, StoreError> {
        let (mut client, lookup) = Self::bounded(
            async {
                let client = self.connect().await?;
                let lookup = invite_by_hash_on(&client, code_hash).await?;
                Ok((client, lookup))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await?;
        // An optional audit timeout must not turn an invite denial into a 500.
        lookup.resolve(&mut client).await
    }

    async fn owner_bootstrap_available(&self) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let row = client
                    .query_typed_one(
                        "SELECT NOT EXISTS (SELECT 1 FROM users WHERE role = 'admin')",
                        &[],
                    )
                    .await?;
                Ok(row.try_get(0)?)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn insert_session(&self, record: &SessionRecord) -> Result<(), StoreError> {
        Self::bounded(async {
        let client = self.connect().await?;
        client
            .query_typed(
                "INSERT INTO sessions (id, user_id, created_at, expires_at, rotation_counter, revoked) \
                 VALUES ($1, $2, $3, $4, $5, FALSE)",
                &[
                    (&record.id, Type::TEXT),
                    (&record.user_id, Type::TEXT),
                    (&i64_of(record.created_at)?, Type::INT8),
                    (&i64_of(record.expires_at)?, Type::INT8),
                    (
                        &i32::try_from(record.rotation_counter).map_err(|_| StoreError)?,
                        Type::INT4,
                    ),
                ],
            )
            .await
            .map_err(|_| self.statement_failed("api.db.statement_failed.insert_session"))?;
        Ok(())
        }, TOTAL_TIMEOUT_MS).await
    }

    async fn redeem_magic_link(
        &self,
        magic: &MagicLinkRecord,
        // Admission time is intentionally unused here: the claim statement
        // re-evaluates expiry against the database clock when it executes
        // (see `crate::magic_redemption`), so a slow admission/lookup path
        // cannot redeem a link after its stated expiry.
        _now: u64,
        session: &SessionRecord,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                let transaction = client.transaction().await.map_err(|_| StoreError)?;
                crate::magic_redemption::redeem(transaction, magic, session, None).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn redeem_magic_link_and_audit(
        &self,
        magic: &MagicLinkRecord,
        _now: u64,
        session: &SessionRecord,
        audit: &AuditEvent,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                let transaction = client.transaction().await.map_err(|_| StoreError)?;
                crate::magic_redemption::redeem(transaction, magic, session, Some(audit)).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn session_by_id(&self, id: &str) -> Result<Option<SessionRecord>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Unnamed via `query_typed` (TWO-539): every authenticated
                // request runs this lookup through Hyperdrive, where a
                // named `sN` statement can fail on a pooled backend.
                let rows = client
                    .query_typed(SESSION_BY_ID_SQL, &[(&id, Type::TEXT)])
                    .await
                    .map_err(|_| StoreError)?;
                one_session(&rows)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn session_with_private_library(
        &self,
        id: &str,
        signed_user_id: &str,
        policy: &crate::private_listening::PrivateListening,
    ) -> Result<Option<handlers::PrivateLibrarySession>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let (session, page) = futures_util::future::join(
                    client.query_typed(SESSION_BY_ID_SQL, &[(&id, Type::TEXT)]),
                    crate::private_library::page(&*client, signed_user_id, policy, None, None),
                )
                .await;
                let Some(record) = one_session(&session.map_err(|_| StoreError)?)? else {
                    return Ok(None);
                };
                let library = if record.revoked || record.user_id != signed_user_id {
                    Ok(None)
                } else {
                    self.finish_private_page(page).await
                };
                Ok(Some(handlers::PrivateLibrarySession { record, library }))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn session_with_private_access(
        &self,
        id: &str,
        signed_user_id: &str,
        policy: &crate::private_listening::PrivateListening,
    ) -> Result<Option<handlers::PrivateAccessSession>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                self.query_private_access(&client, id, signed_user_id, policy)
                    .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn session_with_track_membership(
        &self,
        id: &str,
        signed_user_id: &str,
        policy: &crate::private_listening::PrivateListening,
    ) -> Result<Option<(handlers::PrivateAccessSession, bool)>, StoreError> {
        let any_pair = format!(
            "SELECT EXISTS ({})",
            crate::catalogue::catalogue_member_track_pairs_statement()
        );
        Self::bounded(
            async {
                let client = self.connect().await?;
                let (access, member) = futures_util::future::join(
                    self.query_private_access(&client, id, signed_user_id, policy),
                    client.query_typed_one(&any_pair, &[(&signed_user_id, Type::TEXT)]),
                )
                .await;
                // A failed check reads the list, which reports the failure.
                let member = member.and_then(|row| row.try_get(0)).unwrap_or(true);
                Ok(access?.map(|access| (access, member)))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn dbsc_register(
        &self,
        id: &str,
        user_id: &str,
        expected_counter: u32,
        public_key: &str,
        now: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "UPDATE sessions SET dbsc_public_key = $4, rotation_counter = rotation_counter + 1, \
                 refresh_retry_hash = NULL, refresh_issued_at = NULL, refresh_claimed_at = NULL \
                 WHERE id = $1 AND user_id = $2 AND rotation_counter = $3 AND revoked = FALSE \
                 AND dbsc_public_key IS NULL AND expires_at > $5 RETURNING id",
                        &[
                            (&id, Type::TEXT),
                            (&user_id, Type::TEXT),
                            (
                                &i32::try_from(expected_counter).map_err(|_| StoreError)?,
                                Type::INT4,
                            ),
                            (&public_key, Type::TEXT),
                            (&i64_of(now)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(rows.len() == 1)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn dbsc_session(&self, id: &str) -> Result<Option<(SessionRecord, String)>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT id, user_id, created_at, expires_at, rotation_counter, revoked, \
                 dbsc_public_key FROM sessions WHERE id = $1 AND dbsc_public_key IS NOT NULL",
                        &[(&id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                let Some(record) = one_session(&rows)? else {
                    return Ok(None);
                };
                let key = rows[0].try_get("dbsc_public_key").map_err(|_| StoreError)?;
                Ok(Some((record, key)))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn dbsc_unbind(&self, id: &str, expected_counter: u32) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "UPDATE sessions SET dbsc_public_key = NULL, rotation_counter = rotation_counter + 1, \
                 refresh_retry_hash = NULL, refresh_issued_at = NULL, refresh_claimed_at = NULL \
                 WHERE id = $1 AND rotation_counter = $2 AND revoked = FALSE \
                 AND dbsc_public_key IS NOT NULL RETURNING id",
                        &[
                            (&id, Type::TEXT),
                            (
                                &i32::try_from(expected_counter).map_err(|_| StoreError)?,
                                Type::INT4,
                            ),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(rows.len() == 1)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn rotate_session_row(
        &self,
        id: &str,
        expected_counter: u32,
        new_counter: u32,
        new_expires_at: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "UPDATE sessions SET rotation_counter = $3, expires_at = $4, \
                 refresh_retry_hash = NULL, refresh_issued_at = NULL, refresh_claimed_at = NULL \
                 WHERE id = $1 AND rotation_counter = $2 AND revoked = FALSE RETURNING id",
                        &[
                            (&id, Type::TEXT),
                            (
                                &i32::try_from(expected_counter).map_err(|_| StoreError)?,
                                Type::INT4,
                            ),
                            (
                                &i32::try_from(new_counter).map_err(|_| StoreError)?,
                                Type::INT4,
                            ),
                            (&i64_of(new_expires_at)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(rows.len() == 1)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn rotate_session_with_retry(
        &self,
        previous: &crate::session::SessionClaims,
        next: &crate::session::SessionClaims,
        retry_hash: &str,
        _now: u64,
    ) -> Result<Option<crate::session::SessionClaims>, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::session_retry_store::rotate_with_retry(
                    &mut client,
                    previous,
                    next,
                    retry_hash,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn replace_session_after_reauthentication(
        &self,
        replacement: &crate::session::ReauthenticatedSession,
    ) -> Result<bool, StoreError> {
        Self::bounded(async {
        let claim = replacement.revocation_claim();
        let params = claim.params();
        let rotation_counter =
            i32::try_from(claim.rotation_counter().ok_or(StoreError)?).map_err(|_| StoreError)?;
        let created_at = i64_of(replacement.new_record.created_at)?;
        let expires_at = i64_of(replacement.new_record.expires_at)?;
        let new_counter =
            i32::try_from(replacement.new_record.rotation_counter).map_err(|_| StoreError)?;
        let mut client = self.connect().await?;
        let transaction = client.transaction().await.map_err(|_| StoreError)?;
        let rows = transaction
            .query_typed(
                claim.statement(),
                &[
                    (&params[0], Type::TEXT),
                    (&params[1], Type::TEXT),
                    (&rotation_counter, Type::INT4),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        if rows.len() != 1 {
            transaction.rollback().await.map_err(|_| StoreError)?;
            return Ok(false);
        }
        if transaction
            .execute_typed(
                "INSERT INTO sessions (id, user_id, created_at, expires_at, rotation_counter, revoked) \
                 VALUES ($1, $2, $3, $4, $5, FALSE)",
                &[
                    (&replacement.new_record.id, Type::TEXT),
                    (&replacement.new_record.user_id, Type::TEXT),
                    (&created_at, Type::INT8),
                    (&expires_at, Type::INT8),
                    (&new_counter, Type::INT4),
                ],
            )
            .await
            .is_err()
        {
            transaction.rollback().await.map_err(|_| StoreError)?;
            return Err(StoreError);
        }
        transaction.commit().await.map_err(|_| StoreError)?;
        Ok(true)
        }, TOTAL_TIMEOUT_MS).await
    }

    async fn revoke_session(&self, id: &str) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                client
                    .execute_typed(
                        "UPDATE sessions SET revoked = TRUE WHERE id = $1",
                        &[(&id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn revoke_single_session(&self, id: &str, user_id: &str) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let claim = crate::session::SessionRevokeClaim::Single {
                    session_id: id,
                    user_id,
                };
                let rows = client
                    .query_typed(
                        claim.statement(),
                        &[(&id, Type::TEXT), (&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(rows.len() == 1)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn revoke_sessions_and_native_credentials(
        &self,
        user_id: &str,
        now: u64,
    ) -> Result<u64, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::credential_session_store::revoke_sessions_and_native_credentials(
                    &mut client,
                    user_id,
                    now,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn insert_subsonic_credential(
        &self,
        row: &crate::subsonic_lifecycle::PreparedCredential,
        session: Option<&crate::session::SessionClaims>,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                subsonic_pg::insert_for(&mut client, row, session).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }
    async fn subsonic_credentials_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::subsonic_lifecycle::ListedCredential>, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                subsonic_pg::list(&mut client, user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }
    async fn revoke_subsonic_credential(
        &self,
        id: &str,
        user_id: &str,
        now: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                subsonic_pg::revoke(&mut client, Some(id), user_id, now)
                    .await
                    .map(|count| count == 1)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }
    async fn revoke_all_subsonic_credentials(
        &self,
        user_id: &str,
        now: u64,
    ) -> Result<u64, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                subsonic_pg::revoke(&mut client, None, user_id, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    // --- Native REST credentials (ADR 0010, migration 0019) -------------------------------
    //
    // Every statement is parameterized; the secret itself never reaches the
    // database (only its HMAC plus the non-secret listing prefix). The
    // composite UNIQUE (pepper_version, key_hmac) is the lookup identity.

    async fn insert_native_credential(
        &self,
        row: &NativeCredentialRow,
        session_id: &str,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::credential_session_store::insert_native_credential(
                    &mut client,
                    row,
                    session_id,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn insert_service_credential(&self, row: &NativeCredentialRow) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::credential_session_store::insert_service_credential(&mut client, row).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    // Production grants the runtime role only (user_id, max_concurrent_streams) on this table (0073).
    async fn service_account_ids(&self) -> Result<Vec<String>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT user_id FROM service_accounts ORDER BY user_id LIMIT 32",
                        &[],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                rows.iter()
                    .map(|row| row.try_get(0).map_err(|_| StoreError))
                    .collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn native_credentials_for_user(
        &self,
        user_id: &str,
    ) -> Result<Vec<NativeCredentialRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let sql = format!(
                    "SELECT {NATIVE_REST_COLUMNS} FROM native_rest_credentials \
             WHERE user_id = $1 ORDER BY created_at, id"
                );
                let rows = client
                    .query_typed(&sql, &[(&user_id, Type::TEXT)])
                    .await
                    .map_err(|_| StoreError)?;
                rows.iter().map(native_credential_from_row).collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn native_credential_by_hmac(
        &self,
        pepper_version: u32,
        key_hmac: &str,
    ) -> Result<Option<NativeCredentialRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let sql = format!(
                    "SELECT {NATIVE_REST_COLUMNS} FROM native_rest_credentials \
             WHERE pepper_version = $1 AND key_hmac = $2"
                );
                let row = client
                    .query_typed_opt(
                        &sql,
                        &[
                            (
                                &i32::try_from(pepper_version).map_err(|_| StoreError)?,
                                Type::INT4,
                            ),
                            (&key_hmac, Type::TEXT),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                row.map(|row| native_credential_from_row(&row)).transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn revoke_native_credential(
        &self,
        id: &str,
        user_id: &str,
        now: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Owner-scoped and sticky: only a live row of this user
                // transitions; an already-revoked row keeps its timestamp.
                let transitioned = client
                    .execute_typed(
                        "UPDATE native_rest_credentials SET revoked_at = $3 \
                 WHERE id = $1 AND user_id = $2 AND revoked_at IS NULL",
                        &[
                            (&id, Type::TEXT),
                            (&user_id, Type::TEXT),
                            (&i64_of(now)?, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                if transitioned == 1 {
                    return Ok(true);
                }
                // No transition: report whether the row exists at all (unknown
                // and foreign ids both report false — no existence oracle).
                let exists = client
                    .query_typed_opt(
                        "SELECT id FROM native_rest_credentials WHERE id = $1 AND user_id = $2",
                        &[(&id, Type::TEXT), (&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(exists.is_some())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn record_native_credential_use(&self, id: &str, now: u64) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                client
                    .execute_typed(
                        "UPDATE native_rest_credentials SET last_used_at = $2 WHERE id = $1",
                        &[(&id, Type::TEXT), (&i64_of(now)?, Type::INT8)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Catalogue slice-1 reads. The statements live in
    /// `crate::catalogue` (shape-pinned there); these impls only bind and
    /// map. Collection bounds come from the catalogue constants, never
    /// literals, so the bound and the statement cannot drift apart. The
    /// pure-mirror reads below run on the mirror connection (ADR 0002 §1);
    /// the library read splits across both databases (see below).
    ///
    /// Read the app-side page, then batch the mirror lookups for its
    /// well-formed MBIDs. The mirror casts only values accepted by
    /// `enrichment_key`. [`crate::catalogue::assemble_library_rows`]
    /// preserves per-field NULL degradation.
    async fn catalogue_library(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::catalogue::LibraryDbRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Unnamed via `query_typed` (TWO-539, Hyperdrive pooled
                // backends).
                let limit = i64::try_from(crate::catalogue::CATALOGUE_MAX_PAGE_SIZE)
                    .map_err(|_| StoreError)?;
                let page = client
                    .query_typed(
                        crate::catalogue::library_page_statement(),
                        &[(&user_id, Type::TEXT), (&limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_library")
                    })?;
                let page: Vec<crate::catalogue::LibraryPageRow> = page
                    .iter()
                    .map(catalogue_library_page_from_row)
                    .collect::<Result<_, _>>()?;
                if page.is_empty() {
                    return Ok(Vec::new());
                }
                if self.mirror_binding == MirrorBinding::Unconfigured {
                    return Ok(crate::catalogue::assemble_library_rows(
                        &page,
                        &[],
                        &[],
                        &[],
                    ));
                }
                // Well-formed page MBIDs only, deduplicated: malformed
                // stored values never reach a mirror probe.
                let mut recording_mbids: Vec<String> = page
                    .iter()
                    .filter_map(|row| {
                        row.recording_mbid
                            .as_deref()
                            .and_then(crate::catalogue::enrichment_key)
                    })
                    .collect();
                recording_mbids.sort();
                recording_mbids.dedup();
                let mut release_mbids: Vec<String> = page
                    .iter()
                    .filter_map(|row| {
                        row.release_mbid
                            .as_deref()
                            .and_then(crate::catalogue::enrichment_key)
                    })
                    .collect();
                release_mbids.sort();
                release_mbids.dedup();
                let mirror = self.connect_mirror().await?;
                let rows = mirror
                    .query_typed(
                        crate::catalogue::library_enrichment_statement(),
                        &[
                            (&release_mbids, Type::TEXT_ARRAY),
                            (&recording_mbids, Type::TEXT_ARRAY),
                        ],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_library")
                    })?;
                let mut recordings = Vec::new();
                let mut tracks = Vec::new();
                let mut releases = Vec::new();
                for row in &rows {
                    match row.try_get("kind").map_err(|_| StoreError)? {
                        "recording" => recordings.push(catalogue_library_recording_from_row(row)?),
                        "track" => tracks.push(catalogue_library_track_from_row(row)?),
                        "release" => releases.push(catalogue_library_release_from_row(row)?),
                        _ => return Err(StoreError),
                    }
                }
                Ok(crate::catalogue::assemble_library_rows(
                    &page,
                    &recordings,
                    &tracks,
                    &releases,
                ))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn private_library(
        &self,
        user_id: &str,
        policy: &crate::private_listening::PrivateListening,
    ) -> Result<Option<Vec<crate::catalogue::LibraryEntry>>, StoreError> {
        Self::bounded(
            async {
                self.private_library_with_title_limit(
                    &*self.connect().await?,
                    user_id,
                    policy,
                    None,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Member-scoped artist collection: the caller's distinct member
    /// releases from the app ledger (the whole ledger, uncapped — capping
    /// the input at the page size drops artists whose releases sort past
    /// the cap), then the first page of exactly those releases' artists
    /// from the mirror. Shared deadline.
    async fn catalogue_artists(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::catalogue::ArtistDbRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Unnamed via `query_typed` (TWO-539, Hyperdrive pooled
                // backends).
                let limit = i64::try_from(crate::catalogue::CATALOGUE_MAX_PAGE_SIZE)
                    .map_err(|_| StoreError)?;
                let member = client
                    .query_typed(
                        crate::catalogue::catalogue_member_releases_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_artists")
                    })?;
                let member: Vec<crate::catalogue::MembershipReleaseRow> = member
                    .iter()
                    .map(catalogue_member_release_from_row)
                    .collect::<Result<_, _>>()?;
                let mut member_releases = crate::catalogue::member_release_mbids(&member);
                if let Some(policy) = self.art_library_policy() {
                    member_releases.extend(
                        crate::private_library::art_releases(&client, user_id, &policy).await?,
                    );
                }
                if member_releases.is_empty() {
                    return Ok(Vec::new());
                }
                self.require_mirror()?;
                let mirror = self.connect_mirror().await?;
                let statement_failed =
                    || self.statement_failed("api.db.statement_failed.catalogue_artists");
                let rows = mirror
                    .query_typed(
                        crate::catalogue::artists_list_statement(),
                        &[(&member_releases, Type::TEXT_ARRAY), (&limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| statement_failed())?;
                rows.iter().map(catalogue_artist_from_row).collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Member-scoped release collection: same membership input as
    /// [`Self::catalogue_artists`], then the first page of the member
    /// releases themselves.
    async fn catalogue_releases(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::catalogue::ReleaseWithGroup>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Unnamed via `query_typed` (TWO-539, Hyperdrive pooled
                // backends).
                let limit = i64::try_from(crate::catalogue::CATALOGUE_MAX_PAGE_SIZE)
                    .map_err(|_| StoreError)?;
                let member = client
                    .query_typed(
                        crate::catalogue::catalogue_member_releases_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_releases")
                    })?;
                let member: Vec<crate::catalogue::MembershipReleaseRow> = member
                    .iter()
                    .map(catalogue_member_release_from_row)
                    .collect::<Result<_, _>>()?;
                let mut member_releases = crate::catalogue::member_release_mbids(&member);
                if let Some(policy) = self.art_library_policy() {
                    member_releases.extend(
                        crate::private_library::art_releases(&client, user_id, &policy).await?,
                    );
                }
                if member_releases.is_empty() {
                    return Ok(Vec::new());
                }
                self.require_mirror()?;
                let mirror = self.connect_mirror().await?;
                let statement_failed =
                    || self.statement_failed("api.db.statement_failed.catalogue_releases");
                let rows = mirror
                    .query_typed(
                        crate::catalogue::releases_list_with_group_statement(),
                        &[(&member_releases, Type::TEXT_ARRAY), (&limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| statement_failed())?;
                rows.iter()
                    .map(catalogue_release_with_group_from_row)
                    .collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Member-scoped track-occurrence collection: the caller's distinct
    /// member (release, recording) pairs from the app ledger (the whole
    /// ledger, uncapped), then the mirror occurrences for exactly those
    /// pairs — the pair join admits no cross-release rows, so the bound
    /// applies to member occurrences, with exact-pair retention as the
    /// safety net.
    async fn catalogue_tracks(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::catalogue::TrackDbRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Unnamed via `query_typed` (TWO-539, Hyperdrive pooled
                // backends).
                let limit = i64::try_from(crate::catalogue::CATALOGUE_MAX_PAGE_SIZE)
                    .map_err(|_| StoreError)?;
                let member = client
                    .query_typed(
                        crate::catalogue::catalogue_member_track_pairs_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_tracks")
                    })?;
                let member: Vec<crate::catalogue::MembershipTrackPairRow> = member
                    .iter()
                    .map(catalogue_member_pair_from_row)
                    .collect::<Result<_, _>>()?;
                let member_pairs = crate::catalogue::member_pair_arrays(&member);
                if member_pairs.is_empty() {
                    return Ok(Vec::new());
                }
                self.require_mirror()?;
                let (pair_releases, pair_recordings) =
                    crate::catalogue::member_pair_columns(&member_pairs);
                let mirror = self.connect_mirror().await?;
                let statement_failed =
                    || self.statement_failed("api.db.statement_failed.catalogue_tracks");
                let rows = mirror
                    .query_typed(
                        crate::catalogue::tracks_list_statement(),
                        &[
                            (&pair_releases, Type::TEXT_ARRAY),
                            (&pair_recordings, Type::TEXT_ARRAY),
                            (&limit, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| statement_failed())?;
                let rows: Vec<crate::catalogue::TrackDbRow> = rows
                    .iter()
                    .map(catalogue_track_from_row)
                    .collect::<Result<_, _>>()?;
                Ok(crate::catalogue::retain_member_track_occurrences(
                    rows,
                    &member_pairs,
                ))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Keyset page over a bounded batch of `limit + 1` member releases at
    /// or after the cursor, then [`Self::mirror_track_page`].
    async fn catalogue_tracks_page(
        &self,
        user_id: &str,
        cursor: Option<&crate::catalogue::TrackCursor>,
        limit: usize,
    ) -> Result<crate::catalogue::TrackPage, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let after = cursor.map(|c| c.release_mbid.clone());
                let releases = i64::try_from(limit + 1).map_err(|_| StoreError)?;
                let member = client
                    .query_typed(
                        crate::catalogue::catalogue_member_pair_batch_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&after, Type::TEXT),
                            (&releases, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_tracks")
                    })?;
                let member: Vec<crate::catalogue::MembershipTrackPairRow> = member
                    .iter()
                    .map(catalogue_member_pair_from_row)
                    .collect::<Result<_, _>>()?;
                let mut batch: Vec<&str> = member.iter().map(|m| m.release_mbid.as_str()).collect();
                batch.dedup();
                let pairs = crate::catalogue::member_pair_arrays(&member);
                let mut page = self.mirror_track_page(&pairs, cursor, limit).await?;
                if page.next.is_none() && batch.len() > limit {
                    page.next = batch
                        .last()
                        .and_then(|r| crate::catalogue::after_release(r));
                }
                Ok(page)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Per-track read: the caller's member releases carrying the
    /// recording, then the first mirror occurrence of those exact pairs.
    async fn catalogue_track(
        &self,
        user_id: &str,
        recording_mbid: &str,
    ) -> Result<Option<crate::catalogue::TrackDbRow>, StoreError> {
        Self::bounded(
            async {
                let Some(key) = crate::catalogue::enrichment_key(recording_mbid) else {
                    return Ok(None);
                };
                let client = self.connect().await?;
                let member = client
                    .query_typed(
                        crate::catalogue::catalogue_member_recording_pairs_statement(),
                        &[(&user_id, Type::TEXT), (&key, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_tracks")
                    })?;
                let member: Vec<crate::catalogue::MembershipTrackPairRow> = member
                    .iter()
                    .map(catalogue_member_pair_from_row)
                    .collect::<Result<_, _>>()?;
                let pairs = crate::catalogue::member_pair_arrays(&member);
                let page = self.mirror_track_page(&pairs, None, 1).await?;
                Ok(page.rows.into_iter().next())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn catalogue_search(
        &self,
        query: &crate::catalogue_search::SearchQuery,
        only: Option<&[String]>,
    ) -> Result<crate::catalogue_search::SearchResults, StoreError> {
        Self::bounded(
            async {
                // What the caller can play is theirs alone: never cached.
                let path = format!("search/{}", query.cache_key());
                let key = catalogue_cache::key(self.env.as_ref(), &path).filter(|_| only.is_none());
                if let Some(found) = catalogue_cache::get(key.as_deref()).await {
                    return Ok(found);
                }
                self.require_mirror()?;
                let mut mirror = self.connect_mirror().await?;
                let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                let search = async {
                    crate::catalogue_search::search_mirror(&tx, query, only)
                        .await
                        .inspect_err(|_| {
                            self.statement_failed("api.db.statement_failed.catalogue_search");
                        })
                };
                // Polled in order, so the timeout is sent ahead of the searches.
                let timeout = async {
                    tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                        .await
                        .map_err(|_| StoreError)
                };
                let (_, mut found) = futures_util::future::try_join(timeout, search).await?;
                self.attach_credits(&tx, &mut found.tracks).await;
                drop(tx);
                let ttl = catalogue_cache::SEARCH_TTL_SECS;
                catalogue_cache::put(key.as_deref(), ttl, &found).await;
                Ok(found)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// The words are in the app database, the tracks in the mirror. Never
    /// cached: a takedown must hide a hit at once.
    async fn search_lyrics(
        &self,
        query: &crate::lyrics_search::LyricsQuery,
        only: Option<&[String]>,
    ) -> Result<Vec<crate::lyrics_search::LyricsHit>, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                let found = crate::lyrics_search::matches(&*db, query, only)
                    .await
                    .inspect_err(|_| {
                        self.statement_failed("api.db.statement_failed.search_lyrics");
                    })?;
                if found.is_empty() {
                    return Ok(Vec::new());
                }
                self.require_mirror()?;
                let mirror = self.connect_mirror().await?;
                let mut hits = crate::lyrics_search::with_tracks(&mirror, found)
                    .await
                    .inspect_err(|_| {
                        self.statement_failed("api.db.statement_failed.search_lyrics");
                    })?;
                self.attach_credits(&mirror, &mut hits).await;
                Ok(hits)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn radio_ingested(
        &self,
    ) -> Result<Vec<(String, Option<crate::radio::Candidate>)>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::radio_cache::ingested(&client)
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.radio_ingested"))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn radio_pool(
        &self,
        seeds: &[crate::radio::Seed],
        recordings: &[String],
    ) -> Result<Option<crate::radio::Pool>, StoreError> {
        Self::bounded(
            async {
                self.require_mirror()?;
                let mut mirror = self.connect_mirror().await?;
                let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                crate::radio_mirror::read(&tx, seeds, recordings)
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.radio");
                        StoreError
                    })
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn radio_store(&self, songs: &[crate::radio::Candidate]) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::radio_cache::store(&client, songs)
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.radio_store"))
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// The catalogue part is shared, so it is cached per colo by the
    /// normalised query; a hit never opens a mirror connection.
    async fn catalogue_suggest(
        &self,
        query: &crate::catalogue_suggest::SuggestQuery,
        only: Option<&[String]>,
    ) -> Result<Vec<crate::catalogue_suggest::Suggestion>, StoreError> {
        Self::bounded(
            async {
                // What the caller can play is theirs alone: never cached.
                let key = suggest_cache::key(&query.q);
                let cache = only.is_none().then_some(key.as_str());
                if let Some(hit) = catalogue_cache::get(cache).await {
                    return Ok(hit);
                }
                self.require_mirror()?;
                let mut mirror = self.connect_mirror().await?;
                let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(suggest_cache::BUDGET_MS)
                    .await
                    .map_err(|_| StoreError)?;
                let mut found = crate::catalogue_suggest::suggest_mirror(&tx, query, only)
                    .await
                    .inspect_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_suggest");
                    })?;
                self.attach_credits(&tx, &mut found).await;
                catalogue_cache::put(cache, suggest_cache::TTL_SECONDS, &found).await;
                Ok(found)
            },
            suggest_cache::BUDGET_MS,
        )
        .await
    }

    /// Everything but `available` is shared, so the feed for everyone is cached
    /// per colo by the normalised query; a hit never opens a mirror connection.
    /// A followed-artists feed is read straight from the mirror: a member's
    /// follows never reach a cache key.
    async fn new_releases(
        &self,
        query: &crate::catalogue_new_releases::NewReleasesQuery,
    ) -> Result<crate::catalogue_new_releases::Feed, StoreError> {
        Self::bounded(
            async {
                let path = format!("new-releases/{}", query.cache_key());
                let key = catalogue_cache::key(self.env.as_ref(), &path)
                    .filter(|_| query.artists.is_empty());
                if let Some(found) = catalogue_cache::get(key.as_deref()).await {
                    return Ok(found);
                }
                self.require_mirror()?;
                let mut mirror = self.connect_mirror().await?;
                let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                let found = crate::catalogue_new_releases::read(&tx, query)
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.new_releases");
                        StoreError
                    })?;
                drop(tx);
                catalogue_cache::put(key.as_deref(), catalogue_cache::PAGE_TTL_SECS, &found).await;
                Ok(found)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// The page is shared catalogue data, cached per colo; a read scoped to what
    /// the caller can play is theirs alone and goes straight to the mirror.
    async fn catalogue_page(
        &self,
        kind: crate::catalogue_detail::Kind,
        mbid: &str,
        only: Option<&[String]>,
    ) -> Result<Option<crate::catalogue_detail::Page>, StoreError> {
        let slug = match kind {
            crate::catalogue_detail::Kind::Artist => "artist-page",
            crate::catalogue_detail::Kind::ReleaseGroup => "release-group-page",
        };
        let key = mirror_page_key(self.env.as_ref(), slug, mbid).filter(|_| only.is_none());
        Self::bounded(
            async {
                catalogue_cache::through(key.as_deref(), catalogue_cache::PAGE_TTL_SECS, async {
                    self.require_mirror()?;
                    let mut mirror = self.connect_mirror().await?;
                    let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                    tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                        .await
                        .map_err(|_| StoreError)?;
                    crate::catalogue_detail::read(&tx, kind, mbid, only)
                        .await
                        .map_err(|_| {
                            self.statement_failed("api.db.statement_failed.catalogue_page");
                            StoreError
                        })
                })
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn artist_extras(
        &self,
        mbid: &str,
    ) -> Result<Option<crate::catalogue_artist_extras::About>, StoreError> {
        let key = mirror_page_key(self.env.as_ref(), "artist-about", mbid);
        Self::bounded(
            async {
                catalogue_cache::through(key.as_deref(), catalogue_cache::PAGE_TTL_SECS, async {
                    self.require_mirror()?;
                    let mut mirror = self.connect_mirror().await?;
                    let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                    tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                        .await
                        .map_err(|_| StoreError)?;
                    crate::catalogue_artist_extras::read_extras(&tx, mbid)
                        .await
                        .map_err(|_| {
                            self.statement_failed("api.db.statement_failed.artist_extras");
                            StoreError
                        })
                })
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn artist_pick_candidates(
        &self,
        mbid: &str,
    ) -> Result<Option<crate::catalogue_artist_extras::PickCandidates>, StoreError> {
        let key = mirror_page_key(self.env.as_ref(), "artist-pick", mbid);
        Self::bounded(
            async {
                catalogue_cache::through(key.as_deref(), catalogue_cache::PAGE_TTL_SECS, async {
                    self.require_mirror()?;
                    let mut mirror = self.connect_mirror().await?;
                    let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                    tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                        .await
                        .map_err(|_| StoreError)?;
                    async {
                        crate::catalogue_artist_extras::read_pick_candidates(&tx, mbid)
                            .await
                            .map_err(|_| {
                                self.statement_failed(
                                    "api.db.statement_failed.artist_pick_candidates",
                                );
                                StoreError
                            })
                    }
                    .await
                })
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(feature = "browser-playback-worker"))]
    async fn chart_tracks(
        &self,
        chart: crate::catalogue_charts::Chart,
        now: u64,
    ) -> Result<crate::catalogue_charts::Candidates<crate::catalogue_search::TrackHit>, StoreError>
    {
        use crate::catalogue_charts as charts;
        Self::bounded(
            async {
                let key = catalogue_cache::key(self.env.as_ref(), &chart.cache_path());
                if let Some(found) = catalogue_cache::get(key.as_deref()).await {
                    return Ok(found);
                }
                self.require_mirror()?;
                let (app, mirror) = (self.connect().await?, self.connect_mirror().await?);
                let found = charts::read_tracks(&app, &mirror, chart, now)
                    .await
                    .inspect_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_charts");
                    })?;
                catalogue_cache::put(key.as_deref(), charts::CACHE_TTL_SECS, &found).await;
                Ok(found)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn artist_section(
        &self,
        mbid: &str,
        section: crate::catalogue_artist_extras::Section,
    ) -> Result<Option<crate::catalogue_artist_extras::SectionPage>, StoreError> {
        let slug = format!("artist-section-{section:?}");
        let key = mirror_page_key(self.env.as_ref(), &slug, mbid);
        Self::bounded(
            async {
                catalogue_cache::through(key.as_deref(), catalogue_cache::PAGE_TTL_SECS, async {
                    self.require_mirror()?;
                    let mut mirror = self.connect_mirror().await?;
                    let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                    tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                        .await
                        .map_err(|_| StoreError)?;
                    crate::catalogue_artist_extras::read_section(&tx, mbid, section)
                        .await
                        .map_err(|_| {
                            self.statement_failed("api.db.statement_failed.artist_section");
                            StoreError
                        })
                })
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn artist_pick(&self, track_ids: &[String]) -> Result<Option<String>, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                crate::catalogue_artist_extras::read_pick(&db, track_ids)
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.artist_pick");
                        StoreError
                    })
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(feature = "browser-playback-worker"))]
    async fn catalogue_extra(
        &self,
        extra: &crate::catalogue_extras::Extra,
    ) -> Result<Option<serde_json::Value>, StoreError> {
        let key = catalogue_cache::key(
            self.env.as_ref(),
            &format!("extra/{}", catalogue_cache::segment(&format!("{extra:?}"))),
        );
        Self::bounded(
            async {
                catalogue_cache::through(key.as_deref(), catalogue_cache::PAGE_TTL_SECS, async {
                    self.require_mirror()?;
                    let mut mirror = self.connect_mirror().await?;
                    let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                    tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                        .await
                        .map_err(|_| StoreError)?;
                    crate::catalogue_extras::read(&tx, extra)
                        .await
                        .map_err(|_| {
                            self.statement_failed("api.db.statement_failed.catalogue_extra");
                            StoreError
                        })
                })
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(feature = "browser-playback-worker"))]
    async fn chart_albums(
        &self,
        chart: crate::catalogue_charts::Chart,
        now: u64,
    ) -> Result<crate::catalogue_charts::Candidates<crate::catalogue_search::AlbumHit>, StoreError>
    {
        use crate::catalogue_charts as charts;
        Self::bounded(
            async {
                let key = catalogue_cache::key(self.env.as_ref(), &chart.cache_path());
                if let Some(found) = catalogue_cache::get(key.as_deref()).await {
                    return Ok(found);
                }
                self.require_mirror()?;
                let (app, mirror) = (self.connect().await?, self.connect_mirror().await?);
                let found = charts::read_albums(&app, &mirror, chart, now)
                    .await
                    .inspect_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_charts");
                    })?;
                catalogue_cache::put(key.as_deref(), charts::CACHE_TTL_SECS, &found).await;
                Ok(found)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    /// Titles are shared catalogue data, so the shown tracks of an artist page
    /// are cached per colo by the list asked for.
    async fn catalogue_titles(
        &self,
        wanted: &[String],
    ) -> Result<crate::catalogue_detail::Titles, StoreError> {
        let key = catalogue_cache::key(
            self.env.as_ref(),
            &format!(
                "titles/{}",
                catalogue_cache::segment(&wanted.join(",").to_ascii_lowercase())
            ),
        );
        let found = Self::bounded(
            async {
                catalogue_cache::through(key.as_deref(), catalogue_cache::PAGE_TTL_SECS, async {
                    self.require_mirror()?;
                    let db = self.connect_mirror().await?;
                    crate::catalogue_detail::titles(&db, wanted)
                        .await
                        .map(Some)
                        .map_err(|_| {
                            self.statement_failed("api.db.statement_failed.catalogue_titles");
                            StoreError
                        })
                })
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await?;
        Ok(found.unwrap_or_default())
    }

    async fn play_counts(
        &self,
        shown: &[String],
        artist: &[String],
        since: u64,
    ) -> Result<crate::play_counts::Plays, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                crate::play_counts::read(&db, shown, artist, i64_of(since)?)
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.play_counts");
                        StoreError
                    })
            },
            crate::play_counts::READ_TIMEOUT_MS,
        )
        .await
    }

    async fn daylist_history(
        &self,
        user_id: &str,
        from: i64,
        until: i64,
    ) -> Result<Vec<crate::daylist_plan::Play>, StoreError> {
        Self::bounded(
            async {
                let db = self.connect().await?;
                crate::play_counts::history(&db, user_id, from, until)
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.daylist_history");
                        StoreError
                    })
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn mirror_tracks(
        &self,
        mbids: &[String],
    ) -> Result<Vec<crate::catalogue::TrackDbRow>, StoreError> {
        Self::bounded(
            async {
                self.require_mirror()?;
                let db = self.connect_mirror().await?;
                let rows = db
                    .query_typed(
                        crate::catalogue::recordings_occurrence_statement(),
                        &[(&mbids, Type::TEXT_ARRAY)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_tracks")
                    })?;
                rows.iter().map(catalogue_track_from_row).collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn member_mix_candidates(
        &self,
        user_id: &str,
        now: u64,
        follow: &[String],
    ) -> Result<crate::mixes::Candidates, StoreError> {
        use crate::{mixes, mixes_store};
        Self::bounded(
            async {
                let app = self.connect().await?;
                let fail = |event: &str| {
                    let event = event.to_owned();
                    move |_| self.statement_failed(&event)
                };
                let history = mixes_store::history(&app, user_id, now)
                    .await
                    .map_err(fail("api.db.statement_failed.mix_history"))?;
                let mut marks = mixes_store::marks(&app, user_id, now)
                    .await
                    .map_err(fail("api.db.statement_failed.mix_marks"))?;
                // Songs and artists the member hid; the web app only skips them at play time.
                marks.extend(
                    self.hidden_rows(&app, user_id)
                        .await?
                        .into_iter()
                        .map(|row| match row.kind.as_str() {
                            "artist" => mixes::Mark::BlockArtist(row.mbid),
                            _ => mixes::Mark::BlockTrack(row.mbid),
                        }),
                );
                let known = mixes::known_recordings(&history, &marks);
                let mut candidates = mixes::Candidates::new(history, marks, follow.to_vec());
                self.require_mirror()?;
                let mut mirror = self.connect_mirror().await?;
                let tx = mirror.read_only_snapshot().await.map_err(|_| StoreError)?;
                tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
                    .await
                    .map_err(|_| StoreError)?;
                let mut facts = mixes_store::songs(&tx, &known)
                    .await
                    .map_err(fail("api.db.statement_failed.mix_songs"))?;
                candidates.add_songs(known.iter().filter_map(|mbid| facts.remove(mbid)));
                let more = mixes_store::more_songs(
                    &tx,
                    &mixes::wanted_artists(&candidates),
                    mixes::recent_year(now),
                )
                .await
                .map_err(fail("api.db.statement_failed.mix_more_songs"))?;
                candidates.add_songs(more);
                Ok(candidates)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn service_catalogue_tracks(
        &self,
        user_id: &str,
        credential: &str,
        policy: &crate::private_listening::PrivateListening,
        query: crate::private_library::ServiceTrackQuery<'_>,
    ) -> Result<Option<crate::catalogue::TrackPage>, StoreError> {
        use crate::{catalogue, private_library};
        Self::bounded(
            async {
                let db = self.connect().await?;
                if crate::private_playback::browser::service_streams(&db, user_id, false)
                    .await?
                    .is_none()
                {
                    return Ok(None);
                }
                let Some(settings) = self
                    .env
                    .as_ref()
                    .and_then(private_browser_worker::Settings::load)
                else {
                    return Ok(Some(catalogue::TrackPage {
                        rows: Vec::new(),
                        next: None,
                    }));
                };
                let mut rows: Vec<_> = private_library::service_tracks(
                    &db,
                    user_id,
                    credential,
                    policy,
                    settings.scope(),
                    private_library::ServiceTrackQuery {
                        limit: query.limit.map(|limit| limit + 1),
                        ..query
                    },
                )
                .await?
                .into_iter()
                .map(|(_, row)| row)
                .collect();
                if self.mirror_binding == MirrorBinding::Configured && !rows.is_empty() {
                    let pairs = rows
                        .iter()
                        .map(|row| (row.release_mbid.clone(), row.recording_mbid.clone()))
                        .collect::<Vec<_>>();
                    if let Ok(metadata) = self.mirror_track_page(&pairs, None, rows.len()).await {
                        for row in &mut rows {
                            if let Some(found) = metadata.rows.iter().find(|found| {
                                found.release_mbid == row.release_mbid
                                    && found.recording_mbid == row.recording_mbid
                            }) {
                                row.release_title.clone_from(&found.release_title);
                                row.artist_mbid.clone_from(&found.artist_mbid);
                                row.artist_name.clone_from(&found.artist_name);
                            }
                        }
                    }
                }
                let page_size = query.limit.unwrap_or(rows.len());
                catalogue::cut_track_page(rows, page_size)
                    .map(Some)
                    .ok_or(StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(target_arch = "wasm32")]
    async fn track_lyrics(
        &self,
        user_id: &str,
        id: &str,
        policy: Option<&crate::private_listening::PrivateListening>,
    ) -> Result<crate::lyrics::Lookup, StoreError> {
        use crate::{
            catalogue::VARIOUS_ARTISTS_MBID,
            lyrics::{Lookup, Signature},
            lyrics_store,
        };
        Self::bounded(
            async {
                let mut db = self.connect().await?;
                let private = if let Some(policy) = policy.filter(|p| p.library_scope.is_some()) {
                    let Some(rows) =
                        crate::private_library::page(&*db, user_id, policy, None, Some(id)).await?
                    else {
                        return Ok(Lookup::Missing);
                    };
                    match rows.into_iter().next() {
                        Some(entry) => Some(entry),
                        None => {
                            crate::private_library::recording_entry(&*db, user_id, policy, id)
                                .await?
                        }
                    }
                } else {
                    None
                };
                // A recording MBID names a publication, whose track id keys the cache and takedowns.
                let key_id = private
                    .as_ref()
                    .map_or(id, |entry| entry.id.as_str())
                    .to_owned();
                let track = if let Some(entry) = private {
                    let pair = entry
                        .release_mbid
                        .zip(entry.recording_mbids.into_iter().next());
                    match pair.filter(|_| self.mirror_binding == MirrorBinding::Configured) {
                        Some(pair) => self
                            .mirror_track_page(&[pair], None, 1)
                            .await?
                            .rows
                            .into_iter()
                            .next()
                            .map(|mut row| {
                                row.duration_ms = entry.duration_ms;
                                row
                            }),
                        None => None,
                    }
                } else {
                    let Some(track) = self.catalogue_track(user_id, id).await? else {
                        return Ok(Lookup::Missing);
                    };
                    Some(track)
                };
                let track = match track {
                    Some(row) if row.artist_mbid.as_deref() == Some(VARIOUS_ARTISTS_MBID) => {
                        let mirror = self.connect_mirror().await?;
                        let credited = crate::track_requests::resolve_target_on(
                            &mirror,
                            crate::track_requests::TargetKind::Recording,
                            &row.recording_mbid,
                        )
                        .await?
                        .and_then(|target| target.artist_name);
                        Some(Signature::for_recording_credit(row, credited))
                    }
                    other => other,
                };
                // The route id may be a publication track id; search finds songs by recording.
                let recording = track
                    .as_ref()
                    .and_then(|row| crate::catalogue::enrichment_key(&row.recording_mbid))
                    .unwrap_or_else(|| id.to_owned());
                let signature = track.as_ref().and_then(Signature::new);
                let key = signature.as_ref().map(Signature::key).unwrap_or_default();
                if let Some(cached) = lyrics_store::read(&*db, &key_id, &key).await? {
                    return Ok(cached);
                }
                let Some(signature) = signature else {
                    return Ok(Lookup::Missing);
                };
                with_deadline(
                    lyrics_store::fill(&mut *db, &key_id, &recording, &key, &signature),
                    5_500,
                    StoreError,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(target_arch = "wasm32")]
    async fn remove_lyrics(
        &self,
        id: &str,
        actor: &str,
        takedown: &crate::lyrics::Takedown,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let mut db = self.connect().await?;
                let tx = db.read_committed().await.map_err(|_| StoreError)?;
                let removed = crate::lyrics_store::remove(&tx, id, actor, takedown).await?;
                tx.commit().await.map_err(|_| StoreError)?;
                Ok(removed)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn catalogue_release(
        &self,
        mbid: &str,
    ) -> Result<Option<crate::catalogue::ReleaseWithGroup>, StoreError> {
        Self::bounded(
            async {
                self.require_mirror()?;
                let mirror = self.connect_mirror().await?;
                // Unnamed via `query_typed` (TWO-539, Hyperdrive pooled
                // backends).
                let rows = mirror
                    .query_typed(
                        crate::catalogue::release_read_statement(),
                        &[(&mbid, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_release")
                    })?;
                // `query_opt`'s rule: more than one row is an error (the
                // read is by primary key, so this is unreachable).
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first()
                    .map(catalogue_release_with_group_from_row)
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn catalogue_release_tracks(
        &self,
        mbid: &str,
    ) -> Result<Vec<crate::catalogue::ReleaseTrackDbRow>, StoreError> {
        Self::bounded(
            async {
                self.require_mirror()?;
                let mirror = self.connect_mirror().await?;
                let limit = i64::from(crate::catalogue::CATALOGUE_RELEASE_TRACKS_MAX);
                let rows = mirror
                    .query_typed(
                        crate::catalogue::release_tracks_statement(),
                        &[(&mbid, Type::TEXT), (&limit, Type::INT8)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_release_tracks")
                    })?;
                rows.iter().map(catalogue_release_track_from_row).collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn is_service_account(&self, user_id: &str) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT 1 FROM service_accounts WHERE user_id = $1",
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                Ok(!rows.is_empty())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn mirror_track(
        &self,
        recording_mbid: &str,
    ) -> Result<Option<crate::catalogue::TrackDbRow>, StoreError> {
        Self::bounded(
            async {
                let path = format!("recording/{}", recording_mbid.to_ascii_lowercase());
                let key = catalogue_cache::key(self.env.as_ref(), &path);
                if let Some(row) = catalogue_cache::get(key.as_deref()).await {
                    return Ok(Some(row));
                }
                self.require_mirror()?;
                let mirror = self.connect_mirror().await?;
                let rows = mirror
                    .query_typed(
                        crate::catalogue::recording_occurrence_statement(),
                        &[(&recording_mbid, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_tracks")
                    })?;
                let row = rows.first().map(catalogue_track_from_row).transpose()?;
                // An unknown recording is not kept.
                if let Some(row) = &row {
                    let ttl = catalogue_cache::LOOKUP_TTL_SECS;
                    catalogue_cache::put(key.as_deref(), ttl, row).await;
                }
                Ok(row)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn mirror_credits(
        &self,
        recordings: &[String],
    ) -> Result<crate::catalogue_credit::Credits, StoreError> {
        Self::bounded(
            async {
                self.require_mirror()?;
                let mirror = self.connect_mirror().await?;
                let wanted: Vec<&str> = recordings.iter().map(String::as_str).collect();
                crate::catalogue_credit::Credits::read(&mirror, &wanted)
                    .await
                    .inspect_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_credit");
                    })
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn mirror_credit(
        &self,
        recording_mbid: &str,
    ) -> Result<Option<crate::catalogue_credit::Credit>, StoreError> {
        Self::bounded(
            async {
                let path = format!("credit/{recording_mbid}");
                let key = catalogue_cache::key(self.env.as_ref(), &path);
                if let Some(credit) = catalogue_cache::get(key.as_deref()).await {
                    return Ok(Some(credit));
                }
                self.require_mirror()?;
                let mirror = self.connect_mirror().await?;
                let credits = crate::catalogue_credit::Credits::read(&mirror, &[recording_mbid])
                    .await
                    .inspect_err(|_| {
                        self.statement_failed("api.db.statement_failed.catalogue_credit");
                    })?;
                // A recording with no rows may be loaded later: not kept.
                let credit = credits.get(recording_mbid).cloned();
                if let Some(credit) = &credit {
                    let ttl = catalogue_cache::LOOKUP_TTL_SECS;
                    catalogue_cache::put(key.as_deref(), ttl, credit).await;
                }
                Ok(credit)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn account_deleting(&self, user_id: &str) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Keep the session-path probe unnamed through Hyperdrive.
                let row = client
                    .query_typed_opt(
                        crate::account_deletion::ACCOUNT_DELETING_PROBE_SQL,
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                match row {
                    Some(row) => row.try_get("deleting").map_err(|_| StoreError),
                    // The user row is gone (erased or reaped): not a fenced
                    // write, so the handler keeps its generic failure.
                    None => Ok(false),
                }
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn claim_webhook_event(&self, event_id: &str) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // First claim wins: one row on insert, none on a retried
                // delivery (`ON CONFLICT DO NOTHING`), so duplicates ack
                // 200 with no state change.
                let rows = client
                    .query_typed(
                        crate::billing_reconcile::claim_webhook_event_statement(),
                        &[(&event_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.claim_webhook_event")
                    })?;
                Ok(rows.len() == 1)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn release_webhook_event(&self, event_id: &str) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Best-effort release of a claim whose handling failed
                // mid-reconcile: deleting the row lets the retried delivery
                // reprocess instead of acking 200 on a consumed claim.
                client
                    .query_typed(
                        crate::billing_reconcile::release_webhook_event_statement(),
                        &[(&event_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.release_webhook_event")
                    })?;
                Ok(())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn load_reconcile_input(
        &self,
        user_id: &str,
        target_subscription_id: Option<&str>,
    ) -> Result<crate::billing_reconcile::ReconcileInput, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                self.load_reconcile_input_on(&client, user_id, target_subscription_id)
                    .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn user_for_stripe_customer(
        &self,
        customer_id: &str,
    ) -> Result<Option<String>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::billing_reconcile::reconcile_user_by_customer_select_statement(),
                        &[(&customer_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.user_for_stripe_customer")
                    })?;
                // `query_opt`'s rule: more than one row is an error (the
                // UNIQUE on `stripe_customer_id` says this never happens).
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first()
                    .map(|row| row.try_get("user_id").map_err(|_| StoreError))
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(not(all(target_arch = "wasm32", feature = "billing-owned-wasm-test")))]
    async fn store_reconcile_outcome(
        &self,
        user_id: &str,
        outcome: &crate::billing_reconcile::ReconcileOutcome,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let failed =
                    || self.statement_failed("api.db.statement_failed.store_reconcile_outcome");
                let mut client = self.connect().await?;
                let transaction = client.transaction().await.map_err(|_| failed())?;
                // One transaction under the per-user advisory lock: coverage
                // advances monotonically while history inserts converge on
                // the invoice id — duplicates and out-of-order replays land
                // the same stored state.
                transaction
                    .query_typed(
                        crate::billing_reconcile::reconcile_lock_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| failed())?;
                let row = &outcome.row;
                transaction
                    .query_typed(
                        crate::billing_reconcile::store_reconciled_subscription_statement(),
                        &[
                            (&user_id, Type::TEXT),
                            (&row.stripe_subscription_id, Type::TEXT),
                            (&row.stripe_customer_id, Type::TEXT),
                            (&row.stripe_item_id, Type::TEXT),
                            (&row.stripe_price_id, Type::TEXT),
                            (&row.plan_id, Type::TEXT),
                            (&row.status, Type::TEXT),
                            (&row.current_period_end_unix, Type::INT8),
                            (&row.cancel_at_period_end, Type::BOOL),
                            (&row.paid_through_unix, Type::INT8),
                            (&row.paid_invoice_id, Type::TEXT),
                            (&row.grace_until_unix, Type::INT8),
                            (&outcome.read_anchor, Type::TEXT),
                            (&outcome.read_plan, Type::TEXT),
                            (&outcome.explicit_stale, Type::BOOL),
                        ],
                    )
                    .await
                    .map_err(|_| failed())?;
                for history in &outcome.history {
                    let (starts, ends) = history.coverage_bounds();
                    transaction
                        .query_typed(
                            crate::billing_reconcile::insert_paid_invoice_history_statement(),
                            &[
                                (&user_id, Type::TEXT),
                                (&history.stripe_invoice_id, Type::TEXT),
                                (&history.stripe_subscription_id, Type::TEXT),
                                (&history.plan_id, Type::TEXT),
                                (&history.period_start_unix, Type::INT8),
                                (&history.period_end_unix, Type::INT8),
                                (&history.amount_cents, Type::INT8),
                                (&history.currency, Type::TEXT),
                                (&history.paid_at_unix, Type::INT8),
                                (&starts, Type::INT8_ARRAY),
                                (&ends, Type::INT8_ARRAY),
                            ],
                        )
                        .await
                        .map_err(|_| failed())?;
                }
                transaction.commit().await.map_err(|_| failed())?;
                Ok(())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    async fn store_reconcile_outcome(
        &self,
        user_id: &str,
        outcome: &crate::billing_reconcile::ReconcileOutcome,
    ) -> Result<(), StoreError> {
        let user_id = user_id.to_owned();
        let outcome = outcome.clone();
        self.store_reconcile_owned(
            user_id,
            outcome,
            crate::billing_transaction_sql::ReconcileProbe::None,
        )
        .await
    }

    async fn store_paid_reconcile_outcome(
        &self,
        user_id: &str,
        outcome: &crate::billing_reconcile::ReconcileOutcome,
    ) -> Result<(), StoreError> {
        self.store_reconcile_owned_inner(
            user_id.to_owned(),
            outcome.clone(),
            true,
            #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
            crate::billing_transaction_sql::ReconcileProbe::None,
        )
        .await
    }

    async fn open_checkout_operation(
        &self,
        user_id: &str,
    ) -> Result<Option<crate::billing_reconcile::StoredCheckoutOp>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::billing_reconcile::open_checkout_operation_select_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.open_checkout_operation")
                    })?;
                // `query_opt`'s rule: more than one row is an error (the
                // partial unique admits at most one open flight per user).
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first().map(Self::checkout_op_from_row).transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn create_checkout_operation(
        &self,
        op_id: &str,
        user_id: &str,
        price_id: &str,
        customer_id: Option<&str>,
    ) -> Result<crate::billing_reconcile::CreateOpOutcome, StoreError> {
        Self::bounded(
            async {
                let failed =
                    || self.statement_failed("api.db.statement_failed.create_checkout_operation");
                let mut client = self.connect().await?;
                let transaction = client.read_committed().await.map_err(|_| failed())?;
                transaction
                    .query_typed(
                        crate::billing_reconcile::reconcile_lock_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| failed())?;
                // The operation id is its own request key (fresh UUID per
                // attempt, never reused across attempts); the partial
                // unique — not this key — arbitrates the race.
                let payload = crate::billing_reconcile::checkout_operation_payload(price_id, None);
                let rows = transaction
                    .query_typed(
                        crate::billing_reconcile::create_checkout_operation_statement(),
                        &[
                            (&op_id, Type::TEXT),
                            (&user_id, Type::TEXT),
                            (&op_id, Type::TEXT),
                            (&payload, Type::TEXT),
                        ],
                    )
                    .await
                    .map_err(|_| failed())?;
                if rows.len() == 1 {
                    // Winner: bind the Stripe customer to the account, but
                    // only when unbound — an existing binding is never
                    // overwritten by a racing second customer create.
                    if let Some(customer) = customer_id {
                        transaction
                            .query_typed(
                                crate::billing_reconcile::bind_account_customer_statement(),
                                &[(&user_id, Type::TEXT), (&customer, Type::TEXT)],
                            )
                            .await
                            .map_err(|_| failed())?;
                    }
                    transaction.commit().await.map_err(|_| failed())?;
                    return Ok(crate::billing_reconcile::CreateOpOutcome::Created(
                        crate::billing_reconcile::StoredCheckoutOp {
                            id: op_id.to_string(),
                            user_id: user_id.to_string(),
                            state: "pending".to_string(),
                            price_id: Some(price_id.to_string()),
                            session_id: None,
                            subscription_id: None,
                            replayable: true,
                        },
                    ));
                }
                // Loser: converge on the winner's row (same operation id,
                // hence the same Stripe idempotency key) instead of
                // minting a second subscription.
                let winner = transaction
                    .query_typed(
                        crate::billing_reconcile::open_checkout_operation_select_statement(),
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| failed())?;
                if winner.len() > 1 {
                    return Err(StoreError);
                }
                let winner = winner
                    .first()
                    .map(Self::checkout_op_from_row)
                    .transpose()?
                    .map(crate::billing_reconcile::CreateOpOutcome::Existing)
                    .ok_or(StoreError)?;
                transaction.commit().await.map_err(|_| failed())?;
                Ok(winner)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn checkout_operation_by_id(
        &self,
        op_id: &str,
    ) -> Result<Option<crate::billing_reconcile::StoredCheckoutOp>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        crate::billing_reconcile::checkout_operation_by_id_select_statement(),
                        &[(&op_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.checkout_operation_by_id")
                    })?;
                // `query_opt`'s rule: more than one row is an error (the
                // operation id is the primary key).
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first().map(Self::checkout_op_from_row).transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn update_checkout_operation(
        &self,
        op_id: &str,
        state: &str,
        price_id: &str,
        session_id: Option<&str>,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Conditional mark (the statement only touches unresolved
                // rows): a mark that lands after a deliberate supersede
                // reports `false` instead of resurrecting the retired row.
                // The session already exists under the operation's
                // idempotency key, so a lost mark only costs a retrieve on
                // the next attempt — never a duplicate.
                let payload =
                    crate::billing_reconcile::checkout_operation_payload(price_id, session_id);
                let subscription: Option<String> = None;
                let rows = client
                    .query_typed(
                        crate::billing_reconcile::update_checkout_operation_statement(),
                        &[
                            (&op_id, Type::TEXT),
                            (&state, Type::TEXT),
                            (&payload, Type::TEXT),
                            (&subscription, Type::TEXT),
                        ],
                    )
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.update_checkout_operation")
                    })?;
                Ok(!rows.is_empty())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn account_admitted(&self, user_id: &str) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // Established states protected by `unverified_user_filter`:
                // a credential, any session (even revoked), the legacy
                // vault marker, or a promoted (non-member) role. A missing
                // user is never admitted.
                let sql = format!(
                    "SELECT EXISTS (SELECT 1 FROM webauthn_credentials WHERE user_id = $1) \
                     OR EXISTS (SELECT 1 FROM sessions WHERE user_id = $1) \
                     OR EXISTS (SELECT 1 FROM users WHERE id = $1 AND legacy_vault_established) \
                     OR EXISTS (SELECT 1 FROM users WHERE id = $1 AND role <> '{member}') AS admitted",
                    member = crate::admin::ROLE_MEMBER
                );
                let rows = client
                    .query_typed(&sql, &[(&user_id, Type::TEXT)])
                    .await
                    .map_err(|_| StoreError)?;
                if rows.len() != 1 {
                    return Err(StoreError);
                }
                rows[0].try_get("admitted").map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn insert_audit(&self, event: &AuditEvent) -> Result<(), StoreError> {
        Self::bounded(async {
        let client = self.connect().await?;
        client
            .query_typed(
                "INSERT INTO audit_log (user_id, action, ok, source_ip, at, subject_user_id, details) VALUES ($1, $2, $3, $4, $5, $6, $7::jsonb)",
                &[
                    (&event.user_id, Type::TEXT),
                    (&event.action, Type::TEXT),
                    (&event.ok, Type::BOOL),
                    (&event.source_ip, Type::TEXT),
                    (&i64_of(event.at)?, Type::INT8),
                    (&event.subject_user_id, Type::TEXT),
                    (&event.details, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        Ok(())
        }, TOTAL_TIMEOUT_MS).await
    }

    async fn user_role(&self, user_id: &str) -> Result<Option<String>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT role FROM users WHERE id = $1",
                        &[(&user_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.user_role"))?;
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                rows.first()
                    .map(|row| row.try_get("role").map_err(|_| StoreError))
                    .transpose()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_set_user_role(
        &self,
        actor_user_id: &str,
        subject_user_id: &str,
        new_role: &str,
        source_ip: &str,
        now: u64,
    ) -> Result<AdminWriteOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                admin_set_user_role_on(
                    &mut client,
                    actor_user_id,
                    subject_user_id,
                    new_role,
                    source_ip,
                    now,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn app_settings(&self) -> Result<Vec<(String, String)>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed("SELECT key, value FROM app_settings", &[])
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.app_settings"))?;
                rows.iter()
                    .map(|row| {
                        Ok((
                            row.try_get("key").map_err(|_| StoreError)?,
                            row.try_get("value").map_err(|_| StoreError)?,
                        ))
                    })
                    .collect()
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_set_app_setting(
        &self,
        actor_user_id: &str,
        key: &str,
        new_value: &str,
        source_ip: &str,
        now: u64,
    ) -> Result<AdminWriteOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                admin_set_app_setting_on(&mut client, actor_user_id, key, new_value, source_ip, now)
                    .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn api_playback_allowed(&self, user_id: &str) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::api_playback::allowed_on(&client, user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn api_playback_overview(
        &self,
        now: u64,
    ) -> Result<crate::api_playback::Overview, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::api_playback::overview_on(&client, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_set_api_playback_approval(
        &self,
        actor_user_id: &str,
        subject_user_id: &str,
        approved: bool,
        source_ip: &str,
        now: u64,
    ) -> Result<AdminWriteOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::api_playback::set_approval_on(
                    &mut client,
                    actor_user_id,
                    subject_user_id,
                    approved,
                    source_ip,
                    now,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn track_request_plan_features(
        &self,
    ) -> Result<Vec<crate::track_requests::PlanFeatureRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::track_requests::plan_features_on(&client).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_set_track_request_plan_feature(
        &self,
        actor_user_id: &str,
        plan_id: &str,
        expected_revision: u64,
        enabled: bool,
        monthly_quota: Option<i32>,
        source_ip: &str,
        now: u64,
    ) -> Result<crate::track_requests::PlanFeatureOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::track_requests::admin_set_plan_feature_on(
                    &mut client,
                    actor_user_id,
                    plan_id,
                    expected_revision,
                    enabled,
                    monthly_quota,
                    source_ip,
                    now,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn track_request_window(
        &self,
        user_id: &str,
        now: u64,
    ) -> Result<(u64, u64), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::track_requests::quota_window_on(&client, user_id, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn track_request_usage(
        &self,
        user_id: &str,
        month: (u64, u64),
    ) -> Result<u32, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::track_requests::usage_on(&client, user_id, month).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn member_track_requests(
        &self,
        user_id: &str,
    ) -> Result<Vec<crate::track_requests::TrackRequestRow>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::track_requests::member_requests_on(&client, user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn owner_request_progress(
        &self,
        owner: &str,
    ) -> Result<crate::request_fulfilment::OwnerProgress, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::request_fulfilment::owner_progress(&client, owner)
                    .await
                    .map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn member_request_job_states(
        &self,
        user_id: &str,
    ) -> Result<HashMap<String, String>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::track_requests::member_job_states_on(&client, user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn retry_owner_request(
        &self,
        owner: &str,
        id: &str,
        version: u64,
        now: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::request_fulfilment::retry_owner_request(&client, owner, id, version, now)
                    .await
                    .map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn create_track_request(
        &self,
        user_id: &str,
        target: &crate::track_requests::RequestTarget,
        allowance: crate::track_requests::Allowance,
        month: (u64, u64),
        now: u64,
        new_id: &str,
    ) -> Result<crate::track_requests::CreateOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::track_requests::create_on(
                    &mut client,
                    user_id,
                    target,
                    allowance,
                    month,
                    now,
                    new_id,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_track_requests(
        &self,
        actor_user_id: &str,
        now: u64,
    ) -> Result<Option<Vec<crate::track_requests::TrackRequestRow>>, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::track_requests::admin_queue_on(&mut client, actor_user_id, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_track_request_plan_features(
        &self,
        actor_user_id: &str,
    ) -> Result<Option<Vec<crate::track_requests::PlanFeatureRow>>, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::track_requests::admin_plan_features_on(&mut client, actor_user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn reserve_member_rate_limit(
        &self,
        user_id: &str,
        action: &str,
        limit: u64,
        now: u64,
        window_secs: u64,
    ) -> Result<Option<bool>, StoreError> {
        let budget = RateLimitBudget {
            scope_key: user_id,
            action,
            limit,
            window_secs,
        };
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                reserve_member_rate_limit_on(&mut client, &budget, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn sweep_track_requests(
        &self,
        now: u64,
        supporter: Option<&str>,
    ) -> Result<u64, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                match supporter {
                    // Member reads sweep only that member's requests, and
                    // never for a deletion-fenced account.
                    Some(user_id) => {
                        crate::track_requests::member_sweep_on(&mut client, user_id, now)
                            .await
                            .map(u64::from)
                    }
                    None => crate::track_requests::sweep_fulfilled_on(&client, now, None).await,
                }
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_set_track_request_status(
        &self,
        actor_user_id: &str,
        request_id: &str,
        expected: crate::track_requests::RequestStatus,
        expected_revision: u64,
        status: crate::track_requests::RequestStatus,
        source_ip: &str,
        now: u64,
    ) -> Result<crate::track_requests::StatusOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                crate::track_requests::admin_set_status_on(
                    &mut client,
                    actor_user_id,
                    request_id,
                    expected,
                    expected_revision,
                    status,
                    source_ip,
                    now,
                )
                .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn track_request_states(
        &self,
        user_id: &str,
        targets: &[(crate::track_requests::TargetKind, String)],
    ) -> Result<Vec<crate::track_requests::TargetState>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::track_requests::target_states_on(&client, user_id, targets).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn track_request_search(
        &self,
        query: &str,
    ) -> Result<Vec<crate::track_requests::ReleaseHit>, StoreError> {
        Self::bounded(
            async {
                let mut mirror = self.connect_mirror().await?;
                crate::track_requests::search_releases_on(&mut mirror, query).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn track_request_release(
        &self,
        mbid: &str,
    ) -> Result<
        Option<(
            crate::track_requests::ReleaseHit,
            Vec<crate::track_requests::ReleaseTrackHit>,
        )>,
        StoreError,
    > {
        Self::bounded(
            async {
                let mirror = self.connect_mirror().await?;
                crate::track_requests::release_on(&mirror, mbid).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn live_match(
        &self,
        mbid: &str,
        now: i64,
    ) -> Result<crate::request_fulfilment::LiveMatch, StoreError> {
        #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
        if let Some(env) = &self.env {
            return Self::bounded(
                async {
                    let mirror = self.connect_mirror().await?;
                    crate::request_fulfilment::runtime::live_match(
                        env,
                        mirror,
                        &self.trace_id,
                        mbid,
                        now,
                    )
                    .await
                    .map_err(|_| StoreError)
                },
                LIVE_MATCH_TIMEOUT_MS,
            )
            .await;
        }
        let _ = (mbid, now);
        Err(StoreError)
    }

    async fn admit_service_recording(
        &self,
        account: &str,
        mbid: &str,
    ) -> Result<crate::request_fulfilment::Admission, StoreError> {
        use crate::request_fulfilment::Admission;
        Self::bounded(
            async {
                let client = self.connect().await?;
                if !crate::track_requests::published_recording_on(&client, mbid).await? {
                    return Ok(Admission::Unpublished);
                }
                drop(client);
                #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
                if let Some(env) = &self.env {
                    return crate::request_fulfilment::runtime::admit_account(env, account, mbid)
                        .await
                        .map_err(|_| StoreError);
                }
                let _ = account;
                Err(StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn live_start(
        &self,
        request_id: &str,
        mbid: &str,
        chosen: &crate::request_fulfilment::Chosen,
        now: i64,
    ) -> Result<crate::request_fulfilment::LiveStart, StoreError> {
        #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
        if let Some(env) = &self.env {
            return Self::bounded(
                async {
                    let app = self.connect_owned().await?;
                    let live = (request_id, mbid, chosen.clone());
                    crate::request_fulfilment::runtime::live_start(env, app, live, now)
                        .await
                        .map_err(|_| StoreError)
                },
                TOTAL_TIMEOUT_MS,
            )
            .await;
        }
        let _ = (request_id, mbid, chosen, now);
        Err(StoreError)
    }

    async fn decline_live_request(&self, request_id: &str, now: u64) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                crate::track_requests::decline_sole_on(&client, request_id, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn track_request_target(
        &self,
        kind: crate::track_requests::TargetKind,
        mbid: &str,
    ) -> Result<Option<crate::track_requests::RequestTarget>, StoreError> {
        Self::bounded(
            async {
                let mirror = self.connect_mirror().await?;
                crate::track_requests::resolve_target_on(&mirror, kind, mbid).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_ingest_upload(
        &self,
        attempt: &AdminIngestAttempt,
    ) -> Result<AdminIngestUploadOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                admin_ingest_upload_on(&mut client, attempt).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_ingest_get(
        &self,
        job_id: &str,
    ) -> Result<Option<StoredAdminIngestJob>, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = client
                    .query_typed(
                        "SELECT id, status, accepted_at, nzb_bytes, file_count, segment_count, \
                         failure_reason, user_id FROM ingest_jobs WHERE id = $1 AND source = 'admin'",
                        &[(&job_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.admin_ingest_get"))?;
                if rows.len() > 1 {
                    return Err(StoreError);
                }
                let Some(row) = rows.first() else {
                    return Ok(None);
                };
                let originals = client
                    .query_typed(
                        "SELECT 1 FROM ingest_originals WHERE job_id = $1",
                        &[(&job_id, Type::TEXT)],
                    )
                    .await
                    .map_err(|_| self.statement_failed("api.db.statement_failed.admin_ingest_get"))?;
                stored_admin_ingest_job_from(row, !originals.is_empty()).map(Some)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_ingest_list(
        &self,
        status: Option<&str>,
        limit: u64,
        offset: u64,
    ) -> Result<Vec<StoredAdminIngestJob>, StoreError> {
        // The handler bounds the window; the store re-clamps
        // defensively so a direct caller cannot page unboundedly.
        let limit = limit.clamp(1, admin_ingest::LIST_MAX_LIMIT);
        Self::bounded(
            async {
                let client = self.connect().await?;
                let rows = match status {
                    None => client
                        .query_typed(
                            "SELECT id, status, accepted_at, nzb_bytes, file_count, segment_count, \
                             failure_reason, user_id FROM ingest_jobs WHERE source = 'admin' \
                             ORDER BY accepted_at DESC, id ASC LIMIT $1 OFFSET $2",
                            &[
                                (&i64_of(limit)?, Type::INT8),
                                (&i64_of(offset)?, Type::INT8),
                            ],
                        )
                        .await
                        .map_err(|_| {
                            self.statement_failed("api.db.statement_failed.admin_ingest_list")
                        })?,
                    Some(status) => client
                        .query_typed(
                            "SELECT id, status, accepted_at, nzb_bytes, file_count, segment_count, \
                             failure_reason, user_id FROM ingest_jobs \
                             WHERE source = 'admin' AND status = $1 \
                             ORDER BY accepted_at DESC, id ASC LIMIT $2 OFFSET $3",
                            &[
                                (&status, Type::TEXT),
                                (&i64_of(limit)?, Type::INT8),
                                (&i64_of(offset)?, Type::INT8),
                            ],
                        )
                        .await
                        .map_err(|_| {
                            self.statement_failed("api.db.statement_failed.admin_ingest_list")
                        })?,
                };
                let mut jobs = Vec::with_capacity(rows.len());
                for row in &rows {
                    let job_id: String = row.try_get("id").map_err(|_| StoreError)?;
                    let originals = client
                        .query_typed(
                            "SELECT 1 FROM ingest_originals WHERE job_id = $1",
                            &[(&job_id, Type::TEXT)],
                        )
                        .await
                        .map_err(|_| {
                            self.statement_failed("api.db.statement_failed.admin_ingest_list")
                        })?;
                    jobs.push(stored_admin_ingest_job_from(row, !originals.is_empty())?);
                }
                Ok(jobs)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_ingest_delete(
        &self,
        actor_user_id: &str,
        job_id: &str,
    ) -> Result<AdminIngestDeleteOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                admin_ingest_delete_on(&mut client, actor_user_id, job_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }
    async fn admin_issue_invite(
        &self,
        actor_user_id: &str,
        record: &InviteRecord,
        source_ip: &str,
        now: u64,
    ) -> Result<AdminInviteIssueOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                admin_issue_invite_on(&mut client, actor_user_id, record, source_ip, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_issue_invite_batch(
        &self,
        actor: &str,
        hashes: &[String],
        source_ip: &str,
        now: u64,
        expires_at: u64,
    ) -> Result<handlers::AdminInviteBatchOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                admin_issue_invite_batch_on(&mut client, actor, hashes, source_ip, now, expires_at)
                    .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn member_invite_summary(
        &self,
        issuer: &str,
    ) -> Result<Option<handlers::MemberInviteSummary>, StoreError> {
        Self::bounded(
            async { member_invite_summary_on(&self.connect().await?, issuer).await },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn member_invite_history(
        &self,
        issuer: &str,
        before: Option<i64>,
    ) -> Result<Option<handlers::MemberInviteHistory>, StoreError> {
        Self::bounded(
            async { member_invite_history_on(&self.connect().await?, issuer, before).await },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_invite_tree(
        &self,
        actor_id: &str,
        user_id: &str,
        cursor: Option<&str>,
    ) -> Result<crate::admin_invite_tree::InviteTreeRead, StoreError> {
        Self::bounded(
            async {
                crate::admin_invite_tree::read_on(&self.connect().await?, actor_id, user_id, cursor)
                    .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn member_issue_invite(
        &self,
        issuer: &str,
        code_hash: &str,
        source_ip: &str,
    ) -> Result<MemberInviteIssueOutcome, StoreError> {
        Self::bounded(
            async {
                member_issue_invite_on(&mut self.connect().await?, issuer, code_hash, source_ip)
                    .await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_list_invites(
        &self,
        issuer: Option<&str>,
        status: Option<&str>,
        now: u64,
        limit: usize,
    ) -> Result<Vec<InviteRecord>, StoreError> {
        Self::bounded(
            async {
                admin_list_invites_on(&self.connect().await?, issuer, status, now, limit)
                    .await
                    .map_err(|_| {
                        self.statement_failed("api.db.statement_failed.admin_list_invites")
                    })
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_revoke_invite(
        &self,
        actor_user_id: &str,
        invite_id: i64,
        source_ip: &str,
        now: u64,
    ) -> Result<AdminInviteRevokeOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                admin_revoke_invite_on(&mut client, actor_user_id, invite_id, source_ip, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_list_invite_windows(&self) -> Result<Vec<InviteWindow>, StoreError> {
        Self::bounded(
            async { admin_list_invite_windows_on(&self.connect().await?).await },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn admin_write_invite_window(
        &self,
        actor: &str,
        write: InviteWindowWrite<'_>,
        source_ip: &str,
        now: u64,
    ) -> Result<InviteWindowOutcome, StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                admin_write_invite_window_on(&mut client, actor, write, source_ip, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn reserve_rate_limit(
        &self,
        scope_key: &str,
        action: &str,
        limit: u64,
        now: u64,
        window_secs: u64,
    ) -> Result<bool, StoreError> {
        Self::bounded(
            async {
                let budget = RateLimitBudget {
                    scope_key,
                    action,
                    limit,
                    window_secs,
                };
                if !rate_limit_budget_admissible(&budget) {
                    return Ok(false);
                }
                let client = self.connect().await?;
                let now_i = i64_of(now)?;
                // The sweep and the exhausted count share one flight.
                let (swept, claimed) = futures_util::future::join(
                    delete_expired_rate_limit_slots(&client, now_i),
                    claim_rate_limit_slot(&client, &budget, now, now_i),
                )
                .await;
                swept?;
                Ok(claimed?.is_some())
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn release_spent_magic_slots(
        &self,
        scope_key: &str,
        user_id: &str,
        now: u64,
    ) -> Result<u64, StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                let now_i = i64_of(now)?;
                let freed = client
                    .query_typed(
                        handlers::RELEASE_SPENT_MAGIC_SLOTS_SQL,
                        &[
                            (&scope_key, Type::TEXT),
                            (&user_id, Type::TEXT),
                            (&now_i, Type::INT8),
                        ],
                    )
                    .await
                    .map_err(|_| StoreError)?;
                u64::try_from(freed.len()).map_err(|_| StoreError)
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn reserve_rate_limit_pair(
        &self,
        first: RateLimitBudget<'_>,
        second: RateLimitBudget<'_>,
        now: u64,
    ) -> Result<PairAdmission, StoreError> {
        Self::bounded(
            async {
                if !rate_limit_budget_admissible(&first) {
                    return Ok(PairAdmission::DeniedFirst);
                }
                if !rate_limit_budget_admissible(&second) {
                    return Ok(PairAdmission::DeniedSecond);
                }
                // All-or-none in one transaction: the delete plus both
                // claims commit together, so deadline expiry — which drops
                // this future — rolls back instead of stranding the first
                // slot past an unreachable Err-arm release. A dropped
                // tokio-postgres transaction rolls back (and the driver
                // terminate aborts it server-side); `?` errors take the
                // same implicit rollback with no extra round-trip.
                let mut client = self.connect().await?;
                let now_i = i64_of(now)?;
                let transaction = client.transaction().await.map_err(|_| StoreError)?;
                // One flight: the sweep, then both exhausted counts (they
                // run in this order on the connection). Nothing is written
                // for a denied request. The claims follow one after the
                // other, as before, so same-scope transactions lock the
                // two budgets in one order.
                let (swept, first_full, second_full) = futures_util::future::join3(
                    delete_expired_rate_limit_slots(&transaction, now_i),
                    rate_limit_exhausted(&transaction, &first, now_i),
                    rate_limit_exhausted(&transaction, &second, now_i),
                )
                .await;
                swept?;
                let (first_full, second_full) = (first_full?, second_full?);
                if first_full {
                    transaction.rollback().await.map_err(|_| StoreError)?;
                    return Ok(PairAdmission::DeniedFirst);
                }
                if second_full {
                    transaction.rollback().await.map_err(|_| StoreError)?;
                    return Ok(PairAdmission::DeniedSecond);
                }
                if claim_open_rate_limit_slot(&transaction, &first, now, now_i)
                    .await?
                    .is_none()
                {
                    transaction.rollback().await.map_err(|_| StoreError)?;
                    return Ok(PairAdmission::DeniedFirst);
                }
                if claim_open_rate_limit_slot(&transaction, &second, now, now_i)
                    .await?
                    .is_some()
                {
                    transaction.commit().await.map_err(|_| StoreError)?;
                    Ok(PairAdmission::Allowed)
                } else {
                    transaction.rollback().await.map_err(|_| StoreError)?;
                    Ok(PairAdmission::DeniedSecond)
                }
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn prune_expired_challenges(&self, now: u64) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                prune_expired_challenges_on(&client, now).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
    }

    async fn reap_unverified_users(
        &self,
        now: u64,
        ttl_secs: u64,
        protected_user_id: Option<&str>,
    ) -> Result<(), StoreError> {
        Self::bounded(
            async {
                let mut client = self.connect().await?;
                reap_unverified_users_on(&mut client, now, ttl_secs, protected_user_id).await
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
        .map_err(|_| self.statement_failed("api.db.statement_failed.reap_unverified_users"))
    }
}

/// Executes the conditional claim and reports only committed spends.
impl SingleUseStore for PgStore {
    async fn claim(&self, candidate: SingleUseClaim<'_>) -> Result<u64, auth::AuthError> {
        Self::bounded(
            async {
                let client = self.connect().await?;
                // No mounted standalone invite caller. Preserve its count
                // contract; only the signup paths write expiry observations.
                Ok(match claim_single_use_on(&client, candidate).await? {
                    ClaimOutcome::Count(n) => n,
                    ClaimOutcome::Expired(_) => 0,
                })
            },
            TOTAL_TIMEOUT_MS,
        )
        .await
        .map_err(|_| auth::AuthError::Invalid)
    }
}

// --- DNS-over-HTTPS --------------------------------------------------------------------------

struct DohDns;

#[derive(serde::Deserialize)]
struct DohResponse {
    #[serde(rename = "Answer", default)]
    answer: Vec<DohAnswer>,
}

#[derive(serde::Deserialize)]
struct DohAnswer {
    #[serde(rename = "type")]
    rrtype: u16,
    data: String,
}

/// A dropped JsFuture does not cancel fetch. Keep this controller alive through
/// response.json(), and abort on every exit (including deadline/caller drop).
/// The signal cancels both pending response headers and an unread response body.
struct AbortDohOnDrop(Option<worker::AbortController>);

impl Drop for AbortDohOnDrop {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.abort();
        }
    }
}

async fn doh_query(host: &str, rrtype: &str) -> Vec<IpAddr> {
    let mut url = match url::Url::parse(DOH_ENDPOINT) {
        Ok(url) => url,
        Err(_) => return Vec::new(),
    };
    url.query_pairs_mut()
        .append_pair("name", host)
        .append_pair("type", rrtype);
    let headers = Headers::new();
    if headers.set("accept", "application/dns-json").is_err() {
        return Vec::new();
    }
    let mut init = RequestInit::new();
    init.with_method(Method::Get).with_headers(headers);
    let request = match Request::new_with_init(url.as_str(), &init) {
        Ok(request) => request,
        Err(_) => return Vec::new(),
    };
    let controller = worker::AbortController::default();
    let signal = controller.signal();
    let _abort = AbortDohOnDrop(Some(controller));
    let mut response = match Fetch::Request(request).send_with_signal(&signal).await {
        Ok(response) => response,
        Err(_) => return Vec::new(),
    };
    if response.status_code() != 200 {
        return Vec::new();
    }
    let parsed: DohResponse = match response.json().await {
        Ok(parsed) => parsed,
        Err(_) => return Vec::new(),
    };
    parsed
        .answer
        .iter()
        .filter(|a| a.rrtype == 1 || a.rrtype == 28)
        .filter_map(|a| a.data.trim().parse::<IpAddr>().ok())
        .collect()
}

impl AsyncDns for DohDns {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Vec<IpAddr>> + 'a>> {
        Box::pin(async move {
            if host.is_empty() || host.len() > 253 {
                return Vec::new();
            }
            if let Ok(ip) = host.parse::<IpAddr>() {
                return vec![ip];
            }
            // The handler's single resolution deadline covers BOTH queries,
            // including headers + JSON bodies; it never restarts for AAAA.
            // Resolve ALL records (A + AAAA): one forbidden answer fails
            // the whole target inside the core guard.
            let mut addrs = doh_query(host, "A").await;
            addrs.extend(doh_query(host, "AAAA").await);
            addrs
        })
    }
}

// --- Hostname dialer ----------------------------------------------------------------------------------
///
/// The probe dials the validated hostname (never a second DNS lookup of
/// our own): the runtime resolves it for routing and uses the same name
/// for TLS SNI and certificate verification. Dialing a vetted IP literal
/// instead verifies the certificate against the address, so a
/// hostname-only certificate fails closed (`ok:false`) against every
/// real provider.
///
/// There is deliberately no connected-peer check: workerd reports the
/// dial string itself as `SocketInfo.remote_address` for outbound
/// sockets, so a hostname dial can never yield a peer IP to vet. SSRF
/// containment is the handler's fresh dial-time validation (resolve ALL
/// DNS records, reject non-public ranges) immediately before this probe,
/// the allowlisted port, the dial/total timeouts, and no application
/// bytes ever exchanged. A validate-to-dial DNS flip is an accepted
/// residual (threat model §3). See the threat model §3 pinning note.
struct SocketDialer;

/// The dial host for one probe attempt: the validated hostname — never
/// an IP literal (TLS would verify the certificate against the address).
/// A seam so tests pin the root-cause line: the `connect` target must be
/// the hostname.
fn probe_dial_host(target: &ValidatedTarget) -> &str {
    target.host()
}

async fn probe_attempt(host: &str, port: u16, tls: bool) -> bool {
    let secure = if tls {
        worker::SecureTransport::On
    } else {
        worker::SecureTransport::Off
    };
    let mut socket = match worker::Socket::builder()
        .secure_transport(secure)
        .connect(host, port)
    {
        Ok(socket) => socket,
        Err(_) => return false,
    };
    let ok = {
        let mut opened = std::pin::pin!(socket.opened());
        let mut delay = std::pin::pin!(Delay::from(Duration::from_millis(DIAL_TIMEOUT_MS)));
        std::future::poll_fn(|cx| {
            use std::task::Poll;
            if let Poll::Ready(result) = opened.as_mut().poll(cx) {
                return Poll::Ready(result.is_ok());
            }
            if let Poll::Ready(()) = delay.as_mut().poll(cx) {
                return Poll::Ready(false);
            }
            Poll::Pending
        })
        .await
    };
    let _ = socket.close().await;
    ok
}

impl Dialer for SocketDialer {
    async fn probe(&self, target: &ValidatedTarget, tls: bool) -> bool {
        // The dialed port is the validated target's own allowlisted port —
        // never a caller-supplied substitute.
        let port = target.port();
        let host = probe_dial_host(target);
        let mut deadline = std::pin::pin!(Delay::from(Duration::from_millis(TOTAL_TIMEOUT_MS)));
        let mut attempts = std::pin::pin!(async {
            // Bounded attempts: each dial lets the runtime resolve the
            // validated hostname fresh (routing plus TLS SNI/verify, with
            // runtime address fallback across answers). No application
            // bytes are ever exchanged — the probe proves TCP+TLS
            // reachability only.
            for _ in 0..MAX_DIAL_ADDRESSES {
                if probe_attempt(host, port, tls).await {
                    return true;
                }
            }
            false
        });
        std::future::poll_fn(|cx| {
            use std::task::Poll;
            if let Poll::Ready(()) = deadline.as_mut().poll(cx) {
                return Poll::Ready(false);
            }
            attempts.as_mut().poll(cx)
        })
        .await
    }
}

// --- Mailer webhook --------------------------------------------------------------------------------

struct WebhookMailer {
    env: Env,
    origin: String,
    trace_id: String,
}

/// Native-testable request headers; the runtime supplies the resolved trace
/// header pair and operator-provisioned authorization, never inbound identity.
fn webhook_header_pairs(
    trace: (&'static str, &str),
    api_key: Option<&str>,
) -> Vec<(&'static str, String)> {
    let mut pairs = vec![
        ("content-type", "application/json".to_string()),
        (trace.0, trace.1.to_string()),
    ];
    if let Some(key) = api_key {
        pairs.push(("authorization", format!("Bearer {key}")));
    }
    pairs
}

// Dropping a Rust fetch future alone does not cancel its JavaScript promise.
// Keep the controller in the send future so the handler's deadline (or any
// enclosing cancellation) actually aborts the webhook. The guard also aborts
// on normal completion; only the response status is used by this mailer.
struct AbortMailOnDrop(Option<worker::AbortController>);

impl Drop for AbortMailOnDrop {
    fn drop(&mut self) {
        if let Some(controller) = self.0.take() {
            controller.abort();
        }
    }
}

fn production_mail_relay_url(url: &str) -> bool {
    let Some(account) = url
        .strip_prefix("https://nntune-mail-relay.")
        .and_then(|host| host.strip_suffix(".workers.dev/send"))
    else {
        return false;
    };
    // Traces record the outbound URL. Only the relay's account DNS label can vary.
    let bytes = account.as_bytes();
    bytes.len() <= 63
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || *byte == b'-')
}

impl Mailer for WebhookMailer {
    async fn send_magic_link(&self, email: &str, token: &str) -> Result<(), StoreError> {
        let url = env_string(&self.env, "EMAIL_WEBHOOK_URL").ok_or(StoreError)?;
        let production = self.origin == "https://nntune.com";
        if !url.starts_with("https://") || (production && !production_mail_relay_url(&url)) {
            return Err(StoreError);
        }
        let body = magic_link_payload(&self.origin, email, token).to_string();
        let headers = Headers::new();
        let api_key = env_string(&self.env, "EMAIL_API_KEY");
        for (name, value) in webhook_header_pairs(
            (crate::logging::TRACE_HEADER, &self.trace_id),
            api_key.as_deref(),
        ) {
            headers.set(name, &value).map_err(|_| StoreError)?;
        }
        let mut init = RequestInit::new();
        init.with_method(Method::Post)
            .with_headers(headers)
            .with_body(Some(body.into()));
        if production {
            init.with_redirect(worker::RequestRedirect::Error);
        }
        let request = Request::new_with_init(&url, &init).map_err(|_| StoreError)?;
        let controller = worker::AbortController::default();
        let signal = controller.signal();
        let _abort = AbortMailOnDrop(Some(controller));
        let response = Fetch::Request(request)
            .send_with_signal(&signal)
            .await
            .map_err(|_| StoreError)?;
        if (200..300).contains(&response.status_code()) {
            Ok(())
        } else {
            Err(StoreError)
        }
    }
}

// --- Stripe transport ----------------------------------------------------------------------------------

// Stripe HTTPS transport over `worker::Fetch`: bearer test secret plus
// the pinned `Stripe-Version` on every call, `Idempotency-Key` on the two
// creations (derived from the billing operation id, so retried creations
// replay instead of duplicating). Unprovisioned (no secret configured)
// every call fails closed to a transport error — the handlers map that to
// the same generic 500 as any store outage, never to an entitlement
// change. Secret material rides the `Authorization` header only; nothing
// here logs header values or response bodies.
#[cfg(all(test, not(target_arch = "wasm32")))]
type StripeTestReply = Box<dyn Fn(&crate::stripe::StripeRequest) -> serde_json::Value>;

/// Cloudflare's Turnstile `siteverify`, called with the Worker secret.
struct SiteverifyTransport {
    secret: String,
}

impl crate::turnstile::Verifier for SiteverifyTransport {
    fn verify<'a>(
        &'a self,
        token: &'a str,
        remote_ip: &'a str,
    ) -> std::pin::Pin<Box<dyn Future<Output = Result<String, ()>> + 'a>> {
        Box::pin(async move {
            let mut form = url::form_urlencoded::Serializer::new(String::new());
            form.append_pair("secret", &self.secret)
                .append_pair("response", token);
            if !remote_ip.is_empty() {
                form.append_pair("remoteip", remote_ip);
            }
            let headers = Headers::new();
            headers
                .set("Content-Type", "application/x-www-form-urlencoded")
                .map_err(|_| ())?;
            let mut init = RequestInit::new();
            init.with_method(Method::Post)
                .with_headers(headers)
                .with_redirect(worker::RequestRedirect::Error)
                .with_body(Some(form.finish().into()));
            let request =
                Request::new_with_init(TURNSTILE_SITEVERIFY_URL, &init).map_err(|_| ())?;
            let mut response = Fetch::Request(request).send().await.map_err(|_| ())?;
            if response.status_code() != 200 {
                return Err(());
            }
            response.text().await.map_err(|_| ())
        })
    }
}

const TURNSTILE_SITEVERIFY_URL: &str = "https://challenges.cloudflare.com/turnstile/v0/siteverify";

struct WorkerStripeTransport {
    secret_key: Option<String>,
    #[cfg(all(test, not(target_arch = "wasm32")))]
    test_reply: Option<StripeTestReply>,
    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    webhook_script: Option<billing_webhook_ack_test::StripeScript>,
}

impl WorkerStripeTransport {
    async fn send<T>(&self, req: &crate::stripe::StripeRequest) -> crate::stripe::StripeResult<T>
    where
        T: serde::de::DeserializeOwned,
    {
        use crate::stripe::{StripeError, STRIPE_API_BASE, STRIPE_API_VERSION};
        #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
        if let Some(script) = &self.webhook_script {
            return script.send(req).await;
        }
        #[cfg(all(test, not(target_arch = "wasm32")))]
        if let Some(reply) = &self.test_reply {
            return serde_json::from_value(reply(req)).map_err(|_| StripeError::transport());
        }
        let key = self
            .secret_key
            .as_deref()
            .ok_or_else(StripeError::transport)?;
        let headers = Headers::new();
        headers
            .set("Authorization", &format!("Bearer {key}"))
            .map_err(|_| StripeError::transport())?;
        headers
            .set("Stripe-Version", STRIPE_API_VERSION)
            .map_err(|_| StripeError::transport())?;
        if let Some(idempotency) = req.idempotency_key.as_deref() {
            headers
                .set("Idempotency-Key", idempotency)
                .map_err(|_| StripeError::transport())?;
        }
        let method = match req.method {
            "POST" => Method::Post,
            "DELETE" => Method::Delete,
            _ => Method::Get,
        };
        if req.method == "POST" {
            headers
                .set("Content-Type", "application/x-www-form-urlencoded")
                .map_err(|_| StripeError::transport())?;
        }
        let url = format!("{STRIPE_API_BASE}{}", req.path);
        let mut init = RequestInit::new();
        init.with_method(method)
            .with_headers(headers)
            .with_redirect(worker::RequestRedirect::Error);
        if req.method == "POST" {
            init.with_body(Some(req.body.clone().into()));
        }
        let request = Request::new_with_init(&url, &init).map_err(|_| StripeError::transport())?;
        let mut response = Fetch::Request(request)
            .send()
            .await
            .map_err(|_| StripeError::transport())?;
        let status = response.status_code();
        let body = response
            .text()
            .await
            .map_err(|_| StripeError::transport())?;
        if (200..300).contains(&status) {
            serde_json::from_str(&body).map_err(|_| StripeError::transport())
        } else {
            Err(StripeError::parse(status, body.as_bytes()))
        }
    }
}

impl crate::stripe::StripeTransport for WorkerStripeTransport {
    fn create_portal_session(
        &self,
        customer: &str,
        configuration: &str,
        return_url: &str,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::PortalSession>> + '_>,
    > {
        let request = crate::stripe::create_billing_portal_session_request(
            customer,
            configuration,
            return_url,
        );
        Box::pin(async move {
            self.send(&request.ok_or_else(crate::stripe::StripeError::transport)?)
                .await
        })
    }
    fn create_customer(
        &self,
        req: crate::stripe::CreateCustomer,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::Customer>> + '_>,
    > {
        Box::pin(async move {
            self.send(&crate::stripe::create_customer_request(
                &req.operation_id,
                req.user_id.as_deref(),
                req.test_clock.as_deref(),
            ))
            .await
        })
    }
    fn create_checkout_session(
        &self,
        req: crate::stripe::CreateCheckoutSession,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::CheckoutSession>> + '_>,
    > {
        Box::pin(async move {
            self.send(&crate::stripe::create_checkout_session_request(
                &req.operation_id,
                &req.customer_id,
                &req.price_id,
                &req.success_url,
                &req.cancel_url,
            ))
            .await
        })
    }
    fn retrieve_checkout_session(
        &self,
        session_id: String,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::CheckoutSession>> + '_>,
    > {
        Box::pin(async move {
            self.send(&crate::stripe::retrieve_checkout_session_request(
                &session_id,
            ))
            .await
        })
    }
    fn expire_checkout_session(
        &self,
        session_id: String,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::CheckoutSession>> + '_>,
    > {
        Box::pin(async move {
            self.send(&crate::stripe::expire_checkout_session_request(&session_id))
                .await
        })
    }
    fn retrieve_subscription(
        &self,
        subscription_id: String,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::Subscription>> + '_>,
    > {
        Box::pin(async move {
            self.send(&crate::stripe::retrieve_subscription_request(
                &subscription_id,
            ))
            .await
        })
    }
    fn retrieve_invoice(
        &self,
        invoice_id: String,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::Invoice>> + '_>,
    > {
        Box::pin(async move {
            self.send(&crate::stripe::retrieve_invoice_request(&invoice_id))
                .await
        })
    }
    fn list_invoice_lines(
        &self,
        invoice_id: String,
        starting_after: Option<String>,
        limit: u8,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::InvoiceLines>> + '_>,
    > {
        Box::pin(async move {
            self.send(&crate::stripe::list_invoice_lines_request(
                &invoice_id,
                starting_after.as_deref(),
                limit,
            ))
            .await
        })
    }
    fn list_invoices(
        &self,
        req: crate::stripe::ListInvoices,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<Vec<crate::stripe::Invoice>>> + '_>,
    > {
        Box::pin(async move {
            // An unfiltered list is never issued: without a customer or a
            // subscription the builder refuses, and the transport fails
            // closed instead of listing the account's invoices. The
            // endpoint returns a list envelope (`object: "list"`), never a
            // bare array, and reconciliation needs every page: follow
            // `has_more` with `starting_after` until exhausted.
            let mut invoices = Vec::new();
            let mut cursor: Option<String> = req.starting_after.clone();
            for _ in 0..10 {
                let request = crate::stripe::list_invoices_request(
                    req.customer_id.as_deref(),
                    req.subscription_id.as_deref(),
                    req.paid_only,
                    req.limit,
                    cursor.as_deref(),
                )
                .ok_or_else(crate::stripe::StripeError::transport)?;
                let page: crate::stripe::InvoiceList = self.send(&request).await?;
                let last = page.data.last().map(|invoice| invoice.id.clone());
                invoices.extend(page.data);
                if !page.has_more {
                    return Ok(invoices);
                }
                if last.is_none() || last == cursor {
                    return Err(crate::stripe::StripeError::transport());
                }
                cursor = last;
            }
            Err(crate::stripe::StripeError::transport())
        })
    }
    fn cancel_subscription(
        &self,
        subscription_id: String,
    ) -> std::pin::Pin<
        Box<dyn Future<Output = crate::stripe::StripeResult<crate::stripe::Subscription>> + '_>,
    > {
        Box::pin(async move {
            self.send(&crate::stripe::cancel_subscription_request(
                &subscription_id,
            ))
            .await
        })
    }
}

// --- Fetch dispatch ------------------------------------------------------------------------------------

fn render_header_pairs(
    response: &handlers::Response,
    cors: &[(&'static str, String)],
    trace_id: &str,
) -> Vec<(String, String)> {
    let mut pairs = vec![
        (
            "content-type".to_string(),
            "application/json; charset=utf-8".to_string(),
        ),
        (
            "content-security-policy".to_string(),
            "default-src 'none'; frame-ancestors 'none'".to_string(),
        ),
        ("x-content-type-options".to_string(), "nosniff".to_string()),
        (
            crate::logging::TRACE_HEADER.to_string(),
            trace_id.to_string(),
        ),
    ];
    if !response
        .extra_headers
        .iter()
        .any(|(name, _)| name == "cache-control")
    {
        pairs.push(("cache-control".into(), "no-store".into()));
    }
    if let Some(cookie) = &response.set_cookie {
        pairs.push(("set-cookie".to_string(), cookie.clone()));
    }
    if let Some(retry_after) = response.retry_after {
        pairs.push((
            crate::rate_limit::RETRY_AFTER_HEADER.to_string(),
            crate::rate_limit::retry_after_header_value(retry_after),
        ));
    }
    // Caller-supplied extra headers are rendered after the security set.
    // The allowed origin may read the binding and the plan-limit wire.
    let exposed = [
        handlers::SESSION_BINDING_HEADER,
        crate::plan_limits::LIMIT_HEADER,
        crate::plan_limits::RESET_HEADER,
        "content-disposition",
        "etag",
    ];
    for (name, value) in &response.extra_headers {
        pairs.push((name.clone(), value.clone()));
        if exposed.contains(&name.as_str()) && !cors.is_empty() {
            pairs.push(("access-control-expose-headers".into(), name.clone()));
        }
    }
    // Credentialed CORS for the configured origin only: the exact header
    // set is decided by the unit-tested `cors_headers`; render only
    // appends it.
    pairs.extend(
        cors.iter()
            .map(|(name, value)| ((*name).to_string(), value.clone())),
    );
    if let Some(reference) = crate::logging::request_reference(trace_id) {
        let header = crate::logging::REQUEST_ID_HEADER;
        pairs.push((header.into(), reference.into()));
        if !cors.is_empty() {
            pairs.push(("access-control-expose-headers".into(), header.into()));
        }
    }
    pairs
}

fn render(
    response: &handlers::Response,
    cors: &[(&'static str, String)],
    trace_id: &str,
) -> WorkerResult<Response> {
    let headers = Headers::new();
    for (name, value) in render_header_pairs(response, cors, trace_id) {
        headers.append(&name, &value)?;
    }
    let body = if response.status == 304 {
        ResponseBody::Empty
    } else {
        let contract_error = matches!(
            response.body.as_str(),
            crate::lyrics::NOT_FOUND | crate::lyrics::REMOVED
        );
        let bytes = (response.status >= 400 && !contract_error)
            .then(|| crate::logging::add_error_reference(response.body.as_bytes(), trace_id))
            .flatten()
            .unwrap_or_else(|| response.body.clone().into_bytes());
        ResponseBody::Body(bytes)
    };
    Ok(Response::from_body(body)?
        .with_status(response.status)
        .with_headers(headers))
}

/// The export is the one binary answer on the JSON dispatch path, so it is
/// rendered here with the JSON security headers and a ZIP content type.
async fn account_export_response<M, D, N>(
    ctx: &handlers::Ctx<'_, PgStore, M, D, N>,
    req: &handlers::Request,
    collected: &CollectedBody,
    trace: &str,
) -> WorkerResult<Response>
where
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let cors = |status| cors_headers(status, req.origin.as_deref(), &ctx.cfg.origin);
    let refuse = |error: handlers::Response| render(&error, &cors(error.status), trace);
    if req.authorization.is_some() {
        return refuse(handlers::not_found());
    }
    if !matches!(collected, CollectedBody::Complete(bytes) if bytes.is_empty()) {
        return refuse(handlers::invalid_request());
    }
    let archive = match handlers::account_export::build(ctx, req).await {
        Ok(archive) => archive,
        Err(error) => return refuse(error),
    };
    let download = handlers::Response {
        status: 200,
        body: String::new(),
        set_cookie: None,
        retry_after: None,
        extra_headers: vec![(
            "content-disposition".into(),
            format!("attachment; filename=\"{}\"", archive.filename),
        )],
    };
    let headers = Headers::new();
    for (name, value) in render_header_pairs(&download, &cors(200), trace) {
        if name != "content-type" {
            headers.append(&name, &value)?;
        }
    }
    headers.set("content-type", "application/zip")?;
    Ok(Response::from_bytes(archive.bytes)?
        .with_status(200)
        .with_headers(headers))
}

fn internal_response() -> handlers::Response {
    handlers::Response {
        status: 500,
        body: r#"{"error":"internal error"}"#.to_string(),
        set_cookie: None,
        retry_after: None,
        extra_headers: Vec::new(),
    }
}

pub(crate) fn internal_render(trace_id: &str) -> WorkerResult<Response> {
    render(&internal_response(), &[], trace_id)
}

// --- Request-body collection & dispatch gate --------------------------------
//
// A body *transport* failure (stream setup or a chunk read) must never be
// converted into an empty or truncated body the handlers then act on: an
// swallowed failure could invoke handlers, store writes or the mailer on
// input the client never successfully sent. Collection
// therefore returns an explicit decision and only `Complete` may dispatch.

/// Opaque chunk-read failure. Carries no message by construction, so no
/// internal/runtime error detail can ever reach a response body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BodyReadError;

/// One pollable source of body chunks (std-only so fake streams are
/// native-testable; the Worker adapter wraps the runtime byte stream
/// and maps every runtime chunk error to `BodyReadError`).
pub trait BodyChunkStream {
    fn poll_next_chunk(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Vec<u8>, BodyReadError>>>;
}

/// Where the body comes from, classified by the Worker entry using the
/// actual workers-rs contract:
/// - `Bodyless`: the edge request has no body at all
///   (`req.inner().body().is_none()`) — a legitimate bodyless request
///   (e.g. GET/DELETE, or a POST sent without a body). `req.stream()`
///   errors for such requests too, so this check must come first.
/// - `SetupFailed`: a body IS present but obtaining its stream failed
///   (`req.stream()` returned `Err`).
/// - `Stream(s)`: a body is present and its stream was obtained.
pub enum BodySource<S> {
    Bodyless,
    SetupFailed,
    Stream(S),
}

/// The collection decision. Only `Complete` may reach the handlers.
#[derive(Debug, PartialEq, Eq)]
pub enum CollectedBody {
    Complete(Vec<u8>),
    Oversized,
    TransportFailure,
}

/// Adapter from the runtime byte stream to [`BodyChunkStream`]: every
/// runtime chunk error becomes the opaque [`BodyReadError`].
struct WorkerBodyStream<S> {
    inner: std::pin::Pin<Box<S>>,
}

impl<S> BodyChunkStream for WorkerBodyStream<S>
where
    S: futures_util::Stream<Item = WorkerResult<Vec<u8>>>,
{
    fn poll_next_chunk(
        &mut self,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Vec<u8>, BodyReadError>>> {
        match self.inner.as_mut().poll_next(cx) {
            std::task::Poll::Ready(Some(Ok(chunk))) => std::task::Poll::Ready(Some(Ok(chunk))),
            std::task::Poll::Ready(Some(Err(_))) => {
                std::task::Poll::Ready(Some(Err(BodyReadError)))
            }
            std::task::Poll::Ready(None) => std::task::Poll::Ready(None),
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

/// Collect one request body with an explicit byte cap. The default-cap
/// wrapper below is the single source of truth for API routes
/// (`handlers::MAX_BODY_BYTES`); per-route overrides
/// pass their own cap so the collection seam and the in-handler gate
/// stay on the same bound. Rules (in terms of `cap_bytes`):
/// - `declared_len` is the parsed `Content-Length` (`None` when absent
///   or unparsable). `Some(len) if len > MAX` is `Oversized` and the
///   stream is not polled at all.
/// - `Bodyless` is `Complete(vec![])`; an empty stream is too when no
///   positive length was declared (an explicitly sent empty body is not
///   a transport failure).
/// - `SetupFailed` is `TransportFailure`.
/// - Any chunk `Err` is `TransportFailure`, however many valid bytes
///   (even a complete valid JSON document) arrived before it. Partial
///   bytes are dropped, never returned.
/// - A stream that ends after fewer bytes than `declared_len` is
///   `TransportFailure`: the runtime adapter maps a client abort to a
///   clean end-of-stream below this seam, so the declared length is the
///   only abort signal available here. With no declared length
///   (chunked), such an abort is undetectable at this seam — a runtime
///   limit, not a case this function can distinguish from a body that
///   legitimately ends where it ends.
/// - Buffering is bounded: once the cap would be exceeded the result is
///   `Oversized` and collection stops pulling chunks.
/// - `Poll::Pending` is awaited, never treated as end-of-body.
pub async fn collect_body<S: BodyChunkStream>(
    declared_len: Option<usize>,
    source: BodySource<S>,
) -> CollectedBody {
    collect_body_with_cap(declared_len, source, handlers::MAX_BODY_BYTES).await
}

/// [`collect_body`] with a caller-chosen cap: the entry passes the
/// per-route bound (`handlers::max_body_bytes`), so document-upload
/// routes accept their documents while API routes keep the pinned
/// default. Behavior is otherwise identical; the default-cap suite
/// pins `collect_body` unchanged.
pub async fn collect_body_with_cap<S: BodyChunkStream>(
    declared_len: Option<usize>,
    source: BodySource<S>,
    cap_bytes: usize,
) -> CollectedBody {
    if declared_len.is_some_and(|len| len > cap_bytes) {
        return CollectedBody::Oversized;
    }
    let mut stream = match source {
        BodySource::Bodyless => return CollectedBody::Complete(Vec::new()),
        BodySource::SetupFailed => return CollectedBody::TransportFailure,
        BodySource::Stream(stream) => stream,
    };
    let mut body = Vec::new();
    loop {
        let next = std::future::poll_fn(|cx| stream.poll_next_chunk(cx)).await;
        match next {
            None => {
                if declared_len.is_some_and(|len| body.len() < len) {
                    return CollectedBody::TransportFailure;
                }
                return CollectedBody::Complete(body);
            }
            Some(Err(BodyReadError)) => return CollectedBody::TransportFailure,
            Some(Ok(chunk)) => {
                // `body.len() <= cap` is invariant, so this never overflows
                // and never buffers past the cap.
                if chunk.len() > cap_bytes - body.len() {
                    return CollectedBody::Oversized;
                }
                body.extend_from_slice(&chunk);
            }
        }
    }
}

/// The dispatch gate. `Complete(bytes)` replaces `request.body` with
/// exactly `bytes` and invokes `handler` once. `Oversized` and
/// `TransportFailure` invoke NOTHING and answer the handlers' existing
/// uniform pre-routing rejection (`handlers::invalid_request`: status
/// 400, body `{"code":"invalid_request","message":"invalid request",
/// "retryable":false}`, no `set_cookie`), so the
/// gate can never drift from it. Oversized answers stay route-blind on
/// purpose: this seam runs before authentication and cannot tell an
/// admin from a probe, so a route-distinctive 413 here would disclose
/// the admin ingest path to unauthenticated callers (a bare
/// Content-Length suffices — the stream is never polled). The route's
/// own 413 (`admin_ingest_oversized`) lives only in the in-handler
/// pre-gate, for direct-handle callers that reach it. The Worker
/// entry passes a handler that dispatches through the transport headers,
/// so a rejected body can cause no store, mailer, DNS, or dialer side effect.
pub async fn dispatch_collected<F, Fut>(
    collected: CollectedBody,
    mut request: handlers::Request,
    handler: F,
) -> handlers::Response
where
    F: FnOnce(handlers::Request) -> Fut,
    Fut: std::future::Future<Output = handlers::Response>,
{
    match collected {
        CollectedBody::Complete(bytes) => {
            request.body = bytes;
            handler(request).await
        }
        CollectedBody::Oversized | CollectedBody::TransportFailure => handlers::invalid_request(),
    }
}

/// Dispatch a collected request with the Worker's lowercased header map.
/// The refresh marker survives a truncated body, and the Like binding is
/// forwarded as a precondition, not as authentication.
pub(crate) async fn handle_with_transport_headers<S, M, D, N>(
    ctx: &handlers::Ctx<'_, S, M, D, N>,
    request: handlers::Request,
    headers: &HashMap<String, String>,
) -> handlers::Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let refresh_content_type = headers.get("content-type").map(String::as_str);
    if let Some(rejection) = handlers::refresh_transport_rejection(&request, refresh_content_type) {
        return rejection;
    }
    if let Some(response) = handlers::dbsc::route(ctx, &request, headers).await {
        return response;
    }
    let expected_session_binding = headers
        .get(handlers::SESSION_BINDING_HEADER)
        .map(String::as_str);
    if request.method == "POST" && request.path == "/v1/plays" {
        if let Some(selector) = headers.get("x-nntune-browser-playback") {
            return if selector == "1" {
                handlers::browser_play_issue(ctx, &request, expected_session_binding).await
            } else {
                handlers::not_found()
            };
        }
    }
    let mut response =
        handlers::handle_with_session_binding(ctx, &request, expected_session_binding).await;
    if request.method == "GET"
        && response.status == 200
        && headers.get("if-none-match").is_some_and(|tags| {
            response
                .extra_headers
                .iter()
                .any(|(name, tag)| name == "etag" && crate::lyrics::matches_etag(tags, tag))
        })
    {
        response.status = 304;
        response.body.clear();
    }
    response
}

pub(crate) async fn relay_media<S, M, D, N, T>(
    ctx: &handlers::Ctx<'_, S, M, D, N>,
    request: &handlers::Request,
    collected: &CollectedBody,
    headers: &HashMap<String, String>,
    stream_get: impl AsyncFnOnce(handlers::browser_playback_relay::StreamGet<'_>) -> T,
) -> Option<Result<T, handlers::Response>>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    use handlers::browser_playback_relay::{relay, MEDIA_PREFIX};
    if request.method != "GET" || !request.path.starts_with(MEDIA_PREFIX) {
        return None;
    }
    if *collected != CollectedBody::Complete(Vec::new()) {
        return Some(Err(handlers::invalid_request()));
    }
    let result = relay(
        ctx,
        request,
        None,
        headers.get("sec-fetch-site").map(String::as_str),
        headers.get("range").map(String::as_str),
        stream_get,
    )
    .await;
    Some(result)
}

/// Registry code for an error response: the envelope `code` when the body
/// carries one, else the status-implied code for statuses this worker owns
/// unambiguously (429 is only ever `rate_limited`, 404 only `not_found`,
/// and 500 falls back to `internal_error` per the taxonomy's unknown-code
/// rule in `docs/api-errors.md`). Other statuses stay unmapped: 400 has no
/// api-owned registry code and 401/403 each map to several codes, so
/// guessing would mislabel the group. Success bodies are never inspected:
/// callers only ask for 4xx/5xx responses.
fn response_error_code(status: u16, body: &str) -> Option<String> {
    let from_body = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|value| value.get("code")?.as_str().map(str::to_string));
    if from_body.is_some() {
        return from_body;
    }
    match status {
        429 => Some("rate_limited".to_string()),
        404 => Some("not_found".to_string()),
        500 => Some("internal_error".to_string()),
        _ => None,
    }
}

/// Log-safe display path: the bare path for static served routes, a fixed
/// template for credential revocation, and `unknown` otherwise. Raw paths
/// must never reach the
/// log: the catch-all 404 arm serves arbitrary probe paths that can carry
/// addresses or tokens, and unbounded distinct values would break log
/// grouping. Query strings are stripped before the known-path check for
/// the same reason.
fn served_display_path(path: &str) -> String {
    let bare = path.split('?').next().unwrap_or("");
    if handlers::is_known_path(bare) {
        bare.to_string()
    } else if bare
        .strip_prefix("/v1/credentials/")
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        "/v1/credentials/{id}".to_string()
    } else if !cfg!(feature = "browser-playback-worker") && bare == "/v1/me/devices/sync" {
        bare.to_string()
    } else if !cfg!(feature = "browser-playback-worker")
        && bare
            .strip_prefix("/v1/me/devices/")
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        "/v1/me/devices/{id}".to_string()
    } else if !cfg!(feature = "browser-playback-worker")
        && bare
            .strip_prefix("/v1/me/devices/")
            .and_then(|rest| rest.strip_suffix("/commands"))
            .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        "/v1/me/devices/{id}/commands".to_string()
    } else if bare
        .strip_prefix("/v1/releases/")
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        // Single-segment release ids only: nested shapes stay `unknown`
        // (they 404 in dispatch), so probe paths never reach the log.
        "/v1/releases/{mbid}".to_string()
    } else if bare
        .strip_prefix("/v1/tracks/")
        .is_some_and(|id| !id.is_empty() && !id.contains('/'))
    {
        "/v1/tracks/{mbid}".to_string()
    } else if let Some(route) = crate::catalogue_artist_extras::route(bare) {
        match route {
            crate::catalogue_artist_extras::Route::Extras(_) => {
                "/v1/artists/{mbid}/extras".to_string()
            }
            crate::catalogue_artist_extras::Route::Pick(_) => "/v1/artists/{mbid}/pick".to_string(),
            crate::catalogue_artist_extras::Route::Section(..) => {
                "/v1/artists/{mbid}/sections/{section}".to_string()
            }
        }
    } else if let Some(page) = ["/v1/artists/", "/v1/release-groups/"]
        .into_iter()
        .find(|prefix| {
            bare.strip_prefix(prefix)
                .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        })
    {
        format!("{page}{{mbid}}")
    } else if let Some(route) = crate::catalogue_extras::Route::parse(bare) {
        route.template().to_string()
    } else if crate::lyrics::read_track_id(bare).is_some() {
        "/v1/tracks/{track_id}/lyrics".to_string()
    } else if crate::lyrics::admin_track_id(bare).is_some() {
        "/v1/admin/tracks/{track_id}/lyrics/takedown".to_string()
    } else if crate::native_rest::like_track_target(bare).is_some() {
        "/v1/me/likes/track/{target_id}".to_string()
    } else if let Some((_, _, pin)) = crate::native_rest::member_library_item(bare) {
        let pin = if pin { "/pin" } else { "" };
        format!("/v1/me/library/{{kind}}/{{id}}{pin}")
    } else {
        "unknown".to_string()
    }
}

/// Build identity for log lines: the 40-char lowercase hex commit supplied
/// at deploy time via the public `BUILD_SHA` var (for example
/// `--var BUILD_SHA:$GITHUB_SHA` on `wrangler deploy`), or the explicit
/// `"unknown"` marker when absent or invalid (dev, preview without env,
/// unwired deploy). Public non-secret config (see
/// `wrangler.toml.example`); never fail-closed, so a missing identity
/// degrades the line instead of the request. Normalized through the shared
/// validator, never logged raw.
pub(crate) fn build_sha_from_env(env: &Env) -> String {
    crate::logging::parse_build_sha(env_string(env, "BUILD_SHA").as_deref())
}

/// Wall-clock milliseconds for record timestamps.
#[cfg(target_arch = "wasm32")]
pub(crate) fn now_millis() -> u64 {
    worker::Date::now().as_millis()
}

/// Wall-clock milliseconds for record timestamps (native test builds).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().try_into().unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// Emit one structured record through the shared emitter
/// (`docs/logging-standard.md` six-key envelope). Construction is
/// fail-closed: a rejected record (banned key, secret-like value, invalid
/// event) is dropped and `None` returned, never logged half-built. Every
/// value passed here is a code-controlled constant or a validated route
/// label, so a drop indicates a programming error. Returns the rendered
/// line so native tests can pin the shape without a Worker console.
pub(crate) fn emit_record(
    level: crate::logging::Level,
    event: &str,
    trace_id: &str,
    fields: serde_json::Value,
) -> Option<String> {
    let field_map = crate::logging::fields_from_json(fields).ok()?;
    let record = crate::logging::LogRecord::new(
        crate::logging::Worker::Api,
        level,
        trace_id,
        event,
        field_map,
        now_millis(),
    )
    .ok()?;
    let line = record.to_json_line();
    #[cfg(target_arch = "wasm32")]
    worker::console_log!("{line}");
    Some(line)
}

/// Worker `fetch` entry: adapts the runtime request into the handlers'
/// framework-agnostic shape. Misconfiguration (missing/invalid env)
/// answers the same generic 500 as any store outage.
/// Member-collection cap for the Subsonic mount's per-request snapshot.
/// The native paged reads bind `CATALOGUE_MAX_PAGE_SIZE` (50), which would
/// truncate every library past the first page and make those songs
/// unstreamable; the snapshot reads the whole member collection under this
/// far larger but still bounded cap (rows are in-memory only).
#[allow(dead_code)] // Used by the mount in the next slice.
const SUBSONIC_SNAPSHOT_CAP: i64 = 1_024;

// Only static, developer-owned column names and statements may be passed.
// Numeric aggregation avoids overflow even for pathological stored values.
// `cap_param` is the statement's LIMIT placeholder, bound to cap + 1.
// A full sentinel page is refused inside the database before row transfer.
fn subsonic_text_preflight(statement: &str, columns: &[&str], cap_param: &str) -> String {
    let lengths: Vec<String> = columns
        .iter()
        .map(|column| format!("COALESCE(octet_length({column}), 0)::bigint"))
        .collect();
    let per_field = lengths
        .iter()
        .map(|length| format!("{length} <= 1024"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let row_bytes = lengths.join(" + ");
    format!(
        "SELECT count(*) < {cap_param}::bigint AND \
         COALESCE(bool_and({per_field}), true) AND \
         COALESCE(sum(({row_bytes})::numeric), 0) <= 262144 \
         FROM ({statement}) AS snapshot_rows"
    )
}

// The membership LIMIT is cap + 1; a full sentinel page is over cap.
fn subsonic_page_probe(statement: &str) -> String {
    format!("SELECT count(*) < $2::bigint FROM (SELECT 1 FROM ({statement}) AS probe_rows LIMIT $2) AS page")
}

// A sentinel row means the page exceeds the admitted cap.
fn require_complete_snapshot_page(len: usize, cap: i64) -> Result<(), StoreError> {
    if cap <= 0 || len > cap as usize {
        Err(StoreError)
    } else {
        Ok(())
    }
}

#[allow(dead_code)] // Used by the mount in the next slice.
async fn after_auth<A, T, E, F, S, R>(auth: A, snapshot: F) -> Result<R, E>
where
    A: std::future::Future<Output = Result<T, E>>,
    F: FnOnce(T) -> S,
    S: std::future::Future<Output = Result<R, E>>,
{
    snapshot(auth.await?).await
}

/// getAlbum reads its own release, which can be older than the newest-tracks snapshot.
/// Params merge as the app's dispatch does (query first, then a POST body), so both see one id;
/// the mirror returns ids lowercase and the app matches them exactly.
fn subsonic_album_filter(method: &str, path: &str, query: &str, body: &str) -> Option<String> {
    use nntune_subsonic::routes::{route, Route};
    if !matches!(route(path), Route::Endpoint("getAlbum")) {
        return None;
    }
    let merged = if method == "POST" && !body.is_empty() {
        format!("{query}&{body}")
    } else {
        query.to_string()
    };
    nntune_subsonic::endpoints::Params::parse(&merged)
        .get("id")
        .filter(|id| crate::catalogue::is_catalogue_mbid(id))
        .map(str::to_ascii_lowercase)
}

async fn catalogue_for_route<F, S, R, E>(path: &str, load: F) -> Result<R, E>
where
    F: FnOnce() -> S,
    S: std::future::Future<Output = Result<R, E>>,
    R: Default,
{
    if matches!(
        nntune_subsonic::routes::route(path),
        nntune_subsonic::routes::Route::Endpoint(
            "ping" | "getLicense" | "getInternetRadioStations"
        )
    ) {
        Ok(R::default())
    } else {
        load().await
    }
}

#[allow(dead_code)] // Used by the mount in the next slice.
fn pre_auth_subsonic_response(
    method: &str,
    path: &str,
    query: &str,
    body: &str,
) -> Option<nntune_subsonic::HttpResponse> {
    use nntune_subsonic::routes::{route, Route};
    use nntune_subsonic::{MemStore, SubsonicApp};

    (!matches!(method, "GET" | "POST")
        || matches!(
            route(path),
            Route::PublicEndpoint(_) | Route::Hls | Route::Unknown | Route::Unsupported(_)
        ))
    .then(|| SubsonicApp::production(MemStore::empty()).handle(method, path, query, body))
}

#[allow(dead_code)] // Used by the mount in the next slice.
fn respond_document(res: &nntune_subsonic::HttpResponse) -> WorkerResult<Response> {
    let headers = Headers::new();
    headers.set("Content-Type", &res.content_type)?;
    headers.set("Cache-Control", "private, no-store")?;
    let mut response = Response::from_bytes(res.body.clone())?.with_status(res.status);
    *response.headers_mut() = headers;
    Ok(response)
}

#[derive(Clone, Copy)]
struct SubsonicSnapshotLimits {
    allocation_bytes: usize,
    row_text_bytes: usize,
    total_text_bytes: usize,
    order_work: crate::subsonic_dispatch::snapshot_order::OrderWork,
}

const SUBSONIC_ROW_TEXT_BYTES: i32 = 8 * 1024;

// Construction limits. PostgreSQL separately caps the source row count and
// title widths before transfer. The limits here cover snapshot construction.
const PRODUCTION_SNAPSHOT_LIMITS: SubsonicSnapshotLimits = SubsonicSnapshotLimits {
    allocation_bytes: 8 * 1024 * 1024,
    row_text_bytes: SUBSONIC_ROW_TEXT_BYTES as usize,
    total_text_bytes: 1024 * 1024,
    order_work: crate::subsonic_dispatch::snapshot_order::OrderWork {
        // The SQL row caps bound pairwise comparisons but allow much larger
        // artist lookup work (a row scan per comparison operand).
        comparisons: 7_000_000,
        artist_row_probes: 16_000_000,
    },
};

fn subsonic_catalogue_error(query: &str) -> nntune_subsonic::HttpResponse {
    crate::subsonic_dispatch::render_error(
        query,
        nntune_subsonic::envelope::code::GENERIC,
        "Internal server error.",
    )
}

pub(crate) async fn with_production_snapshot<T>(
    query: &str,
    prepare_response: impl Future<Output = T>,
) -> Result<T, nntune_subsonic::HttpResponse> {
    let _permit = nntune_subsonic::construction_permit::CONSTRUCTION_SLOT
        .try_acquire()
        .ok_or_else(|| subsonic_catalogue_error(query))?;
    Ok(prepare_response.await)
}

fn construct_production_subsonic_snapshot(
    artists: &[crate::catalogue::ArtistDbRow],
    releases: &[crate::catalogue::ReleaseDbRow],
    tracks: &[crate::catalogue::TrackDbRow],
    query: &str,
    limits: SubsonicSnapshotLimits,
) -> Result<crate::subsonic_snapshot_plan::Snapshot, nntune_subsonic::HttpResponse> {
    let mut budget =
        nntune_subsonic::construction_budget::ConstructionBudget::new(limits.allocation_bytes);
    crate::subsonic_snapshot_plan::build_owned_bounded_snapshot(
        &mut budget,
        artists,
        releases,
        tracks,
        limits.order_work,
        limits.row_text_bytes,
        limits.total_text_bytes,
    )
    .map_err(|_| subsonic_catalogue_error(query))
}

fn parse_subsonic_mount_credentials(
    method: &str,
    query: &str,
    body: &str,
) -> Result<nntune_subsonic::auth::Credentials, crate::subsonic_http::CredentialParseError> {
    let form_body =
        (method.eq_ignore_ascii_case("POST") && !body.is_empty()).then_some(body.as_bytes());
    crate::subsonic_http::validate_staging_sources(Some(query), form_body)?;
    crate::subsonic_http::parse_credentials(Some(query), form_body)
}

fn subsonic_mount_credentials(
    method: &str,
    query: &str,
    body: &str,
    format: &str,
) -> Result<nntune_subsonic::auth::Credentials, nntune_subsonic::HttpResponse> {
    use crate::subsonic_dispatch as core;

    let credentials = parse_subsonic_mount_credentials(method, query, body)
        .map_err(|err| core::parse_error_response(format, err))?;
    if credentials.password.is_some() {
        return Err(core::auth_error_response(
            format,
            crate::subsonic_auth::AuthError::Unsupported,
        ));
    }
    Ok(credentials)
}

/// Authenticate before constructing the member-scoped dispatch store or
/// obtaining a private FLAC grant.
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
pub async fn subsonic_mount(
    method: &str,
    path: &str,
    query: &str,
    body: &str,
    env: Env,
    trace_id: Option<String>,
    req: &Request,
) -> WorkerResult<Response> {
    use crate::subsonic_dispatch as core;
    use nntune_subsonic::envelope::code;
    use nntune_subsonic::{Identity, SubsonicApp, UserAccount};

    if let Some(response) = pre_auth_subsonic_response(method, path, query, body) {
        return respond_document(&response);
    }
    let merged = core::merged_query_params(method, query, body);
    let credentials = match subsonic_mount_credentials(method, query, body, &merged) {
        Ok(credentials) => credentials,
        Err(response) => return respond_document(&response),
    };
    let config = match config_from_env(&env) {
        Some(config) => config,
        None => {
            return respond_document(&core::render_error(
                &merged,
                code::GENERIC,
                "Internal server error.",
            ))
        }
    };
    let keyring = match config
        .subsonic_index
        .as_ref()
        .and_then(|cfg| cfg.keyring().ok())
    {
        Some(keyring) => keyring,
        None => {
            return respond_document(&core::auth_error_response(
                &merged,
                crate::subsonic_auth::AuthError::Unavailable,
            ))
        }
    };
    let store = PgStore {
        app_client: Default::default(),
        env: Some(env.clone()),
        trace_id: crate::logging::resolve_trace_id(trace_id.as_deref()),
        mirror_binding: MirrorBinding::from_env(&env),
        #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
        work_deadline_observer: None,
        #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
        cancel_token_observer: None,
        #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
        test_client: std::cell::RefCell::new(None),
        #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
        test_connect: None,
        #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
        test_mirror: None,
    };
    let now_millis = worker::Date::now().as_millis();
    let auth = async {
        crate::subsonic_auth::authenticate(
            &store,
            &credentials,
            &keyring,
            &config,
            now_millis / 1000,
        )
        .await
        .map_err(|err| core::auth_error_response(&merged, err))
    };
    let response = after_auth(auth, async |principal| {
        let store = &store;
        let merged = &merged;
        let (email, role) = match store.subsonic_account(principal.user_id()).await {
            Ok(Some(pair)) => pair,
            _ => return Ok(respond_document(&subsonic_catalogue_error(merged))),
        };
        if let Some(refusal) = core::member_refusal(&role, merged) {
            return Ok(respond_document(&refusal));
        }
        let policy = config.private_listening.as_ref();
        let denied = || {
            respond_document(&core::render_error(
                merged,
                code::NOT_AUTHORIZED,
                "Private listening access required.",
            ))
        };
        let Some(policy) = policy.filter(|policy| now_millis / 1000 < policy.expires_at) else {
            return Ok(denied());
        };
        if !store
            .private_listening_access(
                principal.user_id(),
                &policy.owner_user_id,
                &policy.invite_ids,
            )
            .await
            .unwrap_or(false)
        {
            return Ok(denied());
        }
        if matches!(
            nntune_subsonic::routes::route(path),
            nntune_subsonic::routes::Route::Endpoint("stream")
        ) {
            return Ok(
                subsonic_stream(&env, store, &config, &principal, req, query, body, merged).await,
            );
        }
        let art_origin = catalogue_art::origin(&env);
        if art_origin.is_some()
            && matches!(
                nntune_subsonic::routes::route(path),
                nntune_subsonic::routes::Route::Endpoint("getCoverArt")
            )
        {
            let input = format!("{query}&{body}");
            return Ok(
                catalogue_art::subsonic(&env, store, principal.user_id(), policy, &input).await,
            );
        }
        let album = subsonic_album_filter(method, path, query, body);
        let album = album.as_deref();
        with_production_snapshot(merged, async move {
            let catalogue = catalogue_for_route(path, || async {
                let settings = private_browser_worker::Settings::load(&env).ok_or(StoreError)?;
                PgStore::bounded(
                    async {
                        store
                            .shared_library_with_title_limit(
                                &*store.connect().await?,
                                principal.user_id(),
                                policy,
                                settings.scope(),
                                Some(SUBSONIC_ROW_TEXT_BYTES),
                                album,
                            )
                            .await
                            .map(Option::unwrap_or_default)
                    },
                    TOTAL_TIMEOUT_MS,
                )
                .await
                .map(core::private_catalogue)
            })
            .await;
            let (artist_rows, release_rows, track_rows) = match catalogue {
                Ok(rows) => rows,
                Err(_) => return respond_document(&subsonic_catalogue_error(merged)),
            };
            let is_admin = role == "admin";
            let identity = Identity {
                username: principal.username().to_string(),
                email: email.clone(),
                is_admin,
            };
            let account = UserAccount {
                email,
                is_admin,
                is_manager: role == "manager",
            };
            let (artists, albums, songs) = match construct_production_subsonic_snapshot(
                &artist_rows,
                &release_rows,
                &track_rows,
                merged,
                PRODUCTION_SNAPSHOT_LIMITS,
            ) {
                Ok(snapshot) => snapshot,
                Err(response) => return respond_document(&response),
            };
            let snapshot = core::ProductionStore::new(
                identity,
                account,
                artists,
                albums,
                songs,
                track_rows,
                now_millis as i64,
            );
            let app = SubsonicApp::production(snapshot.with_art_origin(art_origin));
            respond_document(&app.handle(method, path, query, body))
        })
        .await
    })
    .await;
    match response {
        Ok(response) => response,
        Err(response) => respond_document(&response),
    }
}

#[allow(clippy::too_many_arguments)]
async fn subsonic_stream(
    env: &Env,
    store: &PgStore,
    config: &Config,
    principal: &crate::subsonic_auth::Principal,
    req: &Request,
    query: &str,
    body: &str,
    format: &str,
) -> WorkerResult<Response> {
    use crate::subsonic_dispatch as core;
    use nntune_subsonic::endpoints::Params;

    let params = Params::parse(&format!("{query}&{body}"));
    let unavailable = || respond_document(&core::upstream_refusal_response(format, 404));
    let range = req.headers().get("range")?;
    let track = match subsonic_stream_track(&params, range.as_deref()) {
        Ok(track) => track,
        Err(StreamRefusal::Transcode) => {
            return respond_document(&core::transcode_refusal_response(format))
        }
        Err(StreamRefusal::Unavailable) => return unavailable(),
    };
    let (Some(settings), Some(playback)) = (
        private_browser_worker::Settings::load(env),
        private_browser_worker::service(config),
    ) else {
        return unavailable();
    };
    if !private_browser_custody::can_open(env) {
        return unavailable();
    }
    let opened = PgStore::bounded(
        async {
            let mut db = store.connect().await?;
            playback
                .open_subsonic(
                    &mut db,
                    principal,
                    track,
                    range.is_some(),
                    settings.scope(),
                    private_browser_worker::now,
                )
                .await
        },
        TOTAL_TIMEOUT_MS,
    )
    .await;
    let receipt = match opened {
        Ok(Some(receipt)) => receipt,
        Ok(None) => return unavailable(),
        Err(_) => return respond_document(&core::upstream_refusal_response(format, 500)),
    };
    let grant = &receipt.relay().grant;
    let get = handlers::browser_playback_relay::StreamGet {
        path: format!("/play/{track}"),
        authorization: crate::play_grant::bearer(&grant.token),
        range: range.as_deref(),
    };
    let response = stream_service_get(env, req, &store.trace_id, get).await?;
    let status = response.status_code();
    let content_type = response.headers().get("content-type")?;
    let Some(allowed) = subsonic_flac_headers(status, content_type.as_deref()) else {
        return respond_document(&core::upstream_refusal_response(format, status));
    };
    let headers = Headers::new();
    for name in allowed {
        if let Some(value) = response.headers().get(name)? {
            headers.set(name, &value)?;
        }
    }
    Ok(response.with_headers(headers))
}

#[derive(Debug, Eq, PartialEq)]
enum StreamRefusal {
    Transcode,
    Unavailable,
}

fn subsonic_stream_track<'a>(
    params: &'a nntune_subsonic::endpoints::Params,
    range: Option<&str>,
) -> Result<&'a str, StreamRefusal> {
    if crate::subsonic_dispatch::rejects_transcode(params)
        || params
            .get_all("timeOffset")
            .into_iter()
            .any(|value| value != "0")
    {
        return Err(StreamRefusal::Transcode);
    }
    if range.is_some_and(|value| {
        value.len() > 128
            || !value
                .bytes()
                .all(|byte| byte == b' ' || byte.is_ascii_graphic())
    }) {
        return Err(StreamRefusal::Unavailable);
    }
    params
        .get("id")
        .filter(|id| crate::catalogue::is_catalogue_mbid(id))
        .ok_or(StreamRefusal::Unavailable)
}

fn subsonic_flac_headers(status: u16, content_type: Option<&str>) -> Option<[&'static str; 7]> {
    (matches!(status, 200 | 206)
        && content_type == Some(crate::subsonic_dispatch::FLAC_CONTENT_TYPE))
    .then_some([
        "content-type",
        "content-length",
        "content-range",
        "accept-ranges",
        "cache-control",
        "x-content-type-options",
        crate::logging::TRACE_HEADER,
    ])
}

async fn stream_service_get(
    env: &Env,
    req: &Request,
    trace_id: &str,
    get: handlers::browser_playback_relay::StreamGet<'_>,
) -> WorkerResult<Response> {
    let headers = Headers::new();
    for (name, value) in get.headers() {
        headers.set(name, value)?;
    }
    headers.set(crate::logging::TRACE_HEADER, trace_id)?;
    let mut init = RequestInit::new();
    init.with_headers(headers)
        .with_redirect(worker::RequestRedirect::Manual);
    let init = worker::web_sys::RequestInit::from(&init);
    init.set_signal(Some(&req.signal()));
    let upstream = worker::web_sys::Request::new_with_str_and_init(
        &format!("https://nntune-stream{}", get.path),
        &init,
    )
    .map_err(worker::Error::from)?;
    let upstream = private_browser_custody::stream_service(env)?
        .fetch_request(Request::from(upstream))
        .await?;
    let mut response = private_browser_custody::relay_response(Response::try_from(upstream)?)?;
    if (300..400).contains(&response.status_code()) {
        return Err(worker::Error::RustError("Stream service redirected".into()));
    }
    let headers = response.headers_mut();
    headers.set("cache-control", "private, no-store")?;
    headers.set("x-content-type-options", "nosniff")?;
    headers.delete("set-cookie")?;
    headers.set(crate::logging::TRACE_HEADER, trace_id)?;
    if let Some(reference) = crate::logging::request_reference(trace_id) {
        headers.set(crate::logging::REQUEST_ID_HEADER, reference)?;
    }
    Ok(response)
}

// The runtime path has no query; restore it only for list routes that use it.
pub(crate) fn route_path(
    method: Method,
    path: String,
    url: impl FnOnce() -> Option<url::Url>,
) -> String {
    use crate::native_rest::admin_invite_tree_user;
    use crate::native_rest::{DAYLIST_PATH, MEMBER_INVITE_HISTORY_PATH, MEMBER_MIXES_PATH};
    match (method, path.as_str()) {
        (
            Method::Get,
            "/v1/admin/ingest"
            | "/v1/tracks"
            | MEMBER_INVITE_HISTORY_PATH
            | DAYLIST_PATH
            | MEMBER_MIXES_PATH,
        ) => (),
        (
            Method::Get,
            "/v1/search" | "/v1/search/suggest" | "/v1/search/lyrics" | "/v1/new-releases",
        ) => (),
        (Method::Get, "/v1/radio") => (),
        (Method::Get, path) if crate::native_rest::catalogue_page_id(path).is_some() => (),
        (Method::Get, path)
            if crate::catalogue_extras::Route::parse(path).is_some_and(|r| r.has_query()) => {}
        (Method::Get, path) if admin_invite_tree_user(path).is_some() => (),
        (Method::Get, path)
            if matches!(
                crate::native_rest::playlist_route(path),
                Some(
                    crate::native_rest::PlaylistRoute::Recommendations(_)
                        | crate::native_rest::PlaylistRoute::Search
                )
            ) => {}
        _ => return path,
    }
    match url().as_ref().and_then(url::Url::query) {
        Some(query) if !query.is_empty() => format!("{path}?{query}"),
        _ => path,
    }
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
fn fulfilment_store(env: &Env) -> Result<PgStore, StoreError> {
    if !hyperdrive_caching_disabled_attested(env_string(env, "HYPERDRIVE_CACHING_DISABLED")) {
        return Err(StoreError);
    }
    Ok(PgStore {
        app_client: Default::default(),
        env: Some(env.clone()),
        trace_id: crate::logging::resolve_trace_id(None),
        mirror_binding: MirrorBinding::from_env(env),
        #[cfg(feature = "billing-owned-wasm-test")]
        work_deadline_observer: None,
        #[cfg(feature = "billing-owned-wasm-test")]
        cancel_token_observer: None,
    })
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) async fn connect_fulfilment_app(env: &Env) -> Result<PgClient, StoreError> {
    fulfilment_store(env)?.connect_owned().await
}

/// What the album page marks playable for the owner, who is always in the
/// listening cohort, so it is what any member in it can play.
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) async fn owner_playable(
    env: &Env,
    db: &impl crate::postgres::PgQuery,
    recordings: &[&str],
) -> Result<crate::catalogue::Playable, StoreError> {
    let cohort = env_string_raw(env, "PRIVATE_LISTENING_COHORT").ok_or(StoreError)?;
    let policy = crate::private_listening::PrivateListening::parse(&cohort).ok_or(StoreError)?;
    let settings = private_browser_worker::Settings::load(env).ok_or(StoreError)?;
    let found = crate::private_catalogue_playable::playable_tracks(
        db,
        &policy.owner_user_id,
        &policy,
        settings.scope(),
        Some(recordings),
    )
    .await?;
    Ok(found.into_iter().collect())
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) async fn connect_fulfilment(env: &Env) -> Result<(PgClient, PgClient), StoreError> {
    let store = fulfilment_store(env)?;
    Ok((store.connect_owned().await?, store.connect_mirror().await?))
}

#[cfg(all(
    target_arch = "wasm32",
    not(any(
        feature = "staging-body-wasm-test",
        feature = "billing-owned-wasm-test",
        feature = "span-runtime-test"
    ))
))]
pub(crate) async fn reconcile_paid_invites(env: Env, hour: i64) -> Result<(), StoreError> {
    if env_string(&env, "PAID_INVITE_BILLING").as_deref() != Some("1") {
        return Ok(());
    }
    let config = config_from_env(&env).ok_or(StoreError)?;
    if !config.paid_billing_enabled() {
        return Ok(());
    }
    if config.stripe_secret_key.is_none() || config.stripe_webhook_secret.is_none() {
        return Err(StoreError);
    }
    let trace_id = crate::logging::resolve_trace_id(None);
    let ctx = handlers::Ctx {
        cfg: &config,
        store: &PgStore {
            app_client: Default::default(),
            env: Some(env.clone()),
            trace_id: trace_id.clone(),
            mirror_binding: MirrorBinding::Unconfigured,
        },
        mailer: &WebhookMailer {
            env,
            origin: config.origin.clone(),
            trace_id,
        },
        dialer: &SocketDialer,
        dns: &DohDns,
        stripe: &WorkerStripeTransport {
            secret_key: config.stripe_secret_key.clone(),
        },
        now: worker::Date::now().as_millis() / 1000,
        source_ip: String::new(),
    };
    let rows = PgStore::bounded(
        async {
            let client = ctx.store.connect().await?;
            client
                .query_typed(
                    crate::billing_sweep::DUE_TARGETS,
                    &[
                        (&hour, Type::INT8),
                        (&crate::billing_sweep::BATCH_SIZE, Type::INT8),
                    ],
                )
                .await
                .map_err(|_| StoreError)
        },
        TOTAL_TIMEOUT_MS,
    )
    .await?;
    let targets = rows
        .iter()
        .map(|row| {
            Ok((
                row.try_get::<_, &str>(0).map_err(|_| StoreError)?,
                row.try_get::<_, Option<&str>>(1).map_err(|_| StoreError)?,
            ))
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    handlers::reconcile_paid_targets(&ctx, targets).await
}

pub(crate) async fn collect_worker_body(req: &mut Request, body_cap: usize) -> CollectedBody {
    let declared_len = req
        .headers()
        .get("content-length")
        .ok()
        .flatten()
        .and_then(|v| v.parse::<usize>().ok());
    let source = if declared_len.is_some_and(|len| len > body_cap) || req.inner().body().is_none() {
        BodySource::Bodyless
    } else {
        match req.stream() {
            Ok(stream) => BodySource::Stream(WorkerBodyStream {
                inner: Box::pin(stream),
            }),
            Err(_) => BodySource::SetupFailed,
        }
    };
    // Per-route collection bound: the in-handler gate re-checks the
    // same bound as defense in depth, so the two cannot drift apart.
    collect_body_with_cap(declared_len, source, body_cap).await
}

pub(crate) fn request_trace(req: &Request) -> String {
    let header = |name| req.headers().get(name).ok().flatten();
    if req.path().starts_with("/internal/")
        && req
            .url()
            .is_ok_and(|url| url.host_str() == Some("nntune-api"))
    {
        return crate::logging::resolve_trace_id(header(crate::logging::TRACE_HEADER).as_deref());
    }
    crate::logging::resolve_request_trace(header("cf-ray").as_deref(), None)
}

fn read_dispatch_headers(headers: &worker::Headers) -> HashMap<String, String> {
    // Read just the fields the native dispatcher consumes. Headers.get
    // applies the platform's case-insensitive lookup and value combining.
    [
        "authorization",
        "cf-connecting-ip",
        "content-type",
        "cookie",
        "origin",
        "if-none-match",
        "range",
        "sec-fetch-site",
        "sec-secure-session-id",
        "secure-session-response",
        "stripe-signature",
        handlers::SESSION_BINDING_HEADER,
        "x-nntune-browser-playback",
        "x-nntune-smoke-scope",
    ]
    .into_iter()
    .filter_map(|name| {
        headers
            .get(name)
            .ok()
            .flatten()
            .map(|value| (name.to_owned(), value))
    })
    .collect()
}

#[cfg(all(target_arch = "wasm32", feature = "staging-body-wasm-test"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn dispatch_headers_test(req: worker::web_sys::Request) -> worker::js_sys::Object {
    let result = worker::js_sys::Object::new();
    for (name, value) in read_dispatch_headers(Request::from(req).headers()) {
        worker::js_sys::Reflect::set(&result, &name.into(), &value.into()).unwrap();
    }
    result
}

#[cfg(all(target_arch = "wasm32", feature = "staging-body-wasm-test"))]
#[wasm_bindgen::prelude::wasm_bindgen]
pub fn text_binding_test(env: Env, name: &str) -> Option<String> {
    env_string_raw(&env, name)
}

#[path = "catalogue_art.rs"]
mod catalogue_art;
#[path = "catalogue_cache.rs"]
mod catalogue_cache;
// The browser playback Worker forwards this path to the general API; keep its Wasm under the ceiling.
#[cfg(not(feature = "browser-playback-worker"))]
#[path = "catalogue_share_public.rs"]
mod catalogue_share_public;

/// Box a large branch behind `dyn Future` so its state machine compiles as a
/// separate Wasm function. V8 compiles Wasm lazily per function, so a cold
/// isolate compiles only the branches a request takes.
fn boxed<'a, T>(
    future: impl Future<Output = T> + 'a,
) -> std::pin::Pin<Box<dyn Future<Output = T> + 'a>> {
    Box::pin(future)
}

#[cfg(all(target_arch = "wasm32", feature = "browser-playback-worker"))]
fn owns_browser_playback_path(path: &str) -> bool {
    use nntune_core::playback_custody::{LEASE_PATH, RESOLVE_PATH};

    matches!(
        path,
        "/healthz"
            | "/api/library"
            | "/v1/library"
            | "/v1/artists"
            | "/v1/releases"
            | "/v1/tracks"
            | "/v1/me/likes/session"
            | "/v1/me/private-session"
            | "/v1/session/refresh"
            | "/v1/plays"
            | "/v1/plays/heartbeat"
            | LEASE_PATH
            | RESOLVE_PATH
    ) || crate::native_rest::play_end_target(path).is_some()
        || path.starts_with(handlers::browser_playback_relay::MEDIA_PREFIX)
        || path.starts_with(crate::catalogue::ART_PUBLIC_PREFIX)
        || catalogue_art::Target::path(path).is_some()
        || ["/v1/tracks/", "/v1/releases/"].into_iter().any(|prefix| {
            path.strip_prefix(prefix)
                .is_some_and(|id| !id.is_empty() && !id.contains('/'))
        })
}

#[cfg(all(target_arch = "wasm32", feature = "browser-playback-worker"))]
pub(crate) fn use_general_api(req: &Request, env: &Env) -> bool {
    let path = req.path();
    !owns_browser_playback_path(&path)
        || !matches!(
            env_string_raw(env, "PRIVATE_TRIAL_UPLOAD_ENABLED").as_deref(),
            None | Some("false")
        )
        || crate::production_smoke::production_smoke_deadline(env).is_some()
        || (path == "/healthz" && req.headers().has("x-nntune-smoke-scope").unwrap_or(true))
}

#[cfg(all(target_arch = "wasm32", feature = "browser-playback-worker"))]
pub(crate) async fn forward_general_api(
    req: &Request,
    env: &Env,
) -> WorkerResult<worker::web_sys::Response> {
    let start_ms = now_millis();
    let result: WorkerResult<worker::web_sys::Response> = async {
        use worker::wasm_bindgen::JsCast;

        // Send the original body stream and return the native response intact.
        // The SDK's HTTP adapter would rebuild it from normalized headers.
        let api: worker::worker_sys::Fetcher =
            private_browser_custody::service_fetcher(env, "API_GENERAL")?.into_rpc();
        let response = wasm_bindgen_futures::JsFuture::from(api.fetch(req.inner())?).await?;
        response.dyn_into().map_err(Into::into)
    }
    .await;
    if let Ok(response) = result {
        return Ok(response);
    }

    let trace_id = request_trace(req);
    let response = handlers::unavailable();
    let origin = req.headers().get("origin").ok().flatten();
    let cors = env_string(env, "RP_ORIGIN").map_or_else(Vec::new, |configured_origin| {
        cors_headers(response.status, origin.as_deref(), &configured_origin)
    });
    crate::request_reference::finish(
        render(&response, &cors, &trace_id),
        crate::logging::RequestLog {
            trace_id: &trace_id,
            route: "api_general",
            build_sha: &build_sha_from_env(env),
            start_ms,
        },
        false,
    )
    .map(Into::into)
}

/// A member's playlist cover. A `Response` body is text, so it is built here.
async fn playlist_cover<M, D, N>(
    ctx: &handlers::Ctx<'_, PgStore, M, D, N>,
    req: &handlers::Request,
    id: &str,
    trace: &str,
) -> WorkerResult<Response>
where
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let cors = |status| cors_headers(status, req.origin.as_deref(), &ctx.cfg.origin);
    let (mut response, status) =
        match handlers::member_playlists_http::cover_image(ctx, req, id).await {
            Ok(jpeg) => {
                let cache = "private, max-age=31536000, immutable";
                let image = ResponseBody::Body(jpeg);
                (
                    catalogue_art::image_response(image, "image/jpeg", cache)?,
                    200,
                )
            }
            Err(refusal) => return render(&refusal, &cors(refusal.status), trace),
        };
    for (name, value) in cors(status) {
        response.headers_mut().set(name, &value)?;
    }
    Ok(response)
}

pub async fn dispatch(mut req: Request, env: Env) -> WorkerResult<Response> {
    let trace_id = request_trace(&req);
    let start_ms = now_millis();
    let path = req.path();
    // Build identity first: every record below carries it, including the
    // fail-closed paths. An absent or invalid var becomes explicit
    // `"unknown"`, never a missing key.
    let build_sha = build_sha_from_env(&env);
    let finish_early = |result, route: &str| {
        crate::request_reference::finish(
            result,
            crate::logging::RequestLog {
                trace_id: &trace_id,
                route,
                build_sha: &build_sha,
                start_ms,
            },
            false,
        )
    };
    if path.starts_with(crate::catalogue::ART_PUBLIC_PREFIX) {
        let result = boxed(catalogue_art::public(&env, &path, req.method())).await;
        return finish_early(result, "/v1/art/{image}");
    }
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    if path == crate::request_fulfilment::runtime::CALLBACK_PATH {
        let result = boxed(crate::request_fulfilment::runtime::receive_callback(
            req, &env,
        ))
        .await;
        return finish_early(result, crate::request_fulfilment::runtime::CALLBACK_PATH);
    }
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    if crate::ingest_session_http::Route::claims(&path) {
        let result = boxed(crate::ingest_session_worker::dispatch(req, &env)).await;
        return finish_early(result, "/v1/ingest/sessions/{action}");
    }
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    if path == handlers::private_trial::worker::IDENTITY_PATH {
        let response = boxed(handlers::private_trial::worker::probe_identity(
            &req, &env, &build_sha, &trace_id,
        ))
        .await;
        return finish_early(render(&response, &[], &trace_id), "private_trial_identity");
    }
    let Some(config) = config_from_env(&env) else {
        // Misconfiguration is an operator problem; clients only ever see
        // the generic internal error (never which variable is wrong).
        let _ = emit_record(
            crate::logging::Level::Error,
            "api.start.misconfigured",
            &trace_id,
            serde_json::json!({"error_class": "internal_error", "build_sha": build_sha, "release": build_sha}),
        );
        return finish_early(internal_render(&trace_id), &served_display_path(&path));
    };
    // `GET /healthz` reports the same normalized identity the log lines carry.
    let config = config.with_build_sha(Some(build_sha.as_str()));
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    let trial = if req.method() == Method::Post && path == handlers::private_trial::PATH {
        let Some(selection) = handlers::private_trial::worker::selected(&env) else {
            return finish_early(
                render(&handlers::not_found(), &[], &trace_id),
                "private_trial",
            );
        };
        Some(selection)
    } else {
        None
    };
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    use crate::request_fulfilment::music_fixture;
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    let music_fixture = if path == music_fixture::PATH {
        let production_origin = req
            .url()
            .ok()
            .is_some_and(|url| url.origin().ascii_serialization() == "https://nntune.com");
        let plan = (req.method() == Method::Post && production_origin)
            .then(|| music_fixture::Plan::load(&env, &config, now_millis() / 1000))
            .flatten();
        let Some(plan) = plan else {
            return finish_early(
                render(&handlers::not_found(), &[], &trace_id),
                "music_fixture",
            );
        };
        Some(plan)
    } else {
        None
    };
    // Classify the body source from the actual runtime request, then
    // collect through the tested seam: a legitimate bodyless request
    // (`inner().body()` is `None`; `stream()` would error for it too) is
    // dispatchable empty input, while a present body whose stream cannot
    // be obtained — or whose chunks fail mid-read — is a transport
    // failure that the gate below rejects before any handler runs. The
    // declared length short-circuits oversized bodies and exposes a
    // short read (the runtime adapter hides a client abort as a clean
    // end-of-stream); chunked (length-less) oversized bodies stop
    // buffering at the same cap, and a chunked abort the adapter hides
    // is undetectable at this seam.
    let body_cap = handlers::max_body_bytes(req.method().as_ref(), &path);
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    let body_cap = trial
        .as_ref()
        .map_or(body_cap, |selection| selection.target().fixture.bytes());
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    let body_cap = if music_fixture.is_some() {
        music_fixture::BODY_CAP
    } else {
        body_cap
    };
    let collected = collect_worker_body(&mut req, body_cap).await;
    let mut headers_map = read_dispatch_headers(req.headers());
    // Header-only bearer transports (ADR 0010 native keys, the QA seam
    // bearer): the raw `Authorization` value rides the request's
    // `authorization` field only, never the cookie or query shapes (which
    // the gates never read). Nothing in this module logs header values.
    let request = handlers::Request {
        method: req.method().to_string(),
        path: route_path(req.method(), path.clone(), || req.url().ok()),
        cookie: headers_map.remove("cookie"),
        origin: headers_map.get("origin").cloned(),
        authorization: headers_map.remove("authorization"),
        // Raw Stripe signature for the billing webhook carve-out (header
        // keys are lowercased above): the signature IS the webhook's auth,
        // so it rides its own field, never the bearer gate.
        stripe_signature: headers_map.remove("stripe-signature"),
        // Template only: the gate replaces this with the collected bytes
        // on `Complete` and never dispatches it otherwise.
        body: Vec::new(),
    };
    // Stripe transport for this request: the provisioned test secret, or
    // fail-closed per call when unprovisioned (the handlers gate on the
    // same config before any Stripe call).
    let stripe = WorkerStripeTransport {
        secret_key: config.stripe_secret_key.clone(),
        #[cfg(all(test, not(target_arch = "wasm32")))]
        test_reply: None,
        #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
        webhook_script: None,
    };
    let ctx = handlers::Ctx {
        cfg: &config,
        store: &PgStore {
            app_client: Default::default(),
            env: Some(env.clone()),
            trace_id: trace_id.clone(),
            mirror_binding: MirrorBinding::from_env(&env),
            #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
            work_deadline_observer: None,
            #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
            cancel_token_observer: None,
            #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
            test_client: std::cell::RefCell::new(None),
            #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
            test_connect: None,
            #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
            test_mirror: None,
        },
        mailer: &WebhookMailer {
            origin: config.origin.clone(),
            env: env.clone(),
            trace_id: trace_id.clone(),
        },
        dialer: &SocketDialer,
        dns: &DohDns,
        stripe: &stripe,
        now: worker::Date::now().as_millis() / 1000,
        source_ip: client_source_ip(&headers_map),
    };
    #[cfg(not(feature = "browser-playback-worker"))]
    if req.method() == Method::Get && path.starts_with(crate::catalogue_share::PREFIX) {
        let query = req.url().ok().is_some_and(|url| url.query().is_some());
        let response = boxed(catalogue_share_public::serve(ctx.store, &path, query)).await;
        return finish_early(render(&response, &[], &trace_id), "/v1/share/{kind}/{mbid}");
    }
    if let Some(target) = catalogue_art::Target::path(&request.path) {
        let result =
            catalogue_art::route(&ctx, &request, &req, &env, target, &collected, &trace_id).await;
        return finish_early(result, "/v1/{catalogue}/artwork");
    }
    if request.method == "POST" && request.path == handlers::account_export::PATH {
        let result = account_export_response(&ctx, &request, &collected, &trace_id).await;
        return finish_early(result, handlers::account_export::PATH);
    }
    // The primary browser-playback profile forwards this path to the general API.
    if !cfg!(feature = "browser-playback-worker") {
        if let Some(PlaylistRoute::CoverImage(id)) = playlist_route(&request.path) {
            let result = playlist_cover(&ctx, &request, id, &trace_id).await;
            return finish_early(result, "/v1/playlist-covers/{id}/{n}");
        }
    }
    if request.path == crate::live_play_relay::RELAY_PATH {
        let lease_held = async |grant: &crate::play_grant::LiveGrant| {
            if !config.headless_playback {
                return Some(false);
            }
            let check = async {
                let db = ctx.store.connect().await?;
                let slots = query_playback_lease_slots(&db, &grant.user_id).await?;
                Ok::<_, StoreError>(crate::playback::lease_holds(
                    &slots,
                    &grant.play_id,
                    grant.lease_epoch,
                    ctx.now,
                ))
            };
            with_deadline(check, 4_500, StoreError).await.ok()
        };
        let result = boxed(crate::live_play_relay::relay(&req, &env, lease_held)).await;
        return finish_early(result, crate::live_play_relay::RELAY_PATH);
    }
    let served_method = request.method.clone();
    let served_path = served_display_path(&request.path);
    let stream_get = async |get: handlers::browser_playback_relay::StreamGet<'_>| {
        stream_service_get(&env, &req, &trace_id, get).await
    };
    let playback_response = match boxed(private_browser_custody::dispatch(
        &env, ctx.store, &config, &request, &collected,
    ))
    .await
    {
        // Custody dispatch only matches two static paths.
        Some(response) => Some((format!("POST {}", request.path), Ok(response))),
        None => boxed(relay_media(
            &ctx,
            &request,
            &collected,
            &headers_map,
            stream_get,
        ))
        .await
        .map(|response| ("GET /v1/plays/media/{track}/{tab}/{play}".into(), response)),
    };
    if let Some((route, result)) = playback_response {
        let result = result.and_then(|response| response.map_err(|_| handlers::unavailable()));
        let mut error_class = None;
        let response = result.or_else(|refusal| {
            error_class = response_error_code(refusal.status, &refusal.body);
            render(&refusal, &[], &trace_id)
        })?;
        let status = response.status_code();
        let level = if status >= 500 {
            crate::logging::Level::Error
        } else {
            crate::logging::Level::Info
        };
        let _ = emit_record(
            level,
            "api.request.served",
            &trace_id,
            serde_json::json!({
                "request_id": crate::logging::request_reference(&trace_id),
                "route": route,
                "status_code": status,
                "error_class": error_class.or_else(|| served_error_class(status, "")),
                "duration_ms": now_millis().saturating_sub(start_ms),
                "build_sha": build_sha,
                "release": build_sha,
            }),
        );
        return Ok(response);
    }
    let response = boxed(dispatch_collected(
        collected,
        request,
        async |collected_request| {
            #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
            if let Some(plan) = music_fixture.as_ref() {
                return boxed(handlers::publish_music_fixture(
                    &ctx,
                    collected_request,
                    &env,
                    plan,
                ))
                .await;
            }
            #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
            if let Some(selection) = trial.as_ref() {
                return boxed(handlers::private_trial::upload(
                    &ctx,
                    &collected_request,
                    Some(selection.target()),
                    async |permit, body| selection.run(&env, permit, body).await,
                ))
                .await;
            }
            let mut response =
                handle_with_transport_headers(&ctx, collected_request, &headers_map).await;
            #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
            if served_method == "GET" && path == "/healthz" && response.status == 200 {
                if let Some(version) = handlers::private_trial::worker::smoke_probe_version(
                    &env,
                    headers_map.get("x-nntune-smoke-scope").map(String::as_str),
                ) {
                    response
                        .extra_headers
                        .push(("x-nntune-smoke-version".into(), version));
                }
            }
            if served_method == "GET" && response.status == 200 {
                if let Some(origin) = catalogue_art::response_origin(&env, &path) {
                    // Boxed so the colour read adds no state to the dispatch future.
                    Box::pin(catalogue_art::decorate(&env, &origin, &path, &mut response)).await;
                }
            }
            response
        },
    ))
    .await;
    // One structured line per served request: route, status, latency, and
    // the error registry code when the response maps to one.
    let level = if response.status >= 500 {
        crate::logging::Level::Error
    } else {
        crate::logging::Level::Info
    };
    let mut fields = serde_json::json!({
        "request_id": crate::logging::request_reference(&trace_id),
        "route": format!("{served_method} {served_path}"),
        "status_code": response.status,
        "duration_ms": now_millis().saturating_sub(start_ms),
        "build_sha": build_sha,
        "release": build_sha,
    });
    if response.status >= 400 {
        if let Some(code) = served_error_class(response.status, &response.body) {
            fields["error_class"] = serde_json::Value::String(code);
        }
    }
    let _ = emit_record(level, "api.request.served", &trace_id, fields);
    // Exact match only: the configured origin is the one frontend origin
    // this Worker trusts with credentialed cross-origin calls. The raw
    // request Origin goes into the tested `cors_headers` decision — never
    // echoed directly.
    let cors = cors_headers(
        response.status,
        headers_map.get("origin").map(String::as_str),
        &config.origin,
    );
    render(&response, &cors, &trace_id)
}

fn served_error_class(status: u16, body: &str) -> Option<String> {
    response_error_code(status, body).or(match status {
        500.. => Some("server_error".to_owned()),
        400.. => Some("client_error".to_owned()),
        _ => None,
    })
}

/// Client address for audit rows and rate-limit keys. Header data is not
/// trusted: only a canonical IP literal survives, else `unknown`
/// (`vault::sanitize_source_ip`). `headers` keys are lowercased.
fn client_source_ip(headers: &HashMap<String, String>) -> String {
    crate::vault::sanitize_source_ip(headers.get("cf-connecting-ip").map(String::as_str))
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
#[path = "billing_store_postgres_test.rs"]
mod billing_store_postgres_test;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subsonic_get_album_filters_to_the_requested_release() {
        const ID: &str = "1de625a1-55a5-4f8a-96f9-6d0a2a37ddcd";
        let upper = ID.to_ascii_uppercase();
        let auth = "u=m&apiKey=k&c=probe&v=1.16.1&f=json";
        let filter = |method, path, query: &str, body: &str| {
            subsonic_album_filter(method, path, query, body)
        };
        let want = Some(ID.to_string());
        let get = format!("{auth}&id={upper}");
        assert_eq!(filter("GET", "/rest/getAlbum.view", &get, ""), want);
        assert_eq!(
            filter("POST", "/rest/getAlbum", auth, &format!("id={ID}")),
            want
        );
        assert_eq!(filter("GET", "/rest/getSong.view", &get, ""), None);
        assert_eq!(
            filter("GET", "/rest/getAlbum.view", &format!("{auth}&id=al-1"), ""),
            None
        );
        assert_eq!(
            filter("GET", "/rest/getAlbum.view", auth, &format!("id={ID}")),
            None
        );
    }

    #[test]
    fn stripe_livemode_is_live_only_on_an_exact_one() {
        let with = |v: Option<&'static str>| stripe_livemode(move |_| v.map(str::to_string));
        assert!(with(Some("1")));
        for v in [
            None,
            Some(""),
            Some("0"),
            Some("true"),
            Some("1 "),
            Some("01"),
        ] {
            assert!(!with(v), "{v:?} must stay test mode");
        }
    }

    #[test]
    fn production_mail_relay_url_requires_a_credential_free_send_endpoint() {
        let url = "https://nntune-mail-relay.example-account.workers.dev/send";
        assert!(production_mail_relay_url(url));
        for rejected in [
            format!("{url}/secret"),
            format!("{url}?secret=sample"),
            format!("{url}#sample"),
            url.replace("https://", "https://user:sample@"),
            url.replace(".workers.dev", ".workers.dev:443"),
            url.replace("example-account", "wrong.account"),
            url.replace("example-account", "-not-a-dns-label"),
        ] {
            assert!(!production_mail_relay_url(&rejected));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn stripe_invoice_list_rejects_nonadvancing_or_excess_pages() {
        use crate::stripe::{ListInvoices, StripeTransport};
        use std::{cell::Cell, rc::Rc};

        for (repeat, expected_calls) in [(true, 2), (false, 10)] {
            let calls = Rc::new(Cell::new(0_usize));
            let seen = Rc::clone(&calls);
            let stripe = WorkerStripeTransport {
                secret_key: None,
                test_reply: Some(Box::new(move |request| {
                    let n = seen.get();
                    let prior = if repeat { 0 } else { n.saturating_sub(1) };
                    assert_eq!(
                        request
                            .path
                            .contains(&format!("starting_after=in_fixture_{prior}")),
                        n > 0
                    );
                    seen.set(n + 1);
                    serde_json::json!({
                        "has_more": n < 10,
                        "data": [{"id": format!("in_fixture_{}", if repeat { 0 } else { n }), "status": "paid"}]
                    })
                })),
            };
            let result = stripe
                .list_invoices(ListInvoices {
                    customer_id: Some("cus_fixture".into()),
                    subscription_id: Some("sub_fixture".into()),
                    paid_only: true,
                    limit: 100,
                    starting_after: None,
                })
                .await;
            assert!(result.is_err());
            assert_eq!(calls.get(), expected_calls);
        }
    }

    fn snapshot_track() -> crate::catalogue::TrackDbRow {
        crate::catalogue::TrackDbRow {
            release_mbid: "release".into(),
            recording_mbid: "recording".into(),
            title: "café".into(),
            duration_ms: Some(1_234),
            medium_no: Some(1),
            track_no: Some(2),
            release_title: String::new(),
            artist_mbid: None,
            artist_name: None,
        }
    }

    fn assert_snapshot_refusal(response: nntune_subsonic::HttpResponse) {
        assert_eq!(response.status, 200);
        assert_eq!(response.content_type, "application/json");
        assert!(response.body.len() <= 1024);
        let json: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"subsonic-response": {
                "status": "failed",
                "version": nntune_subsonic::envelope::API_VERSION,
                "type": nntune_subsonic::envelope::SERVER_TYPE,
                "serverVersion": nntune_subsonic::envelope::SERVER_VERSION,
                "openSubsonic": true,
                "error": {"code": 0, "message": "Internal server error."}
            }})
        );
    }

    #[test]
    fn production_mount_returns_snapshot_refusal_before_dispatch() {
        // The native tests exercise the constructor without a Worker Env.
        // Pin the mount separately so bypassing it can't keep those tests green.
        let (mount, _) = include_str!("worker_entry.rs")
            .split_once("\npub async fn subsonic_mount(")
            .expect("production mount must exist")
            .1
            .split_once("\n}\n")
            .expect("production mount must have a closing brace");
        let (before_admission, admitted) = mount
            .split_once("with_production_snapshot(merged, async move {")
            .expect("mount delegates preparation to the construction guard");
        assert!(before_admission.contains("after_auth(auth, async |principal| {"));
        assert!(!before_admission.contains("catalogue_for_route("));
        let (gate, streams) = before_admission
            .split_once("core::member_refusal(")
            .expect("mount refuses non-admin accounts after authentication");
        assert!(
            gate.contains("subsonic_account(")
                && !gate.contains("subsonic_stream(")
                && !gate.contains("catalogue_art::")
        );
        assert!(
            streams.contains("subsonic_stream(") && streams.contains("private_listening_access(")
        );
        let (admitted, finish) = admitted
            .split_once("\n        })\n        .await\n    })")
            .expect("construction guard ends inside the authentication callback");
        assert!(admitted.contains("catalogue_for_route("));
        assert!(admitted.contains(".shared_library_with_title_limit("));
        assert!(admitted.contains("Some(SUBSONIC_ROW_TEXT_BYTES)"));
        assert!(before_admission.contains(
            "subsonic_stream(&env, store, &config, &principal, req, query, body, merged)"
        ));
        assert!(!admitted.contains("subsonic_account("));
        assert!(admitted
            .trim_end()
            .ends_with("respond_document(&app.handle(method, path, query, body))"));
        assert!(!finish.contains("app.handle("));

        let (before_store, before_dispatch) = admitted
            .split_once("ProductionStore::new(")
            .expect("dispatch store");
        assert!(!before_store.contains("app.handle("));
        assert!(before_dispatch.contains("app.handle("));
        assert!(!mount.contains("build_snapshot("));

        // Compare the entire account-to-store span, not a substring that could be commented out.
        let construction: String = before_store
            .split_once("let account = UserAccount {")
            .expect("account setup")
            .1
            .split_ascii_whitespace()
            .collect();
        let checked: String = r#"
            email, is_admin, is_manager: role == "manager",
            };
            let (artists, albums, songs) = match construct_production_subsonic_snapshot(
                &artist_rows, &release_rows, &track_rows, merged, PRODUCTION_SNAPSHOT_LIMITS,
            ) {
                Ok(snapshot) => snapshot,
                Err(response) => return respond_document(&response),
            };
            let snapshot = core::
        "#
        .split_ascii_whitespace()
        .collect();
        assert_eq!(construction, checked);
    }

    #[test]
    fn production_snapshot_preserves_empty_and_occurrence_identity() {
        use crate::subsonic_dispatch::ProductionStore;

        let snapshot = |tracks: &[crate::catalogue::TrackDbRow]| {
            construct_production_subsonic_snapshot(&[], &[], tracks, "", PRODUCTION_SNAPSHOT_LIMITS)
                .unwrap()
        };
        let (artists, albums, songs) = snapshot(&[]);
        assert!(artists.is_empty() && albums.is_empty() && songs.is_empty());

        let track = snapshot_track();
        let duplicate = crate::catalogue::TrackDbRow {
            medium_no: Some(2),
            ..track.clone()
        };
        let unique = crate::catalogue::TrackDbRow {
            recording_mbid: "other".into(),
            track_no: Some(3),
            ..track.clone()
        };
        let tracks = [duplicate, unique, track];
        let (_, _, songs) = snapshot(&tracks);
        assert_eq!(
            songs
                .iter()
                .map(|s| (s.id.as_str(), s.disc, s.track))
                .collect::<Vec<_>>(),
            [("recording", 1, 2), ("other", 1, 3), ("recording", 2, 2),]
        );
        assert!(ProductionStore::resolve_song_occurrence(&tracks, &songs, "recording").is_none());
        let resolved = ProductionStore::resolve_song_occurrence(&tracks, &songs, "other").unwrap();
        assert!(std::ptr::eq(resolved, &songs[1]));
    }

    #[test]
    fn mount_routes_terminal_paths_before_authentication() {
        for (path, status, body) in [
            ("/rest/hls.m3u8", 410, "Gone"),
            ("/rest/not-a-route.view", 404, "Not Found"),
            ("/rest/jukeboxControl.view", 200, "not supported"),
        ] {
            let response = pre_auth_subsonic_response("GET", path, "f=json", "").unwrap();
            assert_eq!(response.status, status, "{path}");
            assert!(String::from_utf8(response.body).unwrap().contains(body));
        }
        for endpoint in [
            "ping",
            "createPlaylist",
            "updatePlaylist",
            "deletePlaylist",
            "scrobble",
            "star",
            "unstar",
            "setRating",
            "savePlayQueue",
            "refreshPodcasts",
            "createPodcastChannel",
            "deletePodcastChannel",
        ] {
            let path = format!("/rest/{endpoint}.view");
            assert!(pre_auth_subsonic_response("GET", &path, "f=json", "").is_none());
        }
        assert!(pre_auth_subsonic_response(
            "GET",
            "/rest/getOpenSubsonicExtensions.view",
            "f=json",
            ""
        )
        .is_some());
    }

    #[test]
    fn production_snapshot_and_response_ceiling_fail_closed_without_catalogue_leak() {
        use crate::catalogue::{ReleaseDbRow, TrackDbRow};
        use crate::subsonic_dispatch::ProductionStore;
        use nntune_subsonic::{Identity, SubsonicApp, UserAccount};

        let releases = [ReleaseDbRow {
            mbid: "release".into(),
            title: "Canary Album".into(),
            release_type: None,
            year: Some(2026),
            artist_mbid: None,
            artist_name: Some("Canary Artist".into()),
        }];
        let base = snapshot_track();
        let over_row = TrackDbRow {
            title: format!(
                "Canary Track {}",
                "z".repeat(PRODUCTION_SNAPSHOT_LIMITS.row_text_bytes)
            ),
            ..base.clone()
        };
        let lim = PRODUCTION_SNAPSHOT_LIMITS;
        let refused =
            construct_production_subsonic_snapshot(&[], &releases, &[over_row], "f=json", lim)
                .unwrap_err();
        let txt = String::from_utf8(refused.body.clone()).unwrap();
        assert_snapshot_refusal(refused);
        assert!(!txt.contains("Canary") && !txt.contains("release"));

        let id = Identity {
            username: "nsu_synth".into(),
            email: "s@example.invalid".into(),
            is_admin: false,
        };
        let acct = UserAccount {
            email: "s@example.invalid".into(),
            is_admin: false,
            is_manager: false,
        };
        // Escaping inflates a title past the 1 MiB ceiling while the raw rows
        // stay inside the snapshot text budget. XML refuses control characters.
        let build = |unit: &str, repeat: usize| {
            let tracks: Vec<_> = (0..300)
                .map(|i| TrackDbRow {
                    recording_mbid: format!("rec-{i}"),
                    title: format!("Canary Track {}", unit.repeat(repeat)),
                    track_no: Some((i + 1) as i16),
                    ..base.clone()
                })
                .collect();
            let (a, al, s) =
                construct_production_subsonic_snapshot(&[], &releases, &tracks, "f=json", lim)
                    .unwrap();
            SubsonicApp::production(ProductionStore::new(
                id.clone(),
                acct.clone(),
                a,
                al,
                s,
                tracks,
                1,
            ))
        };
        let json_app = build("\"\u{1}\"", 400);
        let xml_app = build("\"", 700);
        for (sel, ct, app) in [
            ("f=json", "application/json", &json_app),
            ("f=xml", "application/xml", &xml_app),
            ("f=jsonp&callback=safe.cb", "application/json", &json_app),
        ] {
            let q = format!("apiKey=ok&id=release&{sel}");
            let res = app.handle("GET", "/rest/getAlbum", &q, "");
            let txt = String::from_utf8(res.body).unwrap();
            assert!(
                (res.status, res.content_type.as_str()) == (413, ct) && txt.len() <= 1024,
                "{sel}: {} {} {}",
                res.status,
                res.content_type,
                txt.len()
            );
            assert!(!txt.starts_with("/**/") && !txt.contains("safe.cb"));
            assert!(!txt.contains("Canary") && !txt.contains("release"));
        }
        let app = json_app;
        let ok = app.handle(
            "GET",
            "/rest/getAlbumList2",
            "apiKey=ok&type=newest&f=json",
            "",
        );
        assert!(
            ok.status == 200 && ok.body.len() <= nntune_subsonic::MAX_PRODUCTION_RESPONSE_BYTES
        );
        let json: serde_json::Value = serde_json::from_slice(&ok.body).unwrap();
        let response = &json["subsonic-response"];
        assert_eq!(response["status"], "ok");
        assert_eq!(response["albumList2"]["album"][0]["id"], "release");
        assert_eq!(response["albumList2"]["album"][0]["name"], "Canary Album");
    }

    #[tokio::test]
    async fn dormant_auth_refusals_block_catalogue_load() {
        use crate::subsonic_auth::AuthError;
        use crate::subsonic_dispatch::{auth_error_response, parse_error_response};
        use crate::subsonic_http::CredentialParseError;

        for (err, code) in [
            (AuthError::Unsupported, 42),
            (AuthError::Conflicting, 43),
            (AuthError::MissingSalt, 10),
            (AuthError::InvalidKey, 44),
            (AuthError::InvalidToken, 40),
            (AuthError::Unavailable, 0),
        ] {
            let loads = std::cell::Cell::new(0usize);
            let loads_ref = &loads;
            let res = after_auth(
                async { Err::<(), _>(auth_error_response("f=json&apiKey=nsk_synth", err)) },
                |_| async {
                    loads_ref.set(loads_ref.get() + 1);
                    Ok("Canary")
                },
            )
            .await
            .unwrap_err();
            let txt = String::from_utf8(res.body).unwrap();
            assert!(
                loads.get() == 0 && txt.len() <= 1024 && txt.contains(&format!("\"code\":{code}"))
            );
            assert!(!txt.contains("Canary") && !txt.contains("nsk_synth"));
        }
        for bad in ["apiKey=a&apiKey=b", "apiKey=%ZZ", "u[]=nsu_synth"] {
            let err = parse_subsonic_mount_credentials("GET", bad, "").unwrap_err();
            let txt = String::from_utf8(parse_error_response("f=json", err).body).unwrap();
            assert!(txt.len() <= 1024 && txt.contains("\"code\":0") && !txt.contains("nsu_synth"));
        }
        let query = "apiKey=query-synthetic";
        let body = "apiKey=body-synthetic";
        let get = parse_subsonic_mount_credentials("GET", query, body).unwrap();
        assert_eq!(get.api_key.as_deref(), Some("query-synthetic"));
        assert_eq!(
            parse_subsonic_mount_credentials("POST", query, body).unwrap_err(),
            CredentialParseError::DuplicateCredential,
        );
        for (method, query, body) in [
            ("GET", "p=", ""),
            ("GET", "apiKey=synthetic&p=enc%3A74657374", ""),
            ("POST", "apiKey=synthetic", "%70=enc%3A74657374"),
        ] {
            let response = subsonic_mount_credentials(method, query, body, "f=json").unwrap_err();
            let document: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            assert_eq!(document["subsonic-response"]["error"]["code"], 42);
        }
    }

    const REQUEST_TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";

    /// Test-only driver errors: the hostile string models a driver error
    /// whose message/detail carries identifiers (never logged — no code to
    /// extract), while the coded stub models one with a fixed-shape code.
    impl DriverErrorCode for &str {
        fn sqlstate(&self) -> Option<String> {
            None
        }
    }

    impl DriverErrorCode for () {
        fn sqlstate(&self) -> Option<String> {
            None
        }
    }

    struct CodedDriverError;
    impl DriverErrorCode for CodedDriverError {
        fn sqlstate(&self) -> Option<String> {
            Some("53300".to_string())
        }
    }

    /// Every names-only database failure event PgStore can emit beyond
    /// `api.db.connection_error`.
    const DB_FAILURE_EVENTS: [&str; 24] = [
        "api.db.mirror_unconfigured",
        "api.db.connect_failed.binding",
        "api.db.connect_failed.socket",
        "api.db.connect_failed.dial",
        "api.db.connect_failed.handshake",
        "api.db.connect_failed.mirror_binding",
        "api.db.connect_failed.mirror_socket",
        "api.db.connect_failed.mirror_dial",
        "api.db.connect_failed.mirror_handshake",
        "api.db.statement_failed.user_by_email",
        "api.db.statement_failed.insert_user",
        "api.db.statement_failed.reap_unverified_users",
        "api.db.statement_failed.insert_session",
        "api.db.statement_failed.claim_webhook_event",
        "api.db.statement_failed.release_webhook_event",
        "api.db.statement_failed.load_reconcile_input",
        "api.db.statement_failed.user_for_stripe_customer",
        "api.db.statement_failed.store_reconcile_outcome",
        "api.db.statement_failed.open_checkout_operation",
        "api.db.statement_failed.create_checkout_operation",
        "api.db.statement_failed.checkout_operation_by_id",
        "api.db.statement_failed.update_checkout_operation",
        "api.db.statement_failed.subsonic_account",
        "api.db.statement_failed.subsonic_member_catalogue",
    ];

    #[test]
    fn resolved_trace_reaches_response_mail_and_driver_diagnostics() {
        use futures_util::FutureExt;

        let hostile = "victim@example.com\r\nset-cookie: private-canary";
        for inbound in [Some(REQUEST_TRACE), None, Some(hostile)] {
            let trace_id = crate::logging::resolve_trace_id(inbound);
            assert!(crate::logging::is_valid_trace_id(&trace_id));
            if inbound == Some(REQUEST_TRACE) {
                assert_eq!(trace_id, REQUEST_TRACE);
            }
            for response in [
                handlers::Response {
                    status: 200,
                    body: r#"{"ok":true}"#.to_string(),
                    set_cookie: Some("session=synthetic; HttpOnly".to_string()),
                    retry_after: None,
                    extra_headers: Vec::new(),
                },
                handlers::Response {
                    status: 401,
                    body: r#"{"error":"unauthorized"}"#.to_string(),
                    set_cookie: None,
                    retry_after: None,
                    extra_headers: Vec::new(),
                },
                handlers::invalid_request(),
                handlers::preflight_response(),
                internal_response(),
            ] {
                let cors = cors_headers(
                    response.status,
                    Some("https://app.example"),
                    "https://app.example",
                );
                let pairs = render_header_pairs(&response, &cors, &trace_id);
                assert_eq!(
                    pairs
                        .iter()
                        .filter(|(name, _)| *name == crate::logging::TRACE_HEADER)
                        .count(),
                    1
                );
                assert!(
                    pairs.contains(&(crate::logging::TRACE_HEADER.to_string(), trace_id.clone()))
                );
                assert!(cors.iter().all(|pair| pairs
                    .iter()
                    .any(|(name, value)| name == pair.0 && value == &pair.1)));
                if let Some(cookie) = &response.set_cookie {
                    assert!(pairs.contains(&("set-cookie".to_string(), cookie.clone())));
                }
                assert!(!format!("{pairs:?}").contains(hostile));
            }
            for api_key in [None, Some("synthetic-mail-key")] {
                let captured =
                    webhook_header_pairs((crate::logging::TRACE_HEADER, &trace_id), api_key);
                assert!(captured.contains(&("content-type", "application/json".to_string())));
                assert!(captured.contains(&(crate::logging::TRACE_HEADER, trace_id.clone())));
                assert_eq!(
                    captured
                        .iter()
                        .find(|(name, _)| *name == "authorization")
                        .map(|(_, value)| value.as_str()),
                    api_key.map(|_| "Bearer synthetic-mail-key")
                );
                assert_eq!(captured.len(), if api_key.is_some() { 3 } else { 2 });
                assert!(!format!("{captured:?}").contains(hostile));
            }
            let line = PgStore::connection_diagnostic(
                std::future::ready(Err::<(), _>(
                    "postgres://private-role:private-password@private-host",
                )),
                &trace_id,
                "unknown",
            )
            .now_or_never()
            .expect("synthetic driver is ready")
            .expect("failure emits a record");
            let record: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(record.as_object().unwrap().len(), 6);
            assert_eq!(record["trace_id"], trace_id);
            assert_eq!(record["event"], "api.db.connection_error");
            assert_eq!(
                record["fields"],
                serde_json::json!({"error_class": "service_unavailable", "build_sha": "unknown", "release": "unknown"})
            );
            assert!(!line.contains("private-"));
            assert!(!line.contains(hostile));
            // A coded driver failure logs the fixed-shape code and nothing
            // else: exact field equality proves no message/detail leaked.
            let line = PgStore::connection_diagnostic(
                std::future::ready(Err::<(), _>(CodedDriverError)),
                &trace_id,
                "unknown",
            )
            .now_or_never()
            .expect("synthetic driver is ready")
            .expect("failure emits a record");
            let record: serde_json::Value = serde_json::from_str(&line).unwrap();
            assert_eq!(record["event"], "api.db.connection_error");
            assert_eq!(
                record["fields"],
                serde_json::json!({"error_class": "service_unavailable", "build_sha": "unknown", "release": "unknown", "sqlstate": "53300"})
            );
            assert!(!line.contains(hostile));
            // The code gate keeps only the 5-char shape: a real SqlState
            // constant passes, anything else (or nothing) maps to no field.
            assert_eq!(
                PgStore::sqlstate_of(Some(&tokio_postgres::error::SqlState::UNIQUE_VIOLATION)),
                Some("23505".to_string())
            );
            assert_eq!(PgStore::sqlstate_of(None), None);
            assert!(PgStore::connection_diagnostic(
                std::future::ready(Ok::<(), ()>(())),
                &trace_id,
                "unknown"
            )
            .now_or_never()
            .unwrap()
            .is_none());
            for event in DB_FAILURE_EVENTS {
                let line = PgStore::db_failure(event, &trace_id, "unknown", None)
                    .expect("every db failure event must pass the event validator");
                let record: serde_json::Value = serde_json::from_str(&line).unwrap();
                assert_eq!(record["event"], event);
                assert_eq!(
                    record["fields"],
                    serde_json::json!({"error_class": "service_unavailable", "build_sha": "unknown", "release": "unknown"})
                );
            }
        }
    }

    #[test]
    fn every_db_failure_event_is_emitted_from_its_store_path() {
        // The renderer test above calls `db_failure` directly; pin that the
        // production store paths actually name each event, so dropping an
        // emission site fails here. Slice the pre-test source so this
        // test's own literals cannot satisfy it.
        let source = include_str!("worker_entry.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let connect_body = production
            .split_once("async fn connect_owned(&self)")
            .expect("PgStore::connect_owned must exist")
            .1
            .split_once("\n    }\n")
            .expect("a closing brace must bound connect")
            .0;
        let mirror_body = production
            .split_once("async fn connect_mirror(&self)")
            .expect("PgStore::connect_mirror must exist")
            .1
            .split_once("\n    }\n")
            .expect("a closing brace must bound connect_mirror")
            .0;
        for body in [connect_body, mirror_body] {
            assert!(
                body.contains("Self::db_failure(") && body.contains("reached.get()"),
                "a failed connect must emit the phase it reached"
            );
        }
        for event in DB_FAILURE_EVENTS {
            if event == "api.db.mirror_unconfigured" {
                let gate = production
                    .split_once("fn require_mirror(&self)")
                    .unwrap()
                    .1
                    .split_once("\n    }\n")
                    .unwrap()
                    .0;
                assert!(gate.contains("self.statement_failed(\"api.db.mirror_unconfigured\")"));
                continue;
            }
            if let Some(phase) = event.strip_prefix("api.db.connect_failed.") {
                let literal = format!("\"api.db.connect_failed.{phase}\"");
                // Mirror phases live in the mirror connect; the app
                // phases in the app connect. Either body may not name
                // the other's phases, so an incident names its cluster.
                let body = if phase.starts_with("mirror_") {
                    mirror_body
                } else {
                    connect_body
                };
                assert!(body.contains(&literal), "connect must reach {event}");
                continue;
            }
            let (kind, operation) = event
                .strip_prefix("api.db.")
                .and_then(|rest| rest.split_once('.'))
                .expect("db failure events are api.db.<kind>.<operation>");
            let method = production
                .split_once(&format!("async fn {operation}(&self"))
                .or_else(|| {
                    production.split_once(&format!("async fn {operation}(\n        &self,"))
                })
                .unwrap_or_else(|| panic!("store method {operation} must exist"))
                .1
                .split_once("\n    async fn ")
                .expect("a following method must bound it")
                .0;
            let method = if operation == "subsonic_member_catalogue" {
                assert!(method.contains(
                    "self.subsonic_member_catalogue_with_cap(user_id, SUBSONIC_SNAPSHOT_CAP)"
                ));
                let (_, helper) = production
                    .split_once("async fn subsonic_member_catalogue_with_cap(")
                    .unwrap();
                helper.split_once("\n    async fn ").unwrap().0
            } else if operation == "load_reconcile_input" {
                assert!(method.contains("self.load_reconcile_input_on("));
                let (_, helper) = production
                    .split_once("async fn load_reconcile_input_on(")
                    .unwrap();
                helper.split_once("\n    async fn ").unwrap().0
            } else {
                method
            };
            assert_eq!(kind, "statement_failed", "unexpected db failure kind");
            let site = format!("self.statement_failed(\"{event}\")");
            assert!(method.contains(&site), "{operation} must emit {event}");
        }
    }

    #[test]
    fn art_advertising_covers_paged_tracks_and_the_track_read() {
        let release = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let row = serde_json::json!({"release_mbid": release, "art_url": "/old"});
        let want = format!("https://art.nntune.com/v1/art/release/{release}/500");
        for (path, mut body) in [
            ("/v1/tracks", serde_json::json!([row.clone()])),
            (
                "/v1/tracks",
                serde_json::json!({"items": [row.clone()], "next_cursor": null}),
            ),
            (
                "/v1/tracks/11111111-2222-3333-4444-555555555555",
                row.clone(),
            ),
        ] {
            catalogue_art::advertise("https://art.nntune.com", path, &mut body);
            let url = body
                .get("items")
                .map(|items| &items[0])
                .or_else(|| body.get(0))
                .unwrap_or(&body)["art_url"]
                .clone();
            assert_eq!(url, want.as_str(), "{path}");
        }
    }

    #[test]
    fn art_advertising_names_the_artist_image_and_skips_sub_resources() {
        let artist = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let mut detail = serde_json::json!({"artist": {"mbid": artist}, "albums": []});
        catalogue_art::advertise(
            "https://art.example",
            &format!("/v1/artists/{artist}"),
            &mut detail,
        );
        assert_eq!(
            detail["artist"]["image_url"],
            format!("https://art.example/v1/art/artist/{artist}/500").as_str()
        );
        let lyrics = serde_json::json!({"trackId": artist, "lines": []});
        let mut body = lyrics.clone();
        catalogue_art::advertise(
            "https://art.example",
            &format!("/v1/tracks/{artist}/lyrics"),
            &mut body,
        );
        assert_eq!(body, lyrics);
    }

    #[test]
    fn art_advertising_rewrites_the_paged_tracks_envelope() {
        let release = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
        let row = serde_json::json!({"release_mbid": release, "art_url": "/old"});
        let mut body = serde_json::json!({"items": [row], "next_cursor": null});
        catalogue_art::advertise("https://art.example", "/v1/tracks", &mut body);
        let want = format!("https://art.example/v1/art/release/{release}/500");
        assert_eq!(body["items"][0]["art_url"], want.as_str());
    }

    #[test]
    fn client_source_ip_takes_only_a_clean_cf_connecting_ip() {
        let headers = |value: Option<&str>| -> HashMap<String, String> {
            value
                .map(|v| ("cf-connecting-ip".to_string(), v.to_string()))
                .into_iter()
                .collect()
        };
        assert_eq!(
            client_source_ip(&headers(Some("203.0.113.7"))),
            "203.0.113.7"
        );
        assert_eq!(client_source_ip(&headers(None)), "unknown");
        assert_eq!(
            client_source_ip(&headers(Some("203.0.113.7\nINJECTED"))),
            "unknown"
        );
        // Only the Cloudflare-set header counts, never a client-forgeable one.
        let mut forged = HashMap::new();
        forged.insert("x-forwarded-for".to_string(), "203.0.113.7".to_string());
        assert_eq!(client_source_ip(&forged), "unknown");
    }

    #[test]
    fn served_display_path_hides_unknown_paths_and_queries() {
        assert_eq!(served_display_path("/v1/vault"), "unknown");
        assert_eq!(served_display_path("/healthz"), "/healthz");
        // A probe path carrying an address collapses to the sentinel ...
        assert_eq!(
            served_display_path("/v1/vault/victim@example.com"),
            "unknown"
        );
        assert_eq!(served_display_path("/probe/anything"), "unknown");
        // ... and query strings never reach the log either.
        assert_eq!(served_display_path("/v1/vault?token=abc"), "unknown");
        assert_eq!(served_display_path("/probe/x?token=abc"), "unknown");
        assert_eq!(
            served_display_path("/v1/me/likes?user_id=alice"),
            "/v1/me/likes"
        );
        assert_eq!(
            served_display_path("/v1/me/likes/import?user_id=alice"),
            "/v1/me/likes/import"
        );
        assert_eq!(served_display_path("/v1/me/likes/import/alice"), "unknown");
        assert_eq!(
            served_display_path("/v1/me/likes/track/Job_A?user_id=alice"),
            "/v1/me/likes/track/{target_id}"
        );
        for path in [
            "/v1/me/likes/track",
            "/v1/me/likes/track/",
            "/v1/me/likes/track//Job_A",
            "/v1/me/likes/track/Job_A/",
            "/v1/me/likes/track/Job_A/nested",
            "/v1/me/likes/release/Job_A",
        ] {
            assert_eq!(served_display_path(path), "unknown", "{path}");
        }
        assert_eq!(
            served_display_path("/v1/me/taste?user_id=bob"),
            "/v1/me/taste"
        );
        assert_eq!(served_display_path("/v1/me/taste/bob"), "unknown");
        assert_eq!(
            served_display_path("/v1/me/history?user_id=bob&cursor=Play_A"),
            "/v1/me/history"
        );
        assert_eq!(served_display_path("/v1/me/history/bob"), "unknown");
    }

    #[test]
    fn served_display_path_templates_catalogue_extras() {
        let id = "bbbbbbbb-0000-4000-8000-000000000001";
        for (path, want) in [
            (
                format!("/v1/artists/{id}/about"),
                "/v1/artists/{mbid}/about",
            ),
            (
                format!("/v1/artists/{id}/related?limit=3"),
                "/v1/artists/{mbid}/related",
            ),
            ("/v1/genres".into(), "/v1/genres"),
            (
                format!("/v1/genres/{id}/artists"),
                "/v1/genres/{mbid}/artists",
            ),
            (
                format!("/v1/release-groups/{id}/info"),
                "/v1/release-groups/{mbid}/info",
            ),
            (
                format!("/v1/tracks/{id}/credits"),
                "/v1/tracks/{mbid}/credits",
            ),
            (format!("/v1/genres/{id}"), "unknown"),
        ] {
            assert_eq!(served_display_path(&path), want, "{path}");
        }
    }

    /// Drive one ready future to completion on a noop waker (the gate
    /// answers without awaiting: the handler runs inline on `Complete`
    /// and never runs otherwise).
    fn drive_gate<F: Future>(future: F) -> F::Output {
        use std::task::{Context, Poll};
        let mut future = Box::pin(future);
        let mut cx = Context::from_waker(std::task::Waker::noop());
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(output) => output,
            Poll::Pending => panic!("the dispatch gate must answer without awaiting"),
        }
    }

    fn gate_request(method: &str, path: &str) -> handlers::Request {
        handlers::Request {
            method: method.to_string(),
            path: path.to_string(),
            cookie: None,
            origin: None,
            authorization: None,
            stripe_signature: None,
            body: Vec::new(),
        }
    }

    #[test]
    fn dispatch_gate_answers_oversize_uniformly_without_dispatching() {
        // The handler must never run on a rejected body: reaching it
        // would let a truncated upload act.
        let probe = |collected: CollectedBody, method: &str, path: &str| {
            drive_gate(dispatch_collected(
                collected,
                gate_request(method, path),
                |_| async { panic!("rejected bodies never dispatch") },
            ))
        };
        // Oversized stays route-blind: the seam runs before
        // authentication, so a route-distinctive 413 for the admin
        // ingest path would disclose it to unauthenticated callers.
        // The route's own 413 lives only in the in-handler pre-gate,
        // for direct-handle callers that reach it.
        let admin = probe(CollectedBody::Oversized, "POST", "/v1/admin/ingest");
        assert_eq!(admin.status, 400);
        assert_eq!(
            admin.body,
            r#"{"code":"invalid_request","message":"invalid request","retryable":false}"#
        );
        // Every other oversized route answers the same generic 400, and
        // a transport failure is never an upload-shaped answer.
        let other = probe(CollectedBody::Oversized, "POST", "/api/ingest");
        assert_eq!(other.status, 400);
        assert_eq!(other.body, admin.body);
        let failed = probe(CollectedBody::TransportFailure, "POST", "/v1/admin/ingest");
        assert_eq!(failed.status, 400);
        assert_eq!(failed.body, other.body);
        // A complete body still dispatches with the bytes in place.
        let seen = drive_gate(dispatch_collected(
            CollectedBody::Complete(vec![1, 2, 3]),
            gate_request("POST", "/v1/admin/ingest"),
            |request| async move {
                assert_eq!(request.body, vec![1, 2, 3]);
                handlers::invalid_request()
            },
        ));
        assert_eq!(seen.status, 400);
    }

    #[test]
    fn emit_record_renders_the_served_line_and_drops_rejected_fields() {
        let line = emit_record(
            crate::logging::Level::Info,
            "api.request.served",
            "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c",
            serde_json::json!({
                "route": "POST /v1/auth/magic/start",
                "status_code": 200,
                "duration_ms": 12,
            }),
        )
        .expect("served line must render");
        let parsed: serde_json::Value =
            serde_json::from_str(&line).expect("record must be one JSON object");
        let object = parsed.as_object().expect("record must be an object");
        assert_eq!(object.len(), 6, "exactly the six envelope keys");
        assert_eq!(object["worker"], "api");
        assert_eq!(object["event"], "api.request.served");
        assert_eq!(object["fields"]["route"], "POST /v1/auth/magic/start");
        // Fail-closed: a banned key or secret-like value drops the line.
        assert!(emit_record(
            crate::logging::Level::Info,
            "api.request.served",
            "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c",
            serde_json::json!({"route": "GET unknown", "session_id": "s"}),
        )
        .is_none());
        assert!(
            emit_record(
                crate::logging::Level::Info,
                "api.request.served",
                "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c",
                serde_json::json!({"route": "GET /v1/vault/victim@example.com"}),
            )
            .is_none(),
            "address-carrying route value must not become a log line"
        );
    }

    #[test]
    fn served_line_carries_build_sha_known_or_unknown() {
        // The wiring (`dispatch` always sets the key) is pinned by the
        // source-presence test below; this pins the rendered shape: a known
        // SHA and the explicit unknown marker both survive validation and
        // keep the six-key envelope.
        for sha in [
            "0123456789abcdef0123456789abcdef01234567",
            crate::logging::BUILD_SHA_UNKNOWN,
        ] {
            let normalized = crate::logging::parse_build_sha(Some(sha));
            let line = emit_record(
                crate::logging::Level::Info,
                "api.request.served",
                "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c",
                serde_json::json!({
                    "route": "GET /healthz",
                    "status_code": 200,
                    "duration_ms": 3,
                    "build_sha": normalized,
                }),
            )
            .expect("served line with build_sha must render");
            let parsed: serde_json::Value =
                serde_json::from_str(&line).expect("record must be one JSON object");
            let object = parsed.as_object().expect("record must be an object");
            assert_eq!(object.len(), 6, "exactly the six envelope keys");
            assert_eq!(object["fields"]["build_sha"], sha);
        }
    }

    #[test]
    fn dispatch_wires_build_sha_into_every_emit_site() {
        // `build_sha_from_env` needs a wasm Env, so pin the call sites the
        // same way the keyring matrix pins `config_from_env`: slice the
        // pre-test source so this test's own literals cannot satisfy it.
        // Every api record (served, misconfigured, db connection_error)
        // must carry the normalized key — never a missing key or a raw var.
        let source = include_str!("worker_entry.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        assert!(
            production.contains("fn build_sha_from_env("),
            "the BUILD_SHA reader must exist"
        );
        assert!(
            production.contains("crate::logging::parse_build_sha"),
            "the reader must normalize through the shared validator"
        );
        // The served `build_sha` key is set on the `fields` value built
        // before the `emit_record` call, so a forward window from the event
        // name would miss it: pin the enclosing function bodies instead.
        let dispatch_body = production
            .split_once("pub async fn dispatch(")
            .expect("dispatch must exist")
            .1
            .split_once("\nfn ")
            .expect("a following fn must bound dispatch")
            .0;
        for event in ["api.request.served", "api.start.misconfigured"] {
            assert!(dispatch_body.contains(event), "dispatch must emit {event}");
        }
        // Match the key literal inside the `json!` fields, not the bare
        // substring: `let build_sha = …` alone must never satisfy this.
        // `dispatch` emits ordinary, media and misconfiguration records.
        assert_eq!(
            dispatch_body.matches("\"build_sha\": build_sha").count(),
            3,
            "each dispatch log must carry the build_sha key"
        );
        let store_body = production
            .split_once("impl PgStore")
            .expect("PgStore impl must exist")
            .1
            .split_once("\nfn user_from_row")
            .expect("a following fn must bound the impl")
            .0;
        assert!(
            store_body.contains("api.db.connection_error"),
            "PgStore::connect must emit api.db.connection_error"
        );
        assert!(
            store_body.contains("\"build_sha\": build_sha"),
            "the db connection_error site must carry the build_sha key"
        );
    }

    fn previous_43() -> String {
        // 32 bytes as unpadded base64url (43 chars), like the template.
        crate::b64::encode(&[7u8; 32])
    }

    #[cfg(target_arch = "wasm32")]
    fn assert_render_security_headers(response: &handlers::Response) {
        let rendered = render(response, &[], REQUEST_TRACE).expect("response renders");
        let headers = rendered.headers();
        assert_eq!(rendered.status_code(), response.status);
        assert_eq!(
            headers
                .get("content-type")
                .expect("content-type header is readable")
                .as_deref(),
            Some("application/json; charset=utf-8")
        );
        assert_eq!(
            headers
                .get("content-security-policy")
                .expect("CSP header is readable")
                .as_deref(),
            Some("default-src 'none'; frame-ancestors 'none'")
        );
        assert_eq!(
            headers
                .get("x-content-type-options")
                .expect("nosniff header is readable")
                .as_deref(),
            Some("nosniff")
        );
        assert_eq!(
            headers
                .get("cache-control")
                .expect("cache-control header is readable")
                .as_deref(),
            Some("no-store")
        );
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn assert_render_security_headers(response: &handlers::Response) {
        // wasm-bindgen Response accessors cannot run on native targets.
        let headers = render_header_pairs(response, &[], REQUEST_TRACE);
        assert!(headers.contains(&(
            "content-security-policy".to_string(),
            "default-src 'none'; frame-ancestors 'none'".to_string()
        )));
        assert!(headers.contains(&("x-content-type-options".to_string(), "nosniff".to_string())));
        assert!(headers.contains(&("cache-control".to_string(), "no-store".to_string())));
    }

    #[test]
    fn render_exposes_library_binding_only_to_the_allowed_origin() {
        let binding = handlers::SESSION_BINDING_HEADER.to_string();
        let response = handlers::Response {
            status: 200,
            body: "[]".into(),
            set_cookie: None,
            retry_after: None,
            extra_headers: vec![(binding.clone(), "opaque-binding".into())],
        };
        let allowed = "https://app.example";
        for origin in [None, Some(allowed), Some("https://other.example")] {
            let cors = cors_headers(response.status, origin, allowed);
            let headers = render_header_pairs(&response, &cors, REQUEST_TRACE);
            assert!(headers.contains(&(binding.clone(), "opaque-binding".into())));
            assert!(headers.contains(&("cache-control".into(), "no-store".into())));
            assert_eq!(
                headers.contains(&("access-control-expose-headers".into(), binding.clone())),
                origin == Some(allowed)
            );
        }
    }

    #[test]
    fn render_adds_security_headers_to_successful_json() {
        let response = handlers::Response {
            status: 200,
            body: r#"{"ok":true}"#.to_string(),
            set_cookie: None,
            retry_after: None,
            extra_headers: Vec::new(),
        };
        let headers = render_header_pairs(&response, &[], REQUEST_TRACE);

        assert!(headers.contains(&(
            "content-type".to_string(),
            "application/json; charset=utf-8".to_string()
        )));
        assert_render_security_headers(&response);
    }

    #[test]
    fn render_adds_security_headers_to_json_errors() {
        let response = handlers::Response {
            status: 400,
            body: r#"{"error":"invalid request"}"#.to_string(),
            set_cookie: None,
            retry_after: None,
            extra_headers: Vec::new(),
        };

        assert_render_security_headers(&response);
    }

    #[test]
    fn render_includes_retry_after_only_when_set() {
        let throttled = handlers::Response {
            status: crate::rate_limit::RATE_LIMIT_STATUS,
            body: r#"{"error":"rate_limited"}"#.to_string(),
            set_cookie: None,
            retry_after: Some(3600),
            extra_headers: Vec::new(),
        };
        let headers = render_header_pairs(&throttled, &[], REQUEST_TRACE);
        assert!(headers.contains(&(
            crate::rate_limit::RETRY_AFTER_HEADER.to_string(),
            "3600".to_string()
        )));
        let plain = handlers::Response {
            status: 200,
            body: r#"{"ok":true}"#.to_string(),
            set_cookie: None,
            retry_after: None,
            extra_headers: Vec::new(),
        };
        let headers = render_header_pairs(&plain, &[], REQUEST_TRACE);
        assert!(!headers
            .iter()
            .any(|(name, _)| *name == crate::rate_limit::RETRY_AFTER_HEADER));
    }

    #[test]
    fn hyperdrive_attestation_fails_closed_without_explicit_opt_in() {
        // The Worker must not serve auth reads unless the operator
        // attested a cache-disabled Hyperdrive config for that env.
        assert!(hyperdrive_caching_disabled_attested(Some("1".to_string())));
        assert!(hyperdrive_caching_disabled_attested(Some(
            "true".to_string()
        )));
        assert!(hyperdrive_caching_disabled_attested(Some(
            "TRUE".to_string()
        )));
        for raw in [
            None,
            Some(String::new()),
            Some("0".to_string()),
            Some("false".to_string()),
            Some("yes".to_string()),
        ] {
            assert!(!hyperdrive_caching_disabled_attested(raw));
        }
    }

    #[test]
    fn rotation_matrix_without_staged_previous_is_steady_state() {
        // Ending a rotation (previous deleted, flag removal racing the
        // deploy) must never fail startup.
        assert_eq!(staged_previous_secret(None, false), Ok(None));
        assert_eq!(staged_previous_secret(None, true), Ok(None));
    }

    #[test]
    fn rotation_matrix_stray_previous_fails_closed() {
        // A previous secret outside a recorded rotation is an unexpected
        // second secret: refuse to start rather than widen signing scope.
        assert_eq!(staged_previous_secret(Some(previous_43()), false), Err(()));
    }

    #[test]
    fn rotation_matrix_recorded_window_accepts_strict_previous() {
        let previous = staged_previous_secret(Some(previous_43()), true);
        assert_eq!(previous, Ok(Some(vec![7u8; 32])));
    }

    #[test]
    fn rotation_matrix_recorded_window_rejects_bad_previous() {
        // Padded std-base64 is rejected like every other secret codec.
        assert_eq!(
            staged_previous_secret(
                Some("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string()),
                true
            ),
            Err(())
        );
        // Short secrets can neither mint nor verify.
        assert_eq!(
            staged_previous_secret(Some(crate::b64::encode(&[7u8; 16])), true),
            Err(())
        );
        assert_eq!(staged_previous_secret(Some(String::new()), true), Err(()));
    }

    fn kek_vars(pairs: &[(&str, String)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(name, value)| (name.to_string(), value.clone()))
            .collect()
    }

    fn kek_lookup(vars: &HashMap<String, String>) -> impl Fn(&str) -> Option<String> + '_ {
        |name: &str| vars.get(name).cloned()
    }

    fn kek_b64(byte: u8) -> String {
        crate::b64::encode(&[byte; 32])
    }

    #[test]
    fn kek_set_legacy_single_key_mode_is_preserved() {
        // No VAULT_KEK_CURRENT: exactly the pre-versioned behavior —
        // VAULT_KEK_BASE64 + VAULT_KEK_VERSION, both required, no priors.
        let vars = kek_vars(&[
            ("VAULT_KEK_BASE64", kek_b64(9)),
            ("VAULT_KEK_VERSION", "41".to_string()),
        ]);
        let set = kek_set_from_lookup(kek_lookup(&vars)).expect("legacy config parses");
        assert_eq!(set.kek, [9u8; 32]);
        assert_eq!(set.version, 41);
        assert!(set.priors.is_empty());
        for missing in ["VAULT_KEK_BASE64", "VAULT_KEK_VERSION"] {
            let mut vars = vars.clone();
            vars.remove(missing);
            assert!(
                kek_set_from_lookup(kek_lookup(&vars)).is_none(),
                "legacy mode without {missing} must refuse to start"
            );
            // Present-but-empty legacy vars refuse like missing ones:
            // the raw lookup preserves presence, the legacy path
            // filters empties itself.
            let mut vars = vars.clone();
            vars.insert(missing.to_string(), String::new());
            assert!(
                kek_set_from_lookup(kek_lookup(&vars)).is_none(),
                "legacy mode with blanked {missing} must refuse to start"
            );
        }
    }

    #[test]
    fn kek_set_legacy_mode_ignores_versioned_vars() {
        // Provisioning V1 ahead of the cutover deploy must not change
        // serving behavior while VAULT_KEK_CURRENT is still unset.
        let vars = kek_vars(&[
            ("VAULT_KEK_BASE64", kek_b64(9)),
            ("VAULT_KEK_VERSION", "41".to_string()),
            ("VAULT_KEK_V1", kek_b64(1)),
        ]);
        let set = kek_set_from_lookup(kek_lookup(&vars)).expect("legacy config parses");
        assert_eq!(set.kek, [9u8; 32]);
        assert_eq!(set.version, 41);
        assert!(set.priors.is_empty());
    }

    #[test]
    fn kek_set_versioned_mode_selects_current_and_priors() {
        // VAULT_KEK_CURRENT=2: writes select V2, V1 is a retained prior,
        // and legacy vars are ignored (cutover deploy still has them set).
        let vars = kek_vars(&[
            ("VAULT_KEK_CURRENT", "2".to_string()),
            ("VAULT_KEK_V2", kek_b64(2)),
            ("VAULT_KEK_V1", kek_b64(1)),
            ("VAULT_KEK_BASE64", kek_b64(9)),
            ("VAULT_KEK_VERSION", "41".to_string()),
        ]);
        let set = kek_set_from_lookup(kek_lookup(&vars)).expect("versioned config parses");
        assert_eq!(set.kek, [2u8; 32]);
        assert_eq!(set.version, 2);
        assert_eq!(set.priors, vec![(1, [1u8; 32])]);
    }

    #[test]
    fn kek_set_versioned_mode_fails_closed() {
        let legacy = vec![
            ("VAULT_KEK_BASE64", kek_b64(9)),
            ("VAULT_KEK_VERSION", "41".to_string()),
        ];
        // Missing current key: a half-cutover never serves legacy writes.
        let mut vars = kek_vars(&legacy);
        vars.insert("VAULT_KEK_CURRENT".to_string(), "2".to_string());
        vars.insert("VAULT_KEK_V1".to_string(), kek_b64(1));
        assert!(kek_set_from_lookup(kek_lookup(&vars)).is_none());
        // Present-but-unparsable CURRENT: the operator asked for a
        // cutover, so silently serving legacy would split-brain the
        // ceremony's current version.
        let mut vars = kek_vars(&legacy);
        vars.insert("VAULT_KEK_CURRENT".to_string(), "two".to_string());
        assert!(kek_set_from_lookup(kek_lookup(&vars)).is_none());
        // Present-but-empty CURRENT (a dashboard "clear this var"):
        // fails closed, never downgrades to legacy mode while the
        // retained legacy vars are still set.
        let mut vars = kek_vars(&legacy);
        vars.insert("VAULT_KEK_CURRENT".to_string(), String::new());
        vars.insert("VAULT_KEK_V2".to_string(), kek_b64(2));
        assert!(
            kek_set_from_lookup(kek_lookup(&vars)).is_none(),
            "blanked CURRENT must refuse to start, not serve legacy writes"
        );
        // Blanked CURRENT with no legacy fallback also refuses.
        let vars = kek_vars(&[("VAULT_KEK_CURRENT", String::new())]);
        assert!(kek_set_from_lookup(kek_lookup(&vars)).is_none());
        // Whitespace-only CURRENT (a dashboard value of a single space,
        // or "2 " from a stray paste): refused by the blank guard, never
        // silently read as absent — and never parsed as a version.
        for blank in [" ", "  ", "2 ", "\t"] {
            let mut vars = kek_vars(&legacy);
            vars.insert("VAULT_KEK_CURRENT".to_string(), blank.to_string());
            vars.insert("VAULT_KEK_V2".to_string(), kek_b64(2));
            assert!(
                kek_set_from_lookup(kek_lookup(&vars)).is_none(),
                "whitespace-only CURRENT {blank:?} must refuse to start"
            );
        }
        // Present-but-invalid priors fail startup, never serve half-keyed.
        for bad in [
            "!!!not-base64!!!".to_string(),
            // Padded std-base64 is rejected like every other secret codec.
            "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".to_string(),
            // Short keys can neither wrap nor unwrap.
            crate::b64::encode(&[1u8; 16]),
        ] {
            let vars = kek_vars(&[
                ("VAULT_KEK_CURRENT", "2".to_string()),
                ("VAULT_KEK_V2", kek_b64(2)),
                ("VAULT_KEK_V1", bad),
            ]);
            assert!(
                kek_set_from_lookup(kek_lookup(&vars)).is_none(),
                "invalid retained prior must refuse to start"
            );
        }
        // Blanked staged prior: fails closed, never silently treated
        // as unprovisioned.
        let vars = kek_vars(&[
            ("VAULT_KEK_CURRENT", "2".to_string()),
            ("VAULT_KEK_V2", kek_b64(2)),
            ("VAULT_KEK_V1", String::new()),
        ]);
        assert!(
            kek_set_from_lookup(kek_lookup(&vars)).is_none(),
            "blanked retained prior must refuse to start"
        );
        // Blanked current key: fails closed like a missing one.
        let vars = kek_vars(&[
            ("VAULT_KEK_CURRENT", "2".to_string()),
            ("VAULT_KEK_V2", String::new()),
            ("VAULT_KEK_V1", kek_b64(1)),
        ]);
        assert!(
            kek_set_from_lookup(kek_lookup(&vars)).is_none(),
            "blanked current key must refuse to start"
        );
    }

    #[test]
    fn kek_set_discovery_window_bounds() {
        // CURRENT=20: the window is 12..=28 — boundary versions provision,
        // anything outside stays unprovisioned (reads for it fail closed
        // per-row, like any unknown version).
        let vars = kek_vars(&[
            ("VAULT_KEK_CURRENT", "20".to_string()),
            ("VAULT_KEK_V20", kek_b64(20)),
            ("VAULT_KEK_V12", kek_b64(12)),
            ("VAULT_KEK_V11", kek_b64(11)),
            ("VAULT_KEK_V28", kek_b64(28)),
            ("VAULT_KEK_V29", kek_b64(29)),
        ]);
        let set = kek_set_from_lookup(kek_lookup(&vars)).expect("window config parses");
        assert_eq!(set.version, 20);
        let versions: Vec<u32> = set.priors.iter().map(|(v, _)| *v).collect();
        assert_eq!(versions, vec![12, 28]);
        assert_eq!(
            KEK_VERSION_WINDOW,
            20 - 12,
            "pin the window the boundary test assumes"
        );
    }

    #[test]
    fn kek_set_discovery_window_saturates_at_zero() {
        // CURRENT=2: the low edge saturates instead of wrapping — V0
        // provisions when present.
        let vars = kek_vars(&[
            ("VAULT_KEK_CURRENT", "2".to_string()),
            ("VAULT_KEK_V2", kek_b64(2)),
            ("VAULT_KEK_V0", kek_b64(0)),
        ]);
        let set = kek_set_from_lookup(kek_lookup(&vars)).expect("saturating config parses");
        assert_eq!(set.priors, vec![(0, [0u8; 32])]);
    }

    #[test]
    fn config_from_env_provisions_the_kek_set() {
        // `config_from_env` needs a wasm Env, so pin its KEK wiring the
        // same way the keyring matrix pins its call site: slice ONLY the
        // fn body out of the pre-test source, so this test's own
        // literals cannot satisfy the assertions.
        let source = include_str!("worker_entry.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let body = production
            .split_once("fn config_from_env(")
            .expect("config_from_env must exist")
            .1
            .split_once("\nfn ")
            .expect("a following fn must bound the body")
            .0;
        assert!(
            body.contains("kek_set_from_lookup(|name| env_string_raw(env, name))"),
            "config_from_env must build the KEK set from the presence-preserving env lookup"
        );
        assert!(
            body.contains(".with_prior_keks(kek_set.priors)"),
            "config_from_env must provision the retained priors on the Config"
        );
        assert!(
            body.contains("kek_set.kek") && body.contains("kek_set.version"),
            "Config::new must take the selected current key and version"
        );
    }

    #[test]
    fn env_string_raw_preserves_presence_without_filtering() {
        // `env_string_raw` needs a wasm Env, so pin its
        // presence-preserving body the same way the KEK wiring pins its
        // call site: slice ONLY the fn out of the pre-test source, so
        // this test's own literals cannot satisfy the assertions.
        // Reverting the body to empty-filtering (the pre-PR production
        // behavior) would silently downgrade a blanked
        // VAULT_KEK_CURRENT to legacy mode with the suite green — the
        // KEK unit tests drive `kek_set_from_lookup` through a HashMap
        // closure, never through this fn. Each slice is bounded at the
        // fn's own closing brace: these are negative assertions, so the
        // looser next-fn bound would sweep in the neighboring
        // const/struct and go brittle.
        let source = include_str!("worker_entry.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let raw_body = production
            .split_once("fn env_string_raw(")
            .expect("env_string_raw must exist")
            .1
            .split_once("\n}\n")
            .expect("env_string_raw must close")
            .0;
        assert!(
            !raw_body.contains("is_empty"),
            "env_string_raw must not filter empty values: presence preservation is the fail-closed decision's input"
        );
        assert!(
            !raw_body.contains(".filter("),
            "env_string_raw must not filter: the only empty filter lives in env_string"
        );
        // `env_string` stays the single place that maps present-but-empty
        // to absent.
        let body = production
            .split_once("fn env_string(")
            .expect("env_string must exist")
            .1
            .split_once("\n}\n")
            .expect("env_string must close")
            .0;
        assert!(
            body.contains("env_string_raw(env, name).filter(|s| !s.is_empty())"),
            "env_string must stay exactly the raw lookup plus the single empty filter"
        );
    }

    #[test]
    fn native_rest_pepper_matrix_is_both_or_neither() {
        // `config_from_env` needs a wasm Env, so pin its keyring matrix
        // the same way the overlay test pins its call site: slice ONLY
        // the fn body out of the pre-test source, so this test's own
        // literals cannot satisfy the assertions. Unset means the
        // endpoints fail closed per-request (never a startup refusal, so
        // provisioning is never a flag-day); half-set (one half without
        // the other) refuses to start like the stray session-secret
        // previous; a short pepper refuses to start like every other
        // secret codec.
        let source = include_str!("worker_entry.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let body = production
            .split_once("fn config_from_env(")
            .expect("config_from_env must exist")
            .1
            .split_once("\nfn ")
            .expect("a following fn must bound the body")
            .0;
        assert!(
            body.contains("NATIVE_REST_PEPPER_BASE64"),
            "config_from_env must read the native REST pepper"
        );
        assert!(
            body.contains("NATIVE_REST_PEPPER_VERSION"),
            "config_from_env must read the native REST pepper version"
        );
        assert!(
            body.contains("with_native_rest_pepper("),
            "config_from_env must provision the keyring when both halves validate"
        );
        assert!(
            body.contains("MIN_SECRET_LEN"),
            "the pepper must meet the same minimum as every other secret"
        );
        // The half-configured refusal: one half present without the other
        // must fail startup, never serve half-keyed.
        assert!(
            body.contains("(None, Some(_)) | (Some(_), None)"),
            "a half-configured keyring must refuse to start"
        );
    }

    #[test]
    fn cors_allow_list_is_exact_match_only() {
        let cfg = "https://app.example.com";
        assert_eq!(
            allowed_cors_origin(Some("https://app.example.com"), cfg),
            Some("https://app.example.com")
        );
        assert_eq!(allowed_cors_origin(None, cfg), None);
        assert_eq!(
            allowed_cors_origin(Some("https://evil.example.com"), cfg),
            None
        );
        // Trailing slash, case and scheme differences are different origins.
        assert_eq!(
            allowed_cors_origin(Some("https://app.example.com/"), cfg),
            None
        );
        assert_eq!(
            allowed_cors_origin(Some("HTTPS://APP.EXAMPLE.COM"), cfg),
            None
        );
        assert_eq!(
            allowed_cors_origin(Some("http://app.example.com"), cfg),
            None
        );
    }

    #[test]
    fn cors_headers_exact_match_grants_credentialed_headers() {
        let cfg = "https://app.example.com";
        let headers = cors_headers(200, Some("https://app.example.com"), cfg);
        assert_eq!(
            headers,
            vec![
                (
                    "access-control-allow-origin",
                    "https://app.example.com".to_string()
                ),
                ("vary", "origin".to_string()),
                ("access-control-allow-credentials", "true".to_string()),
            ]
        );
        assert!(headers.iter().all(|(_, v)| v != "*"));
    }

    #[test]
    fn cors_headers_untrusted_origins_get_nothing() {
        let cfg = "https://app.example.com";
        for origin in [
            None,
            Some("https://evil.example.com"),
            Some("https://app.example.com/"),
            Some("HTTPS://APP.EXAMPLE.COM"),
            Some("http://app.example.com"),
            Some("*"),
        ] {
            assert!(cors_headers(200, origin, cfg).is_empty(), "{origin:?}");
            assert!(cors_headers(204, origin, cfg).is_empty(), "{origin:?}");
        }
    }

    #[test]
    fn stream_origin_reads_only_the_stream_public_origin_var() {
        let lookup = |name: &str| (name == "STREAM_PUBLIC_ORIGIN").then(|| "value".to_string());
        assert_eq!(stream_origin_from_lookup(lookup).as_deref(), Some("value"));
        assert_eq!(stream_origin_from_lookup(|_| None), None);
    }

    #[test]
    fn play_grant_secret_overlay_keeps_the_raw_string_bytes() {
        // Absent stays absent (the play routes fail closed per-request).
        assert_eq!(play_grant_secret_from_lookup(|_| None), None);
        // The probe value IS valid base64 of different bytes: if the
        // overlay ever grows a decode (copying the other secrets), the
        // output changes and every grant would fail stream-side
        // verification. Raw bytes must come back byte-identical.
        let probe = crate::b64::encode(b"synthetic-secret-material-012345");
        assert!(
            crate::b64::decode(&probe).is_ok(),
            "probe must be valid base64"
        );
        let got = play_grant_secret_from_lookup(|key| {
            (key == crate::play_grant::PLAY_GRANT_SECRET_VAR).then(|| probe.clone())
        });
        assert_eq!(got.as_deref(), Some(probe.as_bytes()));
    }

    #[test]
    fn meter_sink_secret_overlay_keeps_the_raw_string_bytes() {
        // Absent stays absent (the sink fails closed per-request and
        // the stream DO retries behind its alarm).
        assert_eq!(meter_sink_secret_from_lookup(|_| None), None);
        // Valid-base64 probe, same as the play-grant test: a decode in
        // this overlay would refuse every stream flush. Raw bytes
        // must come back byte-identical.
        let probe = crate::b64::encode(b"synthetic-meter-sink-material-01");
        assert!(
            crate::b64::decode(&probe).is_ok(),
            "probe must be valid base64"
        );
        let got = meter_sink_secret_from_lookup(|key| {
            (key == crate::meter_sink::METER_SINK_SECRET_VAR).then(|| probe.clone())
        });
        assert_eq!(got.as_deref(), Some(probe.as_bytes()));
    }

    #[test]
    fn rate_limit_overlay_maps_each_var_name_to_its_field() {
        // The overlay is the only link between operator [vars] and the
        // live budgets: a renamed or typo'd key must fail here, not
        // silently revert operators to defaults.
        use crate::rate_limit::RateLimitConfig;
        let only = |name: &'static str, value: &'static str| {
            rate_limits_from_lookup(|key| (key == name).then(|| value.to_string()))
        };
        let defaults = RateLimitConfig::default();
        assert_eq!(rate_limits_from_lookup(|_| None), defaults);
        assert_eq!(
            only("AUTH_RATE_LIMIT_MAX", "3"),
            RateLimitConfig {
                auth_max_attempts: 3,
                ..defaults
            }
        );
        assert_eq!(
            only("AUTH_RATE_LIMIT_WINDOW_SECS", "120"),
            RateLimitConfig {
                auth_window_secs: 120,
                ..defaults
            }
        );
        assert_eq!(
            only("VAULT_TEST_RATE_LIMIT_MAX", "4"),
            RateLimitConfig {
                vault_test_max_attempts: 4,
                // The unset IP cap scales at 5x the configured
                // account cap (see `from_vars`), so it moves too.
                vault_test_ip_max_attempts: 20,
                ..defaults
            }
        );
        assert_eq!(
            only("VAULT_TEST_RATE_LIMIT_WINDOW_SECS", "90"),
            RateLimitConfig {
                vault_test_window_secs: 90,
                ..defaults
            }
        );
        assert_eq!(
            only("VAULT_TEST_IP_RATE_LIMIT_MAX", "40"),
            RateLimitConfig {
                vault_test_ip_max_attempts: 40,
                ..defaults
            }
        );
        // Every name in the const list is one of the five pinned above:
        // growing the list without a field pin fails this count.
        assert_eq!(RATE_LIMIT_VAR_NAMES.len(), 5);
    }

    #[test]
    fn bearer_lookup_budgets_pass_the_store_admissibility_gate() {
        // Regression: the bearer gate's hardcoded pools (300/min, 3000/hr)
        // once exceeded MAX_BUDGET_SLOTS (then 100), so the production
        // pair claim denied EVERY bearer before any credential lookup —
        // uniform 404, never the 403 the scope check returns — while the
        // FakeStore-based unit tests (no cap) stayed green and staging
        // showed mint-201 plus all-404 bearers. Pin the real gate against
        // the real consts so the two can never drift apart again.
        let min = RateLimitBudget {
            scope_key: "198.51.100.9",
            action: "native_rest.bearer_lookup_ip_min",
            limit: crate::handlers::BEARER_LOOKUP_ATTEMPTS_PER_IP_PER_MIN,
            window_secs: crate::handlers::BEARER_LOOKUP_WINDOW_SECS,
        };
        let hour = RateLimitBudget {
            scope_key: "198.51.100.9",
            action: "native_rest.bearer_lookup_ip_hour",
            limit: crate::handlers::BEARER_LOOKUP_ATTEMPTS_PER_IP_PER_HOUR,
            window_secs: crate::handlers::BEARER_LOOKUP_HOUR_WINDOW_SECS,
        };
        assert!(rate_limit_budget_admissible(&min));
        assert!(rate_limit_budget_admissible(&hour));
        // And the cap still bounds the slot scan: the largest live budget
        // is the hourly pool above.
        assert_eq!(
            u64::from(crate::rate_limit::MAX_BUDGET_SLOTS),
            crate::handlers::BEARER_LOOKUP_ATTEMPTS_PER_IP_PER_HOUR
        );
    }

    #[test]
    fn config_from_env_arms_qa_seam_only_behind_the_flag() {
        // The staging-only code seam must never arm by default: slice ONLY
        // the `config_from_env` body out of the pre-test source (so this
        // test's own literals cannot satisfy the assertions) and require
        // the explicit-flag gate plus both builder calls. Dropping the
        // flag check — or staging the bearer unconditionally — fails here.
        let source = include_str!("worker_entry.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let body = production
            .split_once("fn config_from_env(")
            .expect("config_from_env must exist")
            .1
            .split_once("\nfn ")
            .expect("a following fn must bound the body")
            .0;
        assert!(
            body.contains("if truthy(\"QA_CODE_SEAM\")"),
            "config_from_env must gate the seam behind the explicit staging flag"
        );
        assert!(
            body.contains("with_qa_code_seam(true)"),
            "config_from_env must arm the seam inside the flag gate"
        );
        assert!(
            body.contains("with_qa_auth_token(") && body.contains("\"QA_AUTH_TOKEN\""),
            "config_from_env must stage the QA bearer from the secret inside the flag gate"
        );
        assert!(
            body.contains("trim().is_empty()"),
            "config_from_env must reject whitespace-only QA bearer values"
        );
    }

    #[test]
    fn worker_checkout_requires_the_opt_in_and_a_valid_portal() {
        for (flag, portal, expected) in [
            (None, Some("bpc_fixture"), false),
            (Some("true"), Some("bpc_fixture"), false),
            (Some("1"), None, false),
            (Some("1"), Some("bpc_"), false),
            (Some("1"), Some("bpc_wrong/host"), false),
            (Some("1"), Some("bpc_fixture"), true),
        ] {
            let config = Config::new(
                "example.com",
                "https://example.com",
                vec![0; 32],
                [0; 32],
                1,
                60,
                true,
                false,
                None,
            )
            .unwrap()
            .with_stripe(Some("sk_test_fixture".into()), Some("whsec_fixture".into()));
            let config = apply_paid_billing_config(config, |name| match name {
                "PAID_INVITE_BILLING" => flag.map(str::to_owned),
                "STRIPE_PORTAL_CONFIGURATION" => portal.map(str::to_owned),
                _ => None,
            });
            assert_eq!(config.paid_billing_enabled(), flag == Some("1"));
            assert_eq!(config.billing_purchase_configured(), expected);
        }
        let config_body = include_str!("worker_entry.rs")
            .split_once("fn config_from_env(")
            .unwrap()
            .1
            .split_once("fn apply_paid_billing_config(")
            .unwrap()
            .0;
        assert!(config_body.contains("apply_paid_billing_config("));
    }

    #[test]
    fn track_requests_flag_is_on_only_for_exactly_one() {
        for (value, expected) in [
            (Some("1"), true),
            (None, false),
            (Some(""), false),
            (Some("0"), false),
            (Some("true"), false),
            (Some(" 1"), false),
            (Some("1 "), false),
        ] {
            let enabled = track_requests_enabled(|name| {
                (name == "TRACK_REQUESTS_ENABLED")
                    .then(|| value.map(str::to_owned))
                    .flatten()
            });
            assert_eq!(enabled, expected, "{value:?}");
            for owner in [None, Some(""), Some(" "), Some("owner")] {
                let configured = track_requests_owner(enabled, owner.map(str::to_owned));
                assert_eq!(configured.is_some(), expected && owner == Some("owner"));
            }
            for switched_on in [true, false] {
                let paid = track_requests_paid(switched_on, |name| {
                    (name == "REQUEST_FULFILMENT_PAID_MEMBERS")
                        .then(|| value.map(str::to_owned))
                        .flatten()
                });
                assert_eq!(paid, switched_on && expected, "paid {value:?}");
            }
        }
        assert!(track_requests_enabled(|name| {
            (name == crate::music_source_runtime::FLAG_VAR).then(|| "1".into())
        }));
    }

    #[test]
    fn worker_paid_config_stays_closed_under_private_listening_or_open_signup() {
        let cohort = crate::private_listening::PrivateListening::parse(
            r#"{"owner_user_id":"owner","invite_ids":[1],"expires_at":1800000000}"#,
        );
        for (invites_required, private_listening) in [(false, None), (true, cohort)] {
            let mut config = Config::new(
                "example.com",
                "https://example.com",
                vec![0; 32],
                [0; 32],
                1,
                60,
                invites_required,
                false,
                None,
            )
            .unwrap()
            .with_stripe(Some("sk_test_fixture".into()), Some("whsec_fixture".into()));
            config.private_listening = private_listening;
            let config = apply_paid_billing_config(config, |name| match name {
                "PAID_INVITE_BILLING" => Some("1".into()),
                "STRIPE_PORTAL_CONFIGURATION" => Some("bpc_fixture".into()),
                _ => None,
            });
            assert!(!config.paid_billing_enabled());
            assert!(config.stripe_portal_configuration.is_none());
            assert!(!config.billing_purchase_configured());
        }
    }

    #[test]
    fn config_from_env_refuses_non_test_stripe_keys_at_load() {
        // The bearer gate (`valid_secret_key`) is unit-tested pure, but the
        // load path that enforces it needs a wasm Env — so pin the call
        // site the same way the KEK/overlay tests pin theirs: slice ONLY
        // the `config_from_env` body out of the pre-test source, so this
        // test's own literals cannot satisfy the assertions. Dropping the
        // gate (or reading the key without validating) fails here, and a
        // staged `sk_live_` key would then reach traffic.
        let source = include_str!("worker_entry.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        let body = production
            .split_once("fn config_from_env(")
            .expect("config_from_env must exist")
            .1
            .split_once("\nfn ")
            .expect("a following fn must bound the body")
            .0;
        assert!(
            body.contains("STRIPE_SECRET_KEY"),
            "config_from_env must read the Stripe bearer secret"
        );
        assert!(
            body.contains("valid_secret_key_for(key, livemode)")
                && body.contains("stripe_livemode(|name| env_string(env, name))"),
            "config_from_env must validate the staged bearer against the expected Stripe mode"
        );
        assert!(
            body.contains("return None"),
            "config_from_env must refuse startup when the staged key fails validation"
        );
    }

    #[test]
    fn native_credential_writes_use_the_postgres_tested_transactions() {
        let source = include_str!("worker_entry.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        for name in [
            "insert_native_credential",
            "revoke_sessions_and_native_credentials",
        ] {
            let body = production
                .split_once(&format!("async fn {name}("))
                .unwrap_or_else(|| panic!("{name} must exist"))
                .1
                .split_once("\n    async fn ")
                .expect("a following fn must bound the body")
                .0;
            assert!(
                body.contains(&format!("crate::credential_session_store::{name}(")),
                "the runtime must use the same transaction exercised by PostgreSQL tests"
            );
            assert!(body.contains("TOTAL_TIMEOUT_MS"));
        }
    }

    #[test]
    fn magic_link_payload_links_the_web_route_and_carries_the_code() {
        let payload = magic_link_payload(
            "https://app.example.com",
            "ada@example.com",
            "fixture-token",
        );
        assert_eq!(payload["to"], "ada@example.com");
        // The link must land on the page that redeems it
        // (apps/web/src/routes/auth/magic) and the template must be able
        // to print the raw token as the signup inbox-proof code.
        assert_eq!(
            payload["magic_link"],
            "https://app.example.com/auth/magic?token=fixture-token"
        );
        assert_eq!(payload["token"], "fixture-token");
    }

    // Native contract for the per-statement bound: PgStore::bounded races
    // a store operation against the supplied budget and expires to the
    // opaque StoreError. No Worker sockets or database; the watchdog only
    // fails a stuck test. Mirrors hyperdrive_deadline.rs, which contracts
    // the shared with_deadline helper this seam delegates to.
    fn poll_bounded_to_ready<F: Future>(mut future: std::pin::Pin<&mut F>) -> F::Output {
        use std::task::{Context, Poll};
        use std::time::{Duration, Instant};
        let end = Instant::now() + Duration::from_secs(2);
        let mut cx = Context::from_waker(std::task::Waker::noop());
        loop {
            if let Poll::Ready(value) = future.as_mut().poll(&mut cx) {
                return value;
            }
            assert!(
                Instant::now() < end,
                "bounded seam still pending at the independent 2s watchdog"
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    struct ExpiryProbe(std::rc::Rc<std::cell::Cell<Option<bool>>>, u64);

    impl Drop for ExpiryProbe {
        fn drop(&mut self) {
            self.0.set(Some(crate::postgres::expiries() != self.1));
        }
    }

    fn probe() -> (ExpiryProbe, std::rc::Rc<std::cell::Cell<Option<bool>>>) {
        let seen = std::rc::Rc::new(std::cell::Cell::new(None));
        let probe = ExpiryProbe(std::rc::Rc::clone(&seen), crate::postgres::expiries());
        (probe, seen)
    }

    #[test]
    fn an_inner_expiry_discards_a_loan_the_outer_call_holds() {
        let (probe, seen) = probe();
        let mut outer = Box::pin(PgStore::bounded(
            async move {
                let _held = probe;
                let inner = PgStore::bounded(std::future::pending::<Result<u8, StoreError>>(), 25);
                assert!(inner.await.is_err());
                Ok::<_, StoreError>(1u8)
            },
            5_000,
        ));
        assert_eq!(poll_bounded_to_ready(outer.as_mut()).unwrap(), 1);
        assert_eq!(seen.get(), Some(true), "the held loan saw an expiry");
    }

    #[test]
    fn trial_and_smoke_connections_redial_every_store_call() {
        let gates = [None, Some(Some(false)), Some(Some(true)), Some(None)];
        assert_eq!(gates.map(reuses_app_connection), [true, true, false, false]);
        // Production reads the gate from Env before it may take the idle client.
        let connect = include_str!("worker_entry.rs")
            .split_once("fn connect(&self) -> Result<crate::postgres::PooledClient")
            .unwrap()
            .1;
        let gate = connect
            .find("self.env.as_ref().map(trial_database_armed)")
            .unwrap();
        assert!(gate < connect.find("take_open").unwrap());
    }

    #[test]
    fn bounded_statement_passes_a_ready_operation_through() {
        let mut bounded = Box::pin(PgStore::bounded(async { Ok::<_, StoreError>(7u8) }, 5_000));
        assert_eq!(poll_bounded_to_ready(bounded.as_mut()).unwrap(), 7);
    }

    #[test]
    fn probe_dials_the_validated_hostname_not_an_ip_literal() {
        // Root-cause pin: the `connect` target must be the validated
        // hostname (runtime SNI/verify), never a vetted IP literal (TLS
        // would verify the certificate against the address and fail every
        // hostname-only certificate). A peer-IP check is impossible here:
        // workerd reports the dial string itself as
        // `SocketInfo.remote_address`, so it can never vet the peer.
        struct ListDns(Vec<IpAddr>);
        impl crate::vault::DnsResolver for ListDns {
            fn resolve(&self, _host: &str) -> Vec<IpAddr> {
                self.0.clone()
            }
        }
        let target = crate::vault::ProviderConfig {
            host: "news.example.com".into(),
            port: 563,
            tls: true,
            username: "u".into(),
            password: "p".into(),
            max_connections: 2,
            allow_insecure_plaintext: false,
        }
        .validate(&ListDns(vec!["93.184.216.34".parse().unwrap()]))
        .expect("public fixture address validates");
        let host = probe_dial_host(&target);
        assert_eq!(host, "news.example.com");
        assert!(
            host.parse::<IpAddr>().is_err(),
            "dial target must stay a hostname, never an IP literal"
        );
    }
}

// Native acceptance can pause the real reaper between selection and deletion.
// Each single-threaded test runtime owns its hook; production has no hook.
#[cfg(all(test, not(target_arch = "wasm32")))]
type ReaperSelectionPause = std::pin::Pin<Box<dyn Future<Output = ()>>>;

#[cfg(all(test, not(target_arch = "wasm32")))]
std::thread_local! {
    static REAPER_SELECTION_PAUSE: std::cell::RefCell<Option<ReaperSelectionPause>> =
        const { std::cell::RefCell::new(None) };
}

#[cfg(all(test, not(target_arch = "wasm32")))]
async fn reaper_selection_pause() {
    let pause = REAPER_SELECTION_PAUSE.with(|slot| slot.borrow_mut().take());
    if let Some(pause) = pause {
        pause.await;
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/support/atomic_registration_store_acceptance.rs"]
mod atomic_registration_store_acceptance;

#[cfg(test)]
#[path = "../tests/fixtures/subsonic_private_stream.rs"]
mod subsonic_private_stream_tests;
