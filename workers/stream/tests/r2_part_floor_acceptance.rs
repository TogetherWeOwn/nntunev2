use nntune_stream::cache::{MultipartUpload, R2_MIN_PART};

#[test]
fn exactly_floor_bytes_flush_exactly_one_full_part() {
    let mut up = MultipartUpload::begin("t1");
    up.part(&vec![0xABu8; R2_MIN_PART]);
    assert_eq!(
        up.flushed_part_sizes(),
        &[R2_MIN_PART],
        "exactly one floor-sized part must flush"
    );
    assert_eq!(up.bytes_staged(), R2_MIN_PART as u64);
}

#[test]
fn complete_returns_all_bytes_in_order() {
    let mut up = MultipartUpload::begin("t1");
    let head = vec![0x11u8; R2_MIN_PART - 7];
    let tail = vec![0x22u8; 16];
    up.part(&head);
    assert!(
        up.flushed_part_sizes().is_empty(),
        "head alone is under the floor"
    );
    up.part(&tail);
    assert_eq!(
        up.flushed_part_sizes(),
        &[R2_MIN_PART],
        "head + tail crosses the floor once: one full part plus a remainder"
    );
    let full = up.complete();
    let mut expected = head.clone();
    expected.extend_from_slice(&tail);
    assert_eq!(
        full, expected,
        "complete must reassemble bytes in feed order"
    );

    let mut up = MultipartUpload::begin("t2");
    let mut payload = vec![0x33; 2 * R2_MIN_PART];
    payload[R2_MIN_PART..].fill(0x44);
    payload.extend_from_slice(&tail);
    up.part(&payload);
    let full = up.complete();
    assert!(full == payload, "complete must preserve full part order");
}
