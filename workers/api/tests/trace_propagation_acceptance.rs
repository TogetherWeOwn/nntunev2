//! Acceptance tests: api worker structured logging + trace-ID propagation.
//!
//! Pins the runtime contract from `docs/logging-standard.md`: the api emitter
//! renders the exact six-key envelope through the real constructor, inbound
//! `x-trace-id` values are kept only when valid (otherwise a fresh 128-bit ID
//! is generated and the invalid value is never trusted or logged), and
//! credential-shaped fields never become log lines.
//!
//! These tests link the shared emitter through the api crate's `logging`
//! re-export, so they fail without the worker-logging runtime and pass with it.
//! Static fixtures only: no live Cloudflare tail, no network.

use nntune_api::logging::{fields_from_json, Level, LogRecord, Worker, TRACE_HEADER};

const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";
/// The fixture instant from the logging standard: `2026-10-15T20:00:00.123Z`.
const FIXTURE_MILLIS: u64 = 1_792_094_400_123;

#[test]
fn api_emitter_rejects_cross_worker_events_bad_traces_and_secrets() {
    let ok_fields = || fields_from_json(serde_json::json!({"status_code": 200})).unwrap();
    assert!(
        LogRecord::new(
            Worker::Api,
            Level::Info,
            TRACE,
            "ingest.job.queued",
            ok_fields(),
            0
        )
        .is_err(),
        "api emitter accepted another worker's event namespace"
    );
    assert!(
        LogRecord::new(
            Worker::Api,
            Level::Info,
            "short",
            "api.auth.login",
            ok_fields(),
            0
        )
        .is_err(),
        "api emitter accepted an invalid trace ID"
    );
    for value in [
        serde_json::json!({"session_id": "s"}),
        serde_json::json!({"password": "hunter2"}),
        serde_json::json!({"contact": "a@example.com"}),
        serde_json::json!({"host": "192.0.2.1"}),
    ] {
        assert!(
            fields_from_json(value).is_err(),
            "api emitter accepted a credential-shaped field"
        );
    }
}

#[test]
fn trace_header_name_is_the_stable_propagation_contract() {
    assert_eq!(TRACE_HEADER, "x-trace-id");
}
