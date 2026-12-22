use nntune_ingest::checkpoint::CHECKPOINT_TTL_SECS;

#[test]
fn checkpoint_ttl_is_30_days() {
    assert_eq!(
        CHECKPOINT_TTL_SECS, 2_592_000,
        "checkpoint TTL must stay exactly 30 days (2_592_000s)"
    );
}
