use nntune_api::logging::{is_valid_trace_id, resolve_trace_id};

#[test]
fn resolver_replaces_absent_and_hostile_inbound_traces_without_echoing_them() {
    for hostile in [
        None,
        Some(""),
        Some("Bearer hunter2-secret-value"),
        Some("9F3A4C2E1B5D4F6A8C7E9D0B1A2F4E6C"),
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
