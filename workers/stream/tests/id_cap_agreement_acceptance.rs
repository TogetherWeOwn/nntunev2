const LEDGER_RS: &str = include_str!("../../api/src/ledger.rs");

#[test]
fn ledger_caps_are_512_and_agree() {
    for decl in [
        "pub const MAX_TRACK_ID_LEN: usize = 512;",
        "pub const MAX_PLAY_ID_LEN: usize = 512;",
    ] {
        assert!(
            LEDGER_RS.contains(decl),
            "workers/api/src/ledger.rs must still declare `{decl}`: \
             stream enforces bare-512 caps in meter.rs and a ledger-side \
             drift would reject stream-accepted ids (or vice versa)"
        );
    }
}
