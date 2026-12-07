//! Evidence-contract tests: the drill output that lands on the card
//! carries timestamps, object counts and the hash match — and nothing
//! else. A new secret-adjacent field fails here before it can leak.

use nntune_backup::drill;

#[test]
fn evidence_never_carries_article_or_key_references() {
    let pt: Vec<u8> = (0..drill::MIN_FIXTURE_BYTES as usize)
        .map(|i| (i % 251) as u8)
        .collect();
    let (ev, bundle_dir, _) = drill::run_synthetic_drill(&pt, "contract-test").unwrap();
    let json = serde_json::to_string(&ev).unwrap().to_lowercase();
    for forbidden in [
        "message-id",
        "article",
        "subject",
        "segment",
        "nzb",
        "password",
        "secret",
        "kek_value",
        "dek_value",
        "nonce",
        "ciphertext",
        "wrap",
    ] {
        assert!(!json.contains(forbidden), "evidence leaks {forbidden}");
    }
    let _ = std::fs::remove_dir_all(bundle_dir.parent().unwrap());
}
