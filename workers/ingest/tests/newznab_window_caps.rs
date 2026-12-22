use nntune_ingest::newznab::{page_offset, MAX_LIMIT, MAX_OFFSET, MAX_PAGE};

#[test]
fn page_offset_saturates_at_u32_max() {
    assert_eq!(page_offset(2, 25), 50);
    assert_eq!(page_offset(MAX_PAGE, MAX_LIMIT), MAX_OFFSET);
    assert_eq!(page_offset(u32::MAX, u32::MAX), u32::MAX);
}
