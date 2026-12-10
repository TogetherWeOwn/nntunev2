//! NNTune v2 accounts/auth/session/vault/library: security-critical core
//! (`auth`, `session`, `vault`, `webauthn`, `library`), the
//! framework-agnostic HTTP handlers (`handlers`, native-tested against
//! fake stores) and the Worker + Hyperdrive entry (`worker_entry`).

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
pub mod api_playback;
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
pub mod catalogue_artist_extras;
#[cfg(not(feature = "browser-playback-worker"))]
pub mod catalogue_charts;
pub mod catalogue_credit;
pub mod catalogue_detail;
pub mod catalogue_extras;
pub mod catalogue_new_releases;
#[cfg(all(target_arch = "wasm32", feature = "catalogue-playback-wasm-test"))]
#[path = "../tests/fixtures/catalogue_playback_wasm.rs"]
mod catalogue_playback_wasm;
pub mod catalogue_search;
#[cfg(not(feature = "browser-playback-worker"))]
pub mod catalogue_share;
pub mod catalogue_suggest;
pub mod credential_session_store;
pub mod daylist_plan;
pub mod explicit_flag;
pub mod export_archive;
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
pub mod live_play_relay;
#[doc(hidden)]
pub mod lyrics;
pub mod lyrics_search;
#[cfg(any(target_arch = "wasm32", all(test, feature = "postgres-tests")))]
mod lyrics_store;
mod magic_redemption;
#[cfg(not(feature = "browser-playback-worker"))]
pub mod member_devices;
pub mod member_playlists;
pub mod meter_sink;
pub mod mixes;
pub mod mixes_store;
pub mod music_source_runtime;
pub mod native_rest;
pub mod original_source;
pub mod plan_limits;
pub mod play_counts;
pub mod play_grant;
pub mod playback;
pub mod playlist_import_preview;
pub mod popular_feed_history;
pub mod popular_feed_queue;
pub mod popular_feed_run;
pub mod postgres;
pub mod preference_rows;
pub mod private_catalogue_playable;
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
pub mod protected_player;
pub mod radio;
pub mod radio_cache;
pub mod radio_mirror;
pub mod random;
pub mod rate_limit;
pub mod request_fulfilment;
pub mod ripping;
pub mod rotation;
pub mod session;
pub mod session_retry_store;
mod slow_steps;
pub mod storage_digest_read;
pub mod stripe;
pub mod target_identity;
pub mod taste_signal;
pub mod track_requests;
pub mod turnstile;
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
}

// Test-only real-workerd span probe; absent unless `span-runtime-test` is on.
#[cfg(all(target_arch = "wasm32", feature = "span-runtime-test"))]
mod span_runtime_probe;

#[cfg(all(target_arch = "wasm32", feature = "ledger-wasm-test"))]
mod ledger_wasm_test {
    use worker::wasm_bindgen::{self, prelude::*};

    #[wasm_bindgen]
    pub fn run_ledger_tests() {
        assert_eq!(std::mem::size_of::<String>(), 12);
    }
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
mod staging_runner_auth;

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
        let req = worker::Request::from(req);
        #[cfg(feature = "browser-playback-worker")]
        if worker_entry::use_general_api(&req, &env) {
            return worker_entry::forward_general_api(&req, &env).await;
        }
        let response = boxed(worker_entry::dispatch(req, env.clone())).await;
        // The browser playback Worker forwards catalogue reads to the general
        // API and stays under a Wasm size ceiling, so it never fills flags.
        #[cfg(not(feature = "browser-playback-worker"))]
        {
            let misses = explicit_flag::take_misses();
            if !misses.is_empty() {
                _ctx.wait_until(worker_entry::fill_explicit(env, misses));
            }
        }
        response.map(Into::into)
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
        // Before the tick, which then starts any follow-up the check queued.
        if request_fulfilment::ready_check::on_the_hour(event.schedule()) {
            request_fulfilment::ready_check::run(&env).await;
        }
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
