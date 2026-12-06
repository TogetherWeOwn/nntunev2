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

use nntune_api::logging::{is_valid_trace_id, resolve_trace_id, Worker, TRACE_HEADER};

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
