use nntune_ingest::library::validate_library_write;
use nntune_ingest::queue::LibraryWrite;

const RELEASE_MBID: &str = "f5c2d4b1-3a7e-4d1c-9e2f-0a1b2c3d4e5f";

fn mbid_for(i: u32) -> String {
    format!("aaaaaaaa-1111-4111-8111-{i:012x}")
}

fn distinct_recordings(n: u32) -> Vec<String> {
    (0..n).map(mbid_for).collect()
}

fn attributed_write(recording_mbids: Vec<String>) -> LibraryWrite {
    LibraryWrite {
        job_id: "job_0123456789abcdef".into(),
        user_id: "user_01".into(),
        idempotency_key: format!("ingest:user_01:{}:upload", "a".repeat(64)),
        release_mbid: Some(RELEASE_MBID.into()),
        recording_mbids,
    }
}

fn orphan_write(recording_mbids: Vec<String>) -> LibraryWrite {
    let mut write = attributed_write(recording_mbids);
    write.release_mbid = None;
    write
}

#[test]
fn duplicate_non_adjacent_recordings_rejected() {
    let write = attributed_write(vec![mbid_for(1), mbid_for(2), mbid_for(3), mbid_for(1)]);
    assert!(validate_library_write(&write).is_err());
}

#[test]
fn single_orphan_recording_rejected() {
    for (case, write, expected) in [
        (
            "single orphan recording",
            orphan_write(vec![mbid_for(1)]),
            Err("recordings require a release mbid"),
        ),
        (
            "multiple distinct orphan recordings",
            orphan_write(vec![mbid_for(1), mbid_for(2)]),
            Err("recordings require a release mbid"),
        ),
        (
            "same distinct recordings attributed to a release",
            attributed_write(vec![mbid_for(1), mbid_for(2)]),
            Ok(()),
        ),
    ] {
        assert_eq!(validate_library_write(&write), expected, "{case}");
    }
}

#[test]
fn empty_recordings_without_release_accepted() {
    let write = orphan_write(vec![]);
    assert_eq!(validate_library_write(&write), Ok(()));
}

#[test]
fn distinct_attributed_recordings_accepted_in_any_order() {
    let write = attributed_write(vec![mbid_for(3), mbid_for(1), mbid_for(2)]);
    assert_eq!(validate_library_write(&write), Ok(()));
}

#[test]
fn malformed_release_mbid_rejected_even_with_no_recordings() {
    let mut write = attributed_write(vec![]);
    write.release_mbid = Some("not-an-mbid".into());
    assert_eq!(
        validate_library_write(&write),
        Err("release mbid must be canonical 8-4-4-4-12 hex")
    );
}

#[test]
fn existing_recording_shape_rejection_unchanged() {
    for bad in [
        "zzz",
        "",
        "not-an-mbid",
        "zzzzzzzz-1111-4111-8111-111111111111",
        "aaaaaaaa111141118111111111111111",
        "aaaaaaaa-1111-4111-8111-11111111111",
    ] {
        let write = attributed_write(vec![bad.into()]);
        assert_eq!(
            validate_library_write(&write),
            Err("recording mbids must be canonical 8-4-4-4-12 hex"),
            "recording {bad:?}"
        );
    }
}

#[test]
fn existing_count_cap_rejection_unchanged() {
    let write = attributed_write(distinct_recordings(10_001));
    assert_eq!(write.recording_mbids.len(), 10_001);
    assert_eq!(
        validate_library_write(&write),
        Err("too many recording mbids")
    );
}
