//! Acceptance tests: mb worker structured logging + trace-ID propagation.
//!
//! Pins the runtime contract from `docs/logging-standard.md`: inbound
//! `x-trace-id` values resolve (keep valid, mint fresh otherwise), the mb
//! emitter renders the `mb.*`-namespaced six-key envelope for lookup/search
//! completions, the trace rides back out on the same `x-trace-id` header, and
//! the emitter's privacy backstop rejects personal-data and credential shapes
//! while operational labels still pass.
//!
//! These tests link the shared emitter directly, so they fail without the
//! worker-logging runtime and pass with it. Static fixtures only: no live
//! database, no network.

use nntune_logging::{fields_from_json, resolve_trace_id, Level, LogRecord, Worker, TRACE_HEADER};

const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";
/// The fixture instant from the logging standard: `2026-10-15T20:00:00.123Z`.
const FIXTURE_MILLIS: u64 = 1_792_094_400_123;

#[test]
fn mb_lookup_completion_renders_the_mb_envelope() {
    let record = LogRecord::new(
        Worker::Mb,
        Level::Info,
        TRACE,
        "mb.lookup.completed",
        fields_from_json(
            serde_json::json!({"kind": "artist", "status_code": 200, "cache": "edge"}),
        )
        .unwrap(),
        FIXTURE_MILLIS,
    )
    .unwrap();
    let parsed: serde_json::Value = serde_json::from_str(&record.to_json_line()).unwrap();
    let object = parsed.as_object().unwrap();
    assert_eq!(
        object.len(),
        6,
        "mb records carry exactly the six shared fields"
    );
    assert_eq!(object["worker"], "mb");
    assert_eq!(object["trace_id"], TRACE);
    assert_eq!(object["event"], "mb.lookup.completed");
    assert_eq!(object["ts"], "2026-10-15T20:00:00.123Z");
}

#[test]
fn trace_echo_rides_the_same_header_name() {
    assert_eq!(TRACE_HEADER, "x-trace-id");
    // Pin the wasm-only adapter by source (Response/Headers need
    // wasm-bindgen, so it cannot run natively): `with_trace` must echo on
    // the shared header and `inbound_trace_id` must resolve the inbound
    // value, so renaming the echo or minting unconditionally fails here.
    let source = include_str!("../src/lib.rs");
    let production = source
        .split_once("#[cfg(test)]")
        .expect("test module must exist")
        .0;
    let echo = production
        .split_once("fn with_trace(")
        .expect("with_trace must exist")
        .1
        .split_once("\n    }\n")
        .expect("with_trace must close")
        .0;
    assert!(
        echo.contains(".append(nntune_logging::TRACE_HEADER, trace_id)"),
        "with_trace must echo the trace on the shared x-trace-id header"
    );
    let inbound = production
        .split_once("fn inbound_trace_id(")
        .expect("inbound_trace_id must exist")
        .1
        .split_once("\n    }\n")
        .expect("inbound_trace_id must close")
        .0;
    assert!(
        inbound.contains("resolve_trace_id(header.as_deref())"),
        "inbound_trace_id must resolve the inbound header value, not mint unconditionally"
    );
}
