//! NNTune v2 accounts/auth/session/vault/library: security-critical core
//! (`auth`, `session`, `vault`, `webauthn`, `library`), the
//! framework-agnostic HTTP handlers (`handlers`, native-tested against
//! fake stores), the Worker + Hyperdrive entry (`worker_entry`), and the
//! Subsonic-compatible `/rest/*` surface (wasm32 only), which adapts to
//! the transport-free `nntune-subsonic` dispatcher.
//!
//! The disabled Subsonic mount serves the public capability document and
//! refuses credentials without loading the catalogue dispatcher. The armed
//! async mount resolves per-client `apiKey` credentials in Hyperdrive.

// The synthetic ledger artifact selects the pinned wasm System allocator. A
// second active Rust global allocator in its linked graph is a compiler error.
// This feature is not the ordinary Worker build or an admission certificate.
#[cfg(all(
    feature = "ledger-wasm-test",
    target_arch = "wasm32",
    target_os = "unknown"
))]
#[global_allocator]
static LEDGER_ALLOCATOR: std::alloc::System = std::alloc::System;

pub mod account_deletion;
pub mod admin;
pub mod admin_ingest;
pub mod admin_invite_tree;
pub mod api_error;
pub mod auth;
pub mod b64;
pub mod billing;
#[cfg(target_arch = "wasm32")]
#[allow(dead_code)]
mod billing_owned_socket;
pub mod billing_reconcile;
pub mod billing_store_classification;
pub mod billing_sweep;
pub mod billing_transaction_sql;
pub mod catalogue;
mod catalogue_compact;
#[cfg(all(target_arch = "wasm32", feature = "catalogue-playback-wasm-test"))]
#[path = "../tests/fixtures/catalogue_playback_wasm.rs"]
mod catalogue_playback_wasm;
pub mod credential_session_store;
mod field_envelope;
pub mod handlers;
pub mod history_key;
pub mod ingest_grant;
pub mod ingest_session_auth;
#[cfg(feature = "encrypted-upload-caller")]
pub mod ingest_session_caller;
#[cfg(feature = "encrypted-upload-caller")]
pub mod ingest_session_complete;
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub mod ingest_session_complete_worker;
pub mod ingest_session_http;
#[cfg(feature = "encrypted-upload-caller")]
pub mod ingest_session_key;
#[cfg(feature = "encrypted-upload-caller")]
pub mod ingest_session_lifecycle;
#[cfg(feature = "encrypted-upload-caller")]
pub mod ingest_session_part;
pub mod ingest_session_request;
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
pub mod ingest_session_stage_policy;
#[cfg(feature = "encrypted-upload-caller")]
pub mod ingest_session_upload;
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
mod ingest_session_worker;
pub mod ledger;
pub mod legacy_playlist_fixtures;
pub mod library;
pub mod listen_history;
#[doc(hidden)]
pub mod lyrics;
#[cfg(any(target_arch = "wasm32", all(test, feature = "postgres-tests")))]
mod lyrics_store;
mod magic_redemption;
pub mod meter_sink;
pub mod music_source_runtime;
pub mod native_rest;
pub mod original_source;
pub mod plan_limits;
pub mod play_grant;
pub mod playback;
pub mod playlist_import_preview;
pub mod popular_feed_history;
pub mod popular_feed_queue;
pub mod popular_feed_run;
pub mod postgres;
pub mod preference_rows;
pub mod private_catalogue_read;
pub mod private_library;
pub mod private_listening;
pub mod private_playback;
#[cfg(all(
    target_arch = "wasm32",
    feature = "staging-body-wasm-test",
    feature = "encrypted-upload-caller"
))]
#[path = "../tests/fixtures/private_trial_dispatch_wasm.rs"]
mod private_trial_dispatch_wasm;
#[cfg(any(
    test,
    all(
        target_arch = "wasm32",
        any(
            feature = "browser-playback-worker",
            feature = "encrypted-upload-caller"
        )
    )
))]
mod production_smoke;
pub mod random;
pub mod rate_limit;
pub mod realtime_presence;
pub mod request_fulfilment;
pub mod rotation;
pub mod session;
pub mod session_retry_store;
pub mod storage_digest_read;
pub mod stripe;
pub mod subsonic_auth;
pub mod subsonic_config;
pub mod subsonic_dispatch;
pub mod subsonic_experiment_gate;
pub mod subsonic_http;
pub mod subsonic_lifecycle;
#[cfg(target_arch = "wasm32")]
pub mod subsonic_request_metadata;
pub mod subsonic_snapshot_plan;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod subsonic_staging;
#[cfg(any(test, target_arch = "wasm32"))]
pub mod subsonic_staging_response;
pub mod target_identity;
pub mod taste_signal;
pub mod track_requests;
pub mod vault;
pub mod webauthn;
pub mod worker_entry;

/// Structured log emitter and trace-ID propagation shared with the other
/// workers (`docs/logging-standard.md`). The api Worker's HTTP entry
/// (`worker_entry::dispatch`) resolves inbound `x-trace-id`s through this
/// emitter and records every served request plus startup/database failures;
/// the contract tests below pin the envelope this entry programs against.
pub use nntune_logging as logging;

#[cfg(test)]
mod logging_tests {
    use super::logging::{fields_from_json, Level, LogRecord, Worker};

    const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";

    /// The api emitter renders the standard six-key envelope through the
    /// REAL constructor, not a hand-written fixture.
    #[test]
    fn api_emitter_renders_standard_record() {
        let record = LogRecord::new(
            Worker::Api,
            Level::Info,
            TRACE,
            "api.auth.login",
            fields_from_json(serde_json::json!({"status_code": 200, "duration_ms": 12})).unwrap(),
            1_792_094_400_123,
        )
        .unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&record.to_json_line()).unwrap();
        let object = parsed.as_object().unwrap();
        assert_eq!(object.len(), 6);
        assert_eq!(object["worker"], "api");
        assert_eq!(object["trace_id"], TRACE);
        assert_eq!(object["event"], "api.auth.login");
        assert_eq!(object["ts"], "2026-10-15T20:00:00.123Z");
        assert_eq!(record.trace_id(), TRACE);
        assert_eq!(record.event(), "api.auth.login");
    }

    /// Negative coverage: unscoped events, invalid traces, and credential
    /// shapes never become api log lines.
    #[test]
    fn api_emitter_rejects_unscoped_events_and_secrets() {
        let ok_fields = || fields_from_json(serde_json::json!({"status_code": 200})).unwrap();
        assert!(LogRecord::new(
            Worker::Api,
            Level::Info,
            TRACE,
            "ingest.job.queued",
            ok_fields(),
            0,
        )
        .is_err());
        assert!(LogRecord::new(
            Worker::Api,
            Level::Info,
            "short",
            "api.auth.login",
            ok_fields(),
            0
        )
        .is_err());
        for value in [
            serde_json::json!({"session_id": "s"}),
            serde_json::json!({"password": "hunter2"}),
            serde_json::json!({"email": "a@example.com"}),
        ] {
            assert!(
                fields_from_json(value).is_err(),
                "emitter accepted a credential shape"
            );
        }
    }
}

// Test-only real-workerd span probe; absent unless `span-runtime-test` is on.
#[cfg(all(target_arch = "wasm32", feature = "span-runtime-test"))]
mod span_runtime_probe;

#[cfg(target_arch = "wasm32")]
use futures_util::StreamExt;
#[cfg(target_arch = "wasm32")]
use nntune_subsonic::{
    app::disabled_mount_response, oversized_body_response, unreadable_body_response, BodyFault,
    FormBody,
};
#[cfg(target_arch = "wasm32")]
use worker::*;

#[cfg(all(target_arch = "wasm32", feature = "ledger-wasm-test"))]
mod ledger_wasm_test {
    use worker::wasm_bindgen::{self, prelude::*};

    #[wasm_bindgen]
    pub fn run_ledger_tests() {
        assert_eq!(std::mem::size_of::<String>(), 12);
        crate::subsonic_auth::verification_uses_the_carried_charge();
        nntune_subsonic::construction_budget::tests::rounds_each_allocation_and_fails_closed_at_limit();
        nntune_subsonic::construction_budget::tests::rejects_alignment_and_arithmetic_overflow_without_changing_charge();
        nntune_subsonic::construction_budget::tests::exact_vector_reservation_checks_limit_and_overflow();
        crate::worker_entry::subsonic_pg_page::streamed_projection_enforces_admission();
        nntune_subsonic::value::charged_values_check_owned_storage_limits();
        nntune_subsonic::staging_endpoints::basic_documents_match_dispatch_and_charge_exact_capacity();
        nntune_subsonic::endpoints::charged_params_preserve_order_and_lossy_decoding();
        nntune_subsonic::staging_browse::member_browse_boundaries();
        nntune_subsonic::staging_browse::album_list_boundaries();
        nntune_subsonic::staging_browse::search_boundaries();
        nntune_subsonic::staging_browse::search_matches_dispatch();
        crate::subsonic_http::staging_decode_charges_encoded_capacity_and_keeps_errors();
        crate::worker_entry::account_fields_use_the_carried_charge();
        crate::worker_entry::subsonic_membership::membership_projection_charges_capacity_before_copying();
    }
}

#[cfg(all(
    target_arch = "wasm32",
    any(
        feature = "encrypted-upload-caller",
        feature = "staging-body-wasm-test",
        feature = "billing-owned-wasm-test",
        feature = "subsonic-staging-measurement"
    )
))]
mod staging_runner_auth;

#[cfg(all(
    target_arch = "wasm32",
    any(
        feature = "staging-body-wasm-test",
        feature = "billing-owned-wasm-test",
        feature = "subsonic-staging-measurement"
    )
))]
mod subsonic_measurement;

mod request_reference;

#[cfg(all(
    feature = "browser-playback-worker",
    feature = "encrypted-upload-caller"
))]
compile_error!("the playback Worker forwards encrypted uploads to the general API Worker");

// The synthetic Node build exports only the adapter, not the Worker entry
// whose database transport imports the Cloudflare-only sockets module.
#[cfg(not(any(
    feature = "staging-fixture-cleanup",
    all(
        target_arch = "wasm32",
        any(
            feature = "staging-body-wasm-test",
            feature = "billing-owned-wasm-test",
            feature = "span-runtime-test"
        )
    )
)))]
#[worker::event(fetch)]
pub async fn main(
    req: worker::web_sys::Request,
    env: worker::Env,
    _ctx: worker::Context,
) -> worker::Result<worker::web_sys::Response> {
    #[cfg(target_arch = "wasm32")]
    {
        // Box each branch behind `dyn Future` so its state machine compiles
        // as a separate Wasm function. V8 compiles Wasm lazily per function,
        // so a cold isolate compiles only the branch a request takes.
        fn boxed<'a, T>(
            future: impl std::future::Future<Output = T> + 'a,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = T> + 'a>> {
            Box::pin(future)
        }
        let start_ms = worker_entry::now_millis();
        // Experiment builds admit measurement before the SDK copies the URL.
        #[cfg(feature = "subsonic-staging-measurement")]
        if subsonic_measurement::leased(&env) {
            if let Some(response) = boxed(subsonic_measurement::mount(&req, &env)).await {
                let ray = req.headers().get("cf-ray").ok().flatten();
                let trace_id = logging::resolve_request_trace(ray.as_deref(), None);
                return finish_subsonic(response, &trace_id, "/rest/{measurement}", &env, start_ms)
                    .map(Into::into);
            }
        }
        let mut req = worker::Request::from(req);
        #[cfg(feature = "browser-playback-worker")]
        if worker_entry::use_general_api(&req, &env) {
            return worker_entry::forward_general_api(&req, &env).await;
        }
        if !cfg!(feature = "browser-playback-worker") && is_subsonic_request(&req) {
            use nntune_subsonic::routes::{route, Route};
            let trace_id = worker_entry::request_trace(&req);
            let operation = match route(&req.path()) {
                Route::Endpoint(name) | Route::PublicEndpoint(name) | Route::Unsupported(name) => {
                    name
                }
                Route::Hls => "hls.m3u8",
                Route::Unknown => "{unknown}",
            };
            let route = format!("{} /rest/{operation}", req.method());
            let response = boxed(subsonic_response(&mut req, &env, &trace_id)).await;
            return finish_subsonic(response, &trace_id, &route, &env, start_ms).map(Into::into);
        }
        boxed(worker_entry::dispatch(req, env))
            .await
            .map(Into::into)
    }
    #[cfg(not(target_arch = "wasm32"))]
    worker_entry::dispatch(worker::Request::from(req), env)
        .await
        .map(Into::into)
}

#[cfg(all(
    target_arch = "wasm32",
    not(any(
        feature = "browser-playback-worker",
        feature = "staging-body-wasm-test",
        feature = "staging-fixture-cleanup",
        feature = "billing-owned-wasm-test",
        feature = "span-runtime-test"
    ))
))]
#[worker::event(scheduled)]
pub async fn billing_schedule(
    event: worker::ScheduledEvent,
    env: worker::Env,
    _ctx: worker::ScheduleContext,
) {
    #[cfg(feature = "encrypted-upload-caller")]
    if event.cron() == request_fulfilment::runtime::CRON {
        if let Err(code) = request_fulfilment::runtime::run(&env).await {
            worker::console_error!("request fulfilment cron: {}", code);
        }
        return;
    }

    // Popular feed (161p): until its seams (c-f) are wired to call
    // `popular_feed_run::run_scheduled` here, an armed cron only logs.
    let feed_flag = env.var("POPULAR_FEED_CRON").ok().map(|v| v.to_string());
    if popular_feed_run::cron_armed(feed_flag.as_deref()) {
        worker::console_log!("popular feed cron armed; feed seams not wired yet");
    }
    if let Some(hour) = billing_sweep::scheduled_hour(&event.cron(), event.schedule()) {
        if worker_entry::reconcile_paid_invites(env, hour)
            .await
            .is_err()
        {
            worker::console_error!("paid invite reconcile did not complete");
        }
    }
}

// This entry exists only in the separately bundled runtime-test Worker.
#[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
#[worker::event(fetch)]
pub async fn billing_owned_test_entry(
    req: worker::Request,
    env: worker::Env,
    _ctx: worker::Context,
) -> worker::Result<worker::Response> {
    if req.method() == worker::Method::Post {
        match req.path().as_str() {
            #[cfg(not(feature = "staging-body-wasm-test"))]
            "/subsonic-connect-deadline-proof" => {
                return match subsonic_measurement::test_connect_deadline().await {
                    Ok(()) => worker::Response::ok("subsonic-connect-deadline-ok"),
                    Err(message) => worker::Response::error(message, 500),
                };
            }
            path @ ("/billing-webhook-ack-proof"
            | "/billing-webhook-retry-proof"
            | "/billing-checkout-hourly-overlap-proof") => {
                use worker_entry::billing_webhook_ack_test::{deliver, Delivery};
                let delivery = match path {
                    "/billing-webhook-ack-proof" => Delivery::LoseCommitAck,
                    "/billing-webhook-retry-proof" => Delivery::Retry,
                    _ if req.url()?.query() == Some("conflict=refold") => Delivery::HistoryConflict,
                    _ => Delivery::HourlyOverlap,
                };
                return deliver(req, env, delivery).await;
            }
            path @ ("/billing-restricted-history-proof" | "/billing-restricted-history-replay") => {
                let replay = path == "/billing-restricted-history-replay";
                return match worker_entry::billing_deadline_test::test_restricted_history(replay)
                    .await
                {
                    Ok(()) => worker::Response::ok("billing-restricted-history-ok"),
                    Err(_) => worker::Response::error("billing-restricted-history-failed", 500),
                };
            }
            "/billing-raw-update-proof" => {
                return match worker_entry::billing_deadline_test::test_reconcile_raw_update().await
                {
                    Ok(()) => worker::Response::ok("billing-raw-update-ok"),
                    Err(message) => worker::Response::error(message, 500),
                };
            }
            path @ ("/billing-raw-insert-commit-proof" | "/billing-raw-insert-rollback-proof") => {
                let commit = path == "/billing-raw-insert-commit-proof";
                return match worker_entry::billing_deadline_test::test_reconcile_after_raw_insert(
                    commit,
                )
                .await
                {
                    Ok(()) => worker::Response::ok("billing-raw-insert-ok"),
                    Err(message) => worker::Response::error(message, 500),
                };
            }
            path @ ("/billing-worker-first-insert-commit-proof"
            | "/billing-worker-first-insert-rollback-proof") => {
                let commit = path == "/billing-worker-first-insert-commit-proof";
                return match worker_entry::billing_deadline_test::test_reconcile_before_raw_insert(
                    commit,
                )
                .await
                {
                    Ok(()) => worker::Response::ok("billing-worker-first-insert-ok"),
                    Err(message) => worker::Response::error(message, 500),
                };
            }
            path
            @ ("/billing-raw-replace-commit-proof" | "/billing-raw-replace-rollback-proof") => {
                let commit = path == "/billing-raw-replace-commit-proof";
                return match worker_entry::billing_deadline_test::test_reconcile_raw_replace(commit)
                    .await
                {
                    Ok(()) => worker::Response::ok("billing-raw-replace-ok"),
                    Err(message) => worker::Response::error(message, 500),
                };
            }
            path @ ("/billing-parent-delete-commit-proof"
            | "/billing-parent-delete-rollback-proof") => {
                let commit = path == "/billing-parent-delete-commit-proof";
                return match worker_entry::billing_deadline_test::test_reconcile_before_parent_delete(
                    commit,
                ).await {
                    Ok(()) => worker::Response::ok("billing-parent-delete-ok"),
                    Err(message) => worker::Response::error(message, 500),
                };
            }
            path @ ("/billing-parent-first-delete-commit-proof"
            | "/billing-parent-first-delete-rollback-proof") => {
                let commit = path == "/billing-parent-first-delete-commit-proof";
                return match worker_entry::billing_deadline_test::test_reconcile_after_parent_delete(
                    commit,
                ).await {
                    Ok(()) => worker::Response::ok("billing-parent-first-delete-ok"),
                    Err(message) => worker::Response::error(message, 500),
                };
            }
            "/billing-parent-cycle-proof" | "/billing-row-update-cycle-proof" => {
                let row_update = req.path() == "/billing-row-update-cycle-proof";
                return match worker_entry::billing_deadline_test::test_reconcile_lock_cycle(
                    row_update,
                )
                .await
                {
                    Ok(()) => worker::Response::ok("billing-lock-cycle-ok"),
                    Err(message) => worker::Response::error(message, 500),
                };
            }
            _ => {}
        }
    }
    if req.method() == worker::Method::Post && req.path() == "/billing-ack-proof" {
        return match worker_entry::billing_budget::test_commit_ack().await {
            Ok(pid) => worker::Response::ok(format!("billing-ack-ok:{pid}")),
            Err(message) => worker::Response::error(message, 500),
        };
    }
    if req.method() == worker::Method::Post && req.path() == "/owned-write-deadline-proof" {
        return match worker_entry::billing_budget::test_deadline_after_write().await {
            Ok(pid) => worker::Response::ok(format!("owned-write-deadline-ok:{pid}")),
            Err(message) => worker::Response::error(message, 500),
        };
    }
    if req.method() == worker::Method::Post && req.path() == "/billing-deadline-proof" {
        return match worker_entry::billing_deadline_test::test_reconcile_deadline().await {
            Ok(()) => worker::Response::ok("billing-deadline-ok"),
            Err(message) => worker::Response::error(message, 500),
        };
    }
    if req.method() == worker::Method::Post && req.path() == "/billing-ack-fixture" {
        return match worker_entry::billing_deadline_test::setup_ack_fixture().await {
            Ok(()) => worker::Response::ok("billing-ack-fixture-ok"),
            Err(message) => worker::Response::error(message, 500),
        };
    }
    if req.method() == worker::Method::Post && req.path() == "/billing-reconcile-ack-proof" {
        return match worker_entry::billing_deadline_test::test_reconcile_ack_retry().await {
            Ok(()) => worker::Response::ok("billing-reconcile-ack-ok"),
            Err(message) => worker::Response::error(message, 500),
        };
    }
    if req.method() == worker::Method::Post && req.path() == "/billing-cancel-proof" {
        return match worker_entry::billing_deadline_test::test_reconcile_cancel().await {
            Ok(()) => worker::Response::ok("billing-cancel-ok"),
            Err(message) => worker::Response::error(message, 500),
        };
    }
    if !billing_owned_socket::test_empty_guard_drop() {
        return worker::Response::error("empty guard drop failed", 500);
    }
    if let Err(message) = billing_owned_socket::test_drive_owned() {
        return worker::Response::error(message, 500);
    }
    if let Err(message) = billing_owned_socket::test_tracked_socket().await {
        return worker::Response::error(message, 500);
    }
    if let Err(message) = worker_entry::billing_budget::test_budget().await {
        return worker::Response::error(message, 500);
    }
    if let Err(message) = worker_entry::billing_budget::test_transaction_bootstrap().await {
        return worker::Response::error(message, 500);
    }
    if let Err(message) = billing_owned_socket::test_worker_timer().await {
        return worker::Response::error(message, 500);
    }
    match worker_entry::billing_budget::test_real_connection().await {
        Ok((success, timeout)) => {
            worker::Response::ok(format!("owned-drive-ok:5:{success}:{timeout}"))
        }
        Err(message) => worker::Response::error(message, 500),
    }
}

/// True when this request targets the Subsonic `/rest/*` surface.
#[cfg(target_arch = "wasm32")]
fn is_subsonic_request(req: &Request) -> bool {
    req.url().is_ok_and(|url| is_subsonic_path(url.path()))
}

/// Pure path predicate behind [`is_subsonic_request`]. Compiled natively
/// for tests so the routing boundary the wasm32 entry depends on is
/// pinned without a Worker runtime.
#[cfg(any(test, target_arch = "wasm32"))]
fn is_subsonic_path(path: &str) -> bool {
    path == "/rest" || path.starts_with("/rest/")
}

#[cfg(any(test, target_arch = "wasm32"))]
fn subsonic_rest_enabled(value: Option<&str>) -> bool {
    value == Some("1")
}

// The fetch macro logs returned errors. A runtime error may carry request
// input, so expose only a fixed diagnostic for either Subsonic branch.
#[cfg(any(test, target_arch = "wasm32"))]
fn opaque_subsonic_result<T>(result: worker::Result<T>) -> worker::Result<T> {
    result.map_err(|_| worker::Error::RustError("Subsonic request failed".into()))
}

#[cfg(target_arch = "wasm32")]
fn finish_subsonic(
    result: Result<Response>,
    trace_id: &str,
    route: &str,
    env: &Env,
    start_ms: u64,
) -> Result<Response> {
    let response = opaque_subsonic_result(result).or_else(|_| {
        use nntune_subsonic::staging_rejection::{
            RejectionFormat::Xml, StagingRejection::Unavailable,
        };
        subsonic_staging_response::respond_fixed_rejection(Unavailable, Xml)
            .map(|response| response.with_status(500))
    });
    request_reference::finish(
        response,
        logging::RequestLog {
            trace_id,
            route,
            build_sha: &worker_entry::build_sha_from_env(env),
            start_ms,
        },
        true,
    )
}

#[cfg(test)]
mod subsonic_routing_tests {
    use super::{is_subsonic_path, opaque_subsonic_result, subsonic_rest_enabled};

    #[test]
    fn subsonic_fetch_errors_are_opaque() {
        let raw_error = worker::Error::RustError(
            "/rest/ping?p=canary1&t=canary2&s=canary3&u=canary4&apiKey=canary5&password=canary6&token=canary7"
                .into(),
        );
        let safe = opaque_subsonic_result::<()>(Err(raw_error)).unwrap_err();
        assert_eq!(safe.to_string(), "Subsonic request failed");
        assert_eq!(opaque_subsonic_result(Ok(42)).unwrap(), 42);

        // The native test can't run the wasm-only fetch branches. Pin each
        // return so bypassing the error mapping fails here too.
        let fetch = include_str!("lib.rs")
            .split_once("pub async fn main(")
            .unwrap()
            .1
            .split_once("\n}\n")
            .unwrap()
            .0;
        assert_eq!(fetch.matches("return finish_subsonic(response,").count(), 2);
        assert!(include_str!("lib.rs").contains("let response = opaque_subsonic_result(result)"));
    }

    #[test]
    fn authenticated_mount_requires_explicit_arming() {
        for value in [None, Some(""), Some("true"), Some("0"), Some(" 1")] {
            assert!(!subsonic_rest_enabled(value));
        }
        assert!(subsonic_rest_enabled(Some("1")));
    }

    #[test]
    fn rest_prefix_claims_subsonic_paths_only() {
        for claimed in ["/rest", "/rest/", "/rest/ping", "/rest/getArtists.view"] {
            assert!(is_subsonic_path(claimed), "{claimed} routes to Subsonic");
        }
        for unclaimed in [
            "/",
            "/healthz",
            "/v1/auth/magic/start",
            "/restless",
            "/api/rest/ping",
            "/REST/ping",
        ] {
            assert!(!is_subsonic_path(unclaimed), "{unclaimed} keeps dispatch");
        }
    }
}

/// Serve one Subsonic request with bounded query and POST form input.
#[cfg(target_arch = "wasm32")]
async fn subsonic_response(req: &mut Request, env: &Env, trace_id: &str) -> Result<Response> {
    let value = env
        .var("SUBSONIC_REST_ENABLED")
        .ok()
        .map(|var| var.to_string());
    let enabled = subsonic_rest_enabled(value.as_deref());
    let url = req.url()?;
    let path = url.path().to_string();
    let query = url.query().unwrap_or("");
    if enabled && query.len() > crate::subsonic_http::STAGING_SOURCE_BYTES {
        return respond(&oversized_body_response(query));
    }
    let method = if enabled {
        req.inner().method()
    } else {
        req.method().to_string()
    };

    // v1 reads params from query plus POST form body (`$request->input()`).
    let content_type = req
        .headers()
        .get("content-type")
        .unwrap_or_default()
        .unwrap_or_default();
    let form_type = "application/x-www-form-urlencoded";
    let is_form_post = method.eq_ignore_ascii_case("POST")
        && if enabled {
            content_type
                .split(';')
                .next()
                .is_some_and(|value| value.trim().eq_ignore_ascii_case(form_type))
        } else {
            content_type.contains(form_type)
        };
    let declared = req
        .headers()
        .get("content-length")
        .unwrap_or_default()
        .and_then(|value| value.trim().parse::<usize>().ok());
    let fault_response = |fault: BodyFault| match fault {
        BodyFault::Oversized => oversized_body_response(query),
        BodyFault::Unreadable => unreadable_body_response(query),
    };
    let mut form = if enabled {
        FormBody::with_cap(declared, crate::subsonic_http::STAGING_SOURCE_BYTES)
    } else {
        FormBody::new(declared)
    };
    // Refuse a declared oversize body before buffering.
    if is_form_post {
        if let Err(fault) = form.check_declared() {
            return respond(&fault_response(fault));
        }
    }
    let body = if is_form_post
        // Request::stream() errors on a null JS body. That is a valid empty
        // form POST, distinct from a stream that exists but cannot be read.
        && req.inner().body().is_some()
    {
        let mut stream = match req.stream() {
            Ok(stream) => stream,
            Err(_) => return respond(&unreadable_body_response(query)),
        };
        while let Some(chunk) = stream.next().await {
            let pushed = match chunk {
                Ok(chunk) => form.push(&chunk),
                Err(_) => Err(BodyFault::Unreadable),
            };
            if let Err(fault) = pushed {
                return respond(&fault_response(fault));
            }
        }
        match form.finish() {
            Ok(body) => body,
            Err(fault) => return respond(&fault_response(fault)),
        }
    } else {
        String::new()
    };

    if enabled {
        return worker_entry::subsonic_mount(
            &method,
            &path,
            query,
            &body,
            env.clone(),
            Some(trace_id.to_owned()),
            req,
        )
        .await;
    }
    let res = disabled_mount_response(&method, &path, query, &body);
    respond(&res)
}

#[cfg(target_arch = "wasm32")]
fn respond(res: &nntune_subsonic::HttpResponse) -> Result<Response> {
    let headers = Headers::new();
    headers.set("Content-Type", &res.content_type)?;
    headers.set("Cache-Control", "private, no-store")?;
    let mut response = Response::from_bytes(res.body.clone())?;
    response = response.with_status(res.status);
    *response.headers_mut() = headers;
    Ok(response)
}
