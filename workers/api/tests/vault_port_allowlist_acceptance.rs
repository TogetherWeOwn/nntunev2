use nntune_api::vault::ALLOWED_NNTP_PORTS;

#[test]
fn allowlist_is_exactly_119_and_563() {
    assert_eq!(
        ALLOWED_NNTP_PORTS,
        &[119, 563],
        "NNTP allowlist must stay exactly [119, 563]; \
         a documented alternate needs a threat-model update plus this pin"
    );
}
