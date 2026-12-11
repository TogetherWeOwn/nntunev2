use nntune_stream::yenc::{decode, decode_part, encode, encode_part, PartSpec, YencError};

const PAYLOAD: &[u8] = b"escape and framing payload 0123456789";

fn find(haystack: &[u8], needle: &[u8]) -> usize {
    haystack
        .windows(needle.len())
        .position(|w| w == needle)
        .unwrap_or_else(|| {
            panic!(
                "needle {:?} not in article",
                String::from_utf8_lossy(needle)
            )
        })
}

fn multipart(data: &[u8], offset: u64, file_size: u64) -> Vec<u8> {
    encode_part(
        data,
        "m.bin",
        PartSpec {
            file_size,
            part: 1,
            total: 2,
            offset,
            file_crc: None,
        },
    )
}

#[test]
fn body_line_ending_in_bare_equals_is_bad_escape() {
    let article = b"=ybegin line=128 size=3 name=a.bin\r\nABC=\r\n=yend size=3\r\n";
    assert_eq!(decode(article), Err(YencError::BadEscape));
}

#[test]
fn article_without_begin_is_bad_framing() {
    let article = encode(PAYLOAD, "a.bin");
    let first_crlf = find(&article, b"\r\n") + 2;
    assert_eq!(decode(&article[first_crlf..]), Err(YencError::BadFraming));
}

#[test]
fn ypart_after_body_is_bad_framing() {
    let article = multipart(PAYLOAD, 0, 1000);
    let ypart_start = find(&article, b"=ypart");
    let ypart_end = ypart_start + find(&article[ypart_start..], b"\r\n") + 2;
    let ypart = article[ypart_start..ypart_end].to_vec();
    let mut rest = article[..ypart_start].to_vec();
    rest.extend_from_slice(&article[ypart_end..]);
    let yend_at = find(&rest, b"=yend");
    let mut mutated = rest[..yend_at].to_vec();
    mutated.extend_from_slice(&ypart);
    mutated.extend_from_slice(&rest[yend_at..]);
    assert_eq!(decode_part(&mutated), Err(YencError::BadFraming));
}

#[test]
fn control_well_formed_multipart_decodes() {
    let article = multipart(PAYLOAD, 0, 1000);
    let got = decode_part(&article).expect("decode multipart");
    assert_eq!(got.data, PAYLOAD);
    assert_eq!((got.file_size, got.offset, got.multipart), (1000, 0, true));
}
