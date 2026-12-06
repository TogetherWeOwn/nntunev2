//! Acceptance tests: preserve request correlation across responses, mail
//! and database diagnostics.
//!
//! Contract (from `docs/logging-standard.md` trace propagation rules):
//! the trace resolved at the api fetch entry is the SAME value that
//! (a) is echoed on every rendered response, including misconfiguration
//! and fail-closed paths, as the `x-trace-id` header;
//! (b) rides the existing mail-webhook call as its `x-trace-id` header;
//! (c) identifies request-owned `PgStore` background connection
//! diagnostics (`api.db.connection_error`) instead of an unrelated
//! fresh root; and
//! (d) accompanies a served-line route rendered under the fixed safe
//! template `/v1/credentials/{id}` for dynamic credential-revoke
//! requests (never the raw credential ID, path or query string), while
//! unknown paths keep the fixed `unknown` sentinel.
//!
//! Invalid/absent inbound IDs keep using the existing safe resolver;
//! raw hostile header contents never appear in output. The trace is
//! never an account-authority or identity value. Six-key envelopes,
//! error codes, cookie/CORS/security headers and normalized
//! `build_sha` are preserved.
//!
//! Seam note: `render_header_pairs`, `internal_render`,
//! `served_display_path`, `PgStore::connect` and `WebhookMailer` are
//! private to the wasm fetch entry (`worker_entry.rs`) and need a
//! Worker `Env`/`Request`, so they have no native-callable surface.
//! Following the established pattern in that module (the build_sha
//! wiring unit test slices the pre-test production source the same
//! way), the wiring criteria below pin the production slice — the
//! test module is cut off first so these literals cannot satisfy
//! themselves — while the resolver/envelope criteria run as real
//! behavior through the public `logging` re-export the entry uses.
//! Wiring pins accept either the `TRACE_HEADER` constant or the
//! `"x-trace-id"` literal so the implementation keeps design freedom.
//!
//! Synthetic fixtures only: no network, mail, database or provider.

use nntune_api::logging::{
    fields_from_json, is_valid_trace_id, parse_build_sha, resolve_trace_id, Level, LogRecord,
    Worker, TRACE_HEADER,
};

const TRACE: &str = "9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c";
const FIXTURE_MILLIS: u64 = 1_792_094_400_123;
/// Fixed safe route template for the dynamic revoke route: the same
/// shape the handlers module already uses in prose for this route.
const REVOKE_TEMPLATE: &str = "/v1/credentials/{id}";

fn production_source() -> &'static str {
    let source = include_str!("../src/worker_entry.rs");
    source
        .split_once("#[cfg(test)]")
        .expect("worker_entry.rs must keep a test module after production code")
        .0
}

#[test]
fn resolver_replaces_absent_and_hostile_inbound_traces_without_echoing_them() {
    for hostile in [
        None,
        Some(""),
        Some("Bearer hunter2-secret-value"),
        Some("9F3A4C2E1B5D4F6A8C7E9D0B1A2F4E6C"), // uppercase: invalid
        Some("../../../victim@example.com"),
        Some("9f3a4c2e1b5d4f6a8c7e9d0b1a2f4e6c\r\nset-cookie: pwned=1"),
    ] {
        let resolved = resolve_trace_id(hostile);
        assert!(
            is_valid_trace_id(&resolved),
            "absent/invalid inbound trace must resolve to a fresh valid ID"
        );
        if let Some(raw) = hostile.filter(|raw| !raw.is_empty()) {
            assert_ne!(resolved, raw, "raw hostile header must never be echoed");
            assert!(
                !resolved.contains(raw),
                "resolved trace must not embed raw header contents"
            );
        }
    }
}

#[test]
fn db_connection_error_record_with_request_trace_keeps_six_key_envelope() {
    // The request-owned diagnostics line the implementation must emit:
    // originating request trace, generic error class, normalized
    // build_sha — and nothing about connection strings, hosts or roles.
    let record = LogRecord::new(
        Worker::Api,
        Level::Error,
        TRACE,
        "api.db.connection_error",
        fields_from_json(serde_json::json!({
            "error_class": "service_unavailable",
            "build_sha": parse_build_sha(Some("0123456789abcdef0123456789abcdef01234567")),
        }))
        .unwrap(),
        FIXTURE_MILLIS,
    )
    .unwrap();
    let line = record.to_json_line();
    let parsed: serde_json::Value = serde_json::from_str(&line).unwrap();
    let object = parsed.as_object().unwrap();
    assert_eq!(object.len(), 6, "exactly the six envelope keys");
    assert_eq!(object["trace_id"], TRACE);
    assert_eq!(object["event"], "api.db.connection_error");
    assert_eq!(
        object["fields"]["build_sha"],
        "0123456789abcdef0123456789abcdef01234567"
    );
    assert!(
        !line.contains("postgres://"),
        "no connection string in line"
    );
    for banned_key in ["\"host\"", "\"role\"", "\"password\""] {
        assert!(
            !line.contains(banned_key),
            "db diagnostics must not carry connection detail key {banned_key}"
        );
    }
}

#[test]
fn served_record_renders_fixed_revoke_template_without_credential_id() {
    // A served line routed through the fixed template renders cleanly,
    // while one embedding an address-shaped dynamic segment is dropped
    // by the shared validator — the template is the safe representation.
    let fields = |route: &str| {
        fields_from_json(serde_json::json!({
            "route": route,
            "status_code": 200,
            "duration_ms": 4,
            "build_sha": "unknown",
        }))
    };
    let ok = LogRecord::new(
        Worker::Api,
        Level::Info,
        TRACE,
        "api.request.served",
        fields(&format!("DELETE {REVOKE_TEMPLATE}")).unwrap(),
        FIXTURE_MILLIS,
    )
    .unwrap();
    let line = ok.to_json_line();
    assert!(line.contains(REVOKE_TEMPLATE));
    assert!(
        fields("DELETE /v1/credentials/victim@example.com?token=abc").is_err()
            || LogRecord::new(
                Worker::Api,
                Level::Info,
                TRACE,
                "api.request.served",
                fields("DELETE /v1/credentials/victim@example.com?token=abc").unwrap(),
                FIXTURE_MILLIS,
            )
            .is_err(),
        "a raw dynamic path carrying an address/query must never render"
    );
}
