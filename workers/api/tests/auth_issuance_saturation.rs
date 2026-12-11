use nntune_api::auth::issue_magic_link;

#[test]
fn magic_link_at_max_saturates_to_max() {
    let (_, record) = issue_magic_link("u", "a@b.c", u64::MAX).expect("issue");
    assert_eq!(record.issued_at, u64::MAX);
    assert_eq!(record.expires_at, u64::MAX);
}
