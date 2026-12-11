use nntune_ingest::newznab::is_indexer_auth_failure;

#[test]
fn indexer_401_maps_to_indexer_code_but_403_does_not() {
    assert!(is_indexer_auth_failure(401));
    assert!(!is_indexer_auth_failure(403));
    assert!(!is_indexer_auth_failure(500));
    assert!(!is_indexer_auth_failure(200));
}

#[test]
fn redacted_url_never_carries_the_key_on_auth_failure() {
    let bare = "https://indexer.example/api?t=music&o=json&q=x&limit=25&offset=0";
    let full = nntune_ingest::newznab::inject_api_key(bare, "test-api-key-1").unwrap();
    let redacted = nntune_ingest::newznab::redact_api_key(&full);
    assert!(!redacted.contains("test-api-key-1"));
    assert!(redacted.contains("apikey=***"));
}
