use mb_import_validate::plan_chunks;

#[test]
fn two_single_line_chunks_reach_the_integer_limit() {
    assert_eq!(
        plan_chunks(u64::MAX - 2, u64::MAX, 1),
        vec![(u64::MAX - 1, u64::MAX - 1), (u64::MAX, u64::MAX)]
    );

    let max = u64::MAX;
    for total in [max - 1, max] {
        let mut plan = plan_chunks(max - 5, total, 3);
        assert_eq!(plan.next(), Some((max - 4, max - 2)));
        assert_eq!(plan.next(), Some((max - 1, total)));
        assert_eq!(plan.next(), None);
    }
}

#[test]
fn ordinary_partial_final_chunk_stays_contiguous() {
    assert_eq!(plan_chunks(3, 8, 3), vec![(4, 6), (7, 8)]);
}

#[test]
fn exact_final_chunk_stops_at_total() {
    assert_eq!(plan_chunks(0, 6, 3), vec![(1, 3), (4, 6)]);
}

#[test]
fn zero_size_and_completed_cursors_still_return_empty() {
    for (completed, total, size) in [
        (0, u64::MAX, 0),
        (u64::MAX - 1, u64::MAX, 0),
        (u64::MAX, u64::MAX, 1),
        (u64::MAX, u64::MAX - 1, 1),
        (0, 0, u64::MAX),
    ] {
        assert_eq!(plan_chunks(completed, total, size), Vec::new());
    }
}
