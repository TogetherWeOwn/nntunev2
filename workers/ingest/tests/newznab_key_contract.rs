use nntune_ingest::newznab::{build_search_url, inject_api_key, redact_api_key, SearchParams};

fn bare_url() -> String {
    build_search_url(&SearchParams {
        base_url: "https://indexer.example",
        query: "x",
        categories: &[],
        limit: 25,
        offset: 0,
    })
    .expect("fixture search params must build")
}

fn assert_injects(key: &str, bytes: usize, encoded: &str) {
    assert_eq!(key.len(), bytes, "fixture must be exactly {bytes} bytes");
    let bare = bare_url();
    let full = inject_api_key(&bare, key)
        .unwrap_or_else(|e| panic!("{bytes}-byte key must inject, got error: {e}"));
    assert_eq!(
        full,
        format!("{bare}&apikey={encoded}"),
        "{bytes}-byte key must append fully percent-encoded"
    );
}

fn assert_refused_without_leaking(key: &str, encoded: &str, marker: &str) {
    let err = inject_api_key(&bare_url(), key).expect_err("over-contract key must be refused");
    assert!(!err.is_empty(), "refusal must carry a diagnostic");
    assert!(
        !err.contains(marker),
        "diagnostic must not contain key material ({marker:?}): {err}"
    );
    assert!(
        !err.contains(key),
        "diagnostic must not contain the raw key: {err}"
    );
    assert!(
        !err.contains(encoded),
        "diagnostic must not contain the encoded key: {err}"
    );
}

#[test]
fn ascii_keys_at_256_257_and_1024_bytes_inject_and_1025_fails() {
    assert_injects(&"k".repeat(256), 256, &"k".repeat(256));
    assert_injects(&"k".repeat(257), 257, &"k".repeat(257));
    assert_injects(&"k".repeat(1024), 1024, &"k".repeat(1024));
    let over = "k".repeat(1025);
    assert_eq!(over.len(), 1025);
    assert_refused_without_leaking(&over, &over, &"k".repeat(64));
}

#[test]
fn multibyte_keys_are_bounded_by_utf8_bytes_not_chars() {
    let exact = "\u{e9}".repeat(512);
    assert_eq!(exact.chars().count(), 512);
    assert_injects(&exact, 1024, &"%C3%A9".repeat(512));

    let over = "\u{e9}".repeat(513);
    assert_eq!(over.len(), 1026);
    assert_eq!(over.chars().count(), 513);
    assert_refused_without_leaking(&over, &"%C3%A9".repeat(513), "\u{e9}\u{e9}\u{e9}");

    let emoji_exact = "\u{1f600}".repeat(256);
    assert_eq!(emoji_exact.chars().count(), 256);
    assert_injects(&emoji_exact, 1024, &"%F0%9F%98%80".repeat(256));

    let mixed_exact = format!("{}\u{e9}", "a".repeat(1022));
    assert_injects(&mixed_exact, 1024, &format!("{}%C3%A9", "a".repeat(1022)));
    let mixed_over = format!("{}\u{e9}", "a".repeat(1023));
    assert_eq!(mixed_over.len(), 1025);
    assert_refused_without_leaking(
        &mixed_over,
        &format!("{}%C3%A9", "a".repeat(1023)),
        &"a".repeat(64),
    );
}

#[test]
fn empty_key_is_refused() {
    assert_eq!(
        inject_api_key(&bare_url(), ""),
        Err("api key must be 1..=1024 bytes")
    );
    assert_injects("k", 1, "k");
}

#[test]
fn short_key_behavior_and_percent_encoding_are_unchanged() {
    assert_injects("test-api-key-1", 14, "test-api-key-1");
    assert_injects("a&b=c d+e/f?g#h%i", 17, "a%26b%3Dc%20d%2Be%2Ff%3Fg%23h%25i");
    assert_injects("k", 1, "k");
}

#[test]
fn redacted_urls_never_contain_raw_or_encoded_key() {
    for (key, encoded) in [
        ("test-api-key-1".to_string(), "test-api-key-1".to_string()),
        ("k".repeat(1024), "k".repeat(1024)),
        ("\u{e9}".repeat(512), "%C3%A9".repeat(512)),
    ] {
        let bare = bare_url();
        let full = inject_api_key(&bare, &key).expect("in-contract key must inject");
        for candidate in [full.clone(), format!("{full}&other=1")] {
            let redacted = redact_api_key(&candidate);
            assert!(
                !redacted.contains(&key),
                "redacted URL must not contain the raw key"
            );
            assert!(
                !redacted.contains(&encoded),
                "redacted URL must not contain the encoded key"
            );
            assert!(redacted.contains("apikey=***"), "got: {redacted}");
            assert!(
                redacted.starts_with(&format!("{bare}&apikey=***")),
                "everything before the key value is preserved: {redacted}"
            );
        }
        let with_tail = redact_api_key(&format!("{full}&other=1"));
        assert!(
            with_tail.ends_with("&other=1"),
            "parameters after the key survive redaction: {with_tail}"
        );
    }
}

#[test]
fn redaction_stays_global_and_case_insensitive() {
    let redacted =
        redact_api_key("https://i.example/api?APIKEY=FIRSTKEY&q=x&ApiKey=SECONDKEY&apikey=THIRD");
    assert!(!redacted.contains("FIRSTKEY"));
    assert!(!redacted.contains("SECONDKEY"));
    assert!(!redacted.contains("THIRD"));
    assert_eq!(redacted.matches("***").count(), 3);
    assert!(redacted.contains("q=x"));
    assert!(redacted.contains("APIKEY=***"));
    assert!(redacted.contains("ApiKey=***"));
}
