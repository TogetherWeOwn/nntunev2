use nntune_stream::observability::{hash_user, CacheObserveEvent, CacheStatus};
use std::collections::BTreeSet;

fn hit() -> CacheObserveEvent {
    CacheObserveEvent::new("req-001", "user-1", CacheStatus::Hit, 12, 40_000, None)
}

#[test]
fn pool_error_projects_to_blob4_without_moving_other_columns() {
    let event = CacheObserveEvent::new(
        "req-009",
        "user-9",
        CacheStatus::Miss,
        1_200,
        0,
        Some("POOL_EXHAUSTED".to_string()),
    );
    let blobs = event.analytics_blobs();
    assert_eq!(blobs[0], "miss");
    assert_eq!(blobs[2], "req-009");
    assert_eq!(blobs[3], "POOL_EXHAUSTED");
    assert_eq!(event.analytics_doubles(), vec![1_200.0, 0.0]);
    assert_eq!(event.analytics_index(), event.user_hash);
}

#[test]
fn json_log_keeps_exactly_its_legacy_keys() {
    let parsed: serde_json::Value = serde_json::from_str(&hit().to_json_log()).unwrap();
    let object = parsed.as_object().unwrap();
    let keys: BTreeSet<&str> = object.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from([
            "request_id",
            "user_hash",
            "cache_status",
            "ttft_ms",
            "bytes",
            "pool_error_code",
        ]),
        "stream log shape is unchanged; correlation migrates these keys under `fields`, update this pin deliberately then"
    );
    assert_eq!(object["cache_status"], "hit");
    assert_eq!(object["ttft_ms"], 12);
    assert_eq!(object["bytes"], 40_000);
    assert_eq!(object["pool_error_code"], serde_json::Value::Null);
}

#[test]
fn raw_user_id_never_leaves_the_event() {
    use nntune_stream::trace::REDACTED;

    let collision = CacheObserveEvent::new("user-2", "user-2", CacheStatus::Hit, 12, 40_000, None);
    assert_ne!(hash_user("user-1"), hash_user("user-2"));
    for (event, user_id, expected_request_id) in [
        (hit(), "user-1", "req-001"),
        (collision, "user-2", REDACTED),
    ] {
        let expected_hash = hash_user(user_id);
        assert_eq!(event.user_hash, expected_hash);
        assert_eq!(event.user_hash.len(), 64);
        let blobs = event.analytics_blobs();
        assert_eq!(blobs, ["hit", &expected_hash, expected_request_id, ""]);
        for rendering in [format!("{event:?}"), blobs.join("\n"), event.to_json_log()] {
            assert!(
                !rendering.contains(user_id),
                "raw user id leaked into {rendering}"
            );
        }
    }
}
