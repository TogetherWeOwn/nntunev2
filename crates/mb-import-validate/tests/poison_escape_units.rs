use mb_import_validate::escape_poison_field;

#[test]
fn nul_maps_to_literal_x00_no_raw_nul() {
    let out = escape_poison_field("bad\0row");
    assert_eq!(out, "bad\\\\x00row");
    assert!(
        !out.contains('\0'),
        "escaped output must not carry a raw NUL byte"
    );
    assert!(
        !out.as_bytes().contains(&0),
        "escaped bytes must not contain 0x00"
    );
}
