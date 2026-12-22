const CONSUMER_RS: &str = include_str!("../src/queue_consumer.rs");

const LOOKUP_UNAVAILABLE: &str = "musicbrainz lookup unavailable";

fn production_source() -> &'static str {
    CONSUMER_RS
        .split_once("#[cfg(test)]")
        .expect("test module must exist")
        .0
}

fn fn_body(source: &str, name: &str, next: &str) -> String {
    let after = source
        .split_once(name)
        .unwrap_or_else(|| panic!("{name} must exist"))
        .1;
    after
        .split_once(next)
        .unwrap_or_else(|| panic!("{next} must bound {name}"))
        .0
        .to_string()
}

#[test]
fn routes_enforce_caps_via_fetch_mb_body() {
    let source = production_source();
    let search = fn_body(
        source,
        "async fn fetch_release_match",
        "async fn fetch_release_recordings",
    );
    assert!(
        search.contains("MAX_MB_RESPONSE_BYTES,"),
        "fetch_release_match must stream through fetch_mb_body with MAX_MB_RESPONSE_BYTES (:1026)"
    );
    assert!(
        search.contains(LOOKUP_UNAVAILABLE),
        "fetch_release_match must report an oversize body as \"musicbrainz lookup unavailable\" (:1029)"
    );
    assert!(
        search.contains("JobError::transient(ERR_MATCH_FAILED, detail)"),
        "fetch_release_match must classify an oversize body as transient via the `unavailable` closure (:1022), never permanent"
    );
    assert!(
        search.contains(".map_err(|()| unavailable("),
        "fetch_release_match must route fetch_mb_body failures through the transient `unavailable` closure (:1029)"
    );
    let recordings = fn_body(
        source,
        "async fn fetch_release_recordings",
        "async fn resolve_library_write",
    );
    assert!(
        recordings.contains("MAX_MB_RECORDINGS_RESPONSE_BYTES,"),
        "fetch_release_recordings must stream through fetch_mb_body with MAX_MB_RECORDINGS_RESPONSE_BYTES (:1055)"
    );
    assert!(
        recordings.contains("MatchFailure::Transient"),
        "fetch_release_recordings must classify an oversize body as Transient"
    );
}
