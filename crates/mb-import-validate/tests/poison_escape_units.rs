//! Poison-escape unit pins for `escape_poison_field`.
//!
//! Tests-only pin of current behavior;
//! implementation stays untouched. Backslash is escaped first in a single
//! left-to-right pass, so a lone backslash doubles to `\\` and a following
//! TAB becomes `\t` without re-escaping the introduced backslash. NUL
//! becomes the COPY-safe literal `\\x00` (double backslash + x00, no raw
//! 0x00 byte) so the poison row loads through `COPY (FORMAT text)` as the
//! visible text `\x00`.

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
