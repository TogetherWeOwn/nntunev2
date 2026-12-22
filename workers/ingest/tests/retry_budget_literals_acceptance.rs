use nntune_ingest::retry::{retry_delay_secs, MAX_RETRY_DELAY_SECS};

#[test]
fn retry_delay_ceiling_holds_at_u32_max() {
    assert_eq!(
        retry_delay_secs(u32::MAX),
        MAX_RETRY_DELAY_SECS,
        "retry_delay_secs(u32::MAX) must clamp to the ceiling via the public path"
    );
    assert_eq!(
        retry_delay_secs(u32::MAX),
        60,
        "retry_delay_secs(u32::MAX) must clamp to exactly 60s"
    );
}
