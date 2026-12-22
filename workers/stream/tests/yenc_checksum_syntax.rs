use nntune_stream::yenc::{self, PartSpec, YencError};

const PAYLOAD: &[u8] = b"checksum syntax payload, long enough to crc meaningfully";

fn hex(v: u32) -> String {
    format!("{v:08x}")
}

fn matching() -> String {
    hex(yenc::crc32(PAYLOAD))
}

fn mismatching() -> String {
    hex(yenc::crc32(PAYLOAD) ^ 1)
}

fn replace_tag(article: &[u8], key: &str, value: &[u8]) -> Vec<u8> {
    let needle = format!("{key}=");
    let at = article
        .windows(needle.len())
        .position(|w| w == needle.as_bytes())
        .unwrap_or_else(|| panic!("tag {key}= present in fixture"));
    let val_start = at + needle.len();
    let val_end = article[val_start..]
        .iter()
        .position(|&b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        .map(|p| val_start + p)
        .unwrap_or(article.len());
    let mut out = article[..val_start].to_vec();
    out.extend_from_slice(value);
    out.extend_from_slice(&article[val_end..]);
    out
}

fn remove_tag(article: &[u8], key: &str) -> Vec<u8> {
    let needle = format!(" {key}=");
    let at = article
        .windows(needle.len())
        .position(|w| w == needle.as_bytes())
        .unwrap_or_else(|| panic!("tag {key}= present in fixture"));
    let val_end = article[at + needle.len()..]
        .iter()
        .position(|&b| b == b' ' || b == b'\t' || b == b'\r' || b == b'\n')
        .map(|p| at + needle.len() + p)
        .unwrap_or(article.len());
    let mut out = article[..at].to_vec();
    out.extend_from_slice(&article[val_end..]);
    out
}

fn add_tag(article: &[u8], key: &str, value: &[u8]) -> Vec<u8> {
    let yend = article
        .windows(5)
        .position(|w| w == b"=yend")
        .expect("=yend present in fixture");
    let line_end = article[yend..]
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .map(|p| yend + p)
        .expect("=yend line terminated");
    let mut out = article[..line_end].to_vec();
    out.extend_from_slice(format!(" {key}=").as_bytes());
    out.extend_from_slice(value);
    out.extend_from_slice(&article[line_end..]);
    out
}

fn single() -> Vec<u8> {
    yenc::encode(PAYLOAD, "c.bin")
}

fn multi(file_crc: Option<u32>) -> Vec<u8> {
    yenc::encode_part(
        PAYLOAD,
        "c.bin",
        PartSpec {
            file_size: (PAYLOAD.len() * 3) as u64,
            part: 2,
            total: 3,
            offset: PAYLOAD.len() as u64,
            file_crc,
        },
    )
}

fn assert_decodes_to_payload(article: &[u8]) {
    let got = yenc::decode_part(article).expect("article must decode");
    assert_eq!(got.data, PAYLOAD);
}

fn assert_rejected(article: &[u8]) {
    assert!(
        yenc::decode_part(article).is_err(),
        "article must be rejected, got Ok"
    );
}

#[test]
fn single_matching_crc32_succeeds() {
    assert_decodes_to_payload(&single());
    assert_eq!(yenc::decode(&single()).expect("decode"), PAYLOAD.to_vec());
}

#[test]
fn single_mismatching_valid_crc32_fails() {
    let article = replace_tag(&single(), "crc32", mismatching().as_bytes());
    assert!(matches!(
        yenc::decode_part(&article),
        Err(YencError::CrcMismatch { .. })
    ));
}

#[test]
fn single_omitted_crc32_succeeds() {
    assert_decodes_to_payload(&remove_tag(&single(), "crc32"));
}

#[test]
fn single_pcrc32_fallback_matching_succeeds() {
    let article = add_tag(
        &remove_tag(&single(), "crc32"),
        "pcrc32",
        matching().as_bytes(),
    );
    assert_decodes_to_payload(&article);
}

#[test]
fn single_pcrc32_fallback_mismatching_fails() {
    let article = add_tag(
        &remove_tag(&single(), "crc32"),
        "pcrc32",
        mismatching().as_bytes(),
    );
    assert!(matches!(
        yenc::decode_part(&article),
        Err(YencError::CrcMismatch { .. })
    ));
}

#[test]
fn single_non_hex_crc32_is_rejected() {
    assert_rejected(&replace_tag(&single(), "crc32", b"bogus"));
}

#[test]
fn single_leading_plus_crc32_is_rejected() {
    let plus_matching = format!("+{}", matching());
    assert_rejected(&replace_tag(&single(), "crc32", plus_matching.as_bytes()));
}

#[test]
fn single_overflowing_crc32_is_rejected() {
    assert_rejected(&replace_tag(&single(), "crc32", b"100000000"));
    assert_rejected(&replace_tag(&single(), "crc32", b"fffffffff"));
}

#[test]
fn single_malformed_pcrc32_fallback_is_rejected() {
    let base = add_tag(
        &remove_tag(&single(), "crc32"),
        "pcrc32",
        matching().as_bytes(),
    );
    assert_rejected(&replace_tag(&base, "pcrc32", b"bogus"));
    assert_rejected(&replace_tag(&base, "pcrc32", b""));
    assert_rejected(&replace_tag(&base, "pcrc32", &[0xff, 0xfe]));
    assert_rejected(&replace_tag(&base, "pcrc32", b"100000000"));
}

#[test]
fn multipart_matching_pcrc32_succeeds() {
    assert_decodes_to_payload(&multi(None));
}

#[test]
fn multipart_mismatching_valid_pcrc32_fails() {
    let article = replace_tag(&multi(None), "pcrc32", mismatching().as_bytes());
    assert!(matches!(
        yenc::decode_part(&article),
        Err(YencError::CrcMismatch { .. })
    ));
}

#[test]
fn multipart_whole_file_crc32_is_not_compared_to_the_part() {
    assert_decodes_to_payload(&multi(Some(0xDEAD_BEEF)));
    assert_decodes_to_payload(&remove_tag(&multi(Some(0xDEAD_BEEF)), "pcrc32"));
}
