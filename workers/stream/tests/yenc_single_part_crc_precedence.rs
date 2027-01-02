use nntune_stream::yenc::{self, PartSpec};

const PAYLOAD: &[u8] = b"single-part crc precedence payload, crc meaningful";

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

fn single_both_disagreeing(crc_first: bool) -> Vec<u8> {
    if crc_first {
        add_tag(&single(), "pcrc32", mismatching().as_bytes())
    } else {
        let base = remove_tag(&single(), "crc32");
        let base = add_tag(&base, "pcrc32", mismatching().as_bytes());
        add_tag(&base, "crc32", matching().as_bytes())
    }
}

fn assert_decodes_to_payload(article: &[u8], label: &str) {
    let got = yenc::decode_part(article)
        .unwrap_or_else(|e| panic!("{label}: expected successful decode, got {e:?}"));
    assert_eq!(got.data, PAYLOAD, "{label}: decoded bytes");
}

fn assert_rejected(article: &[u8], label: &str) {
    assert!(
        yenc::decode_part(article).is_err(),
        "{label}: article must be rejected, got Ok"
    );
}

#[test]
fn single_matching_crc_with_mismatching_pcrc_decodes_crc_first() {
    for crc_first in [true, false] {
        assert_decodes_to_payload(
            &single_both_disagreeing(crc_first),
            &format!("single-part crc32 matches, crc_first={crc_first}"),
        );

        for (crc, pcrc, expected) in [
            (matching(), "bogus".to_owned(), Ok(PAYLOAD.to_vec())),
            (
                "bogus".to_owned(),
                matching(),
                Err(yenc::YencError::BadChecksum),
            ),
        ] {
            let tags = if crc_first {
                [("crc32", &crc), ("pcrc32", &pcrc)]
            } else {
                [("pcrc32", &pcrc), ("crc32", &crc)]
            };
            let mut article = remove_tag(&single(), "crc32");
            for (key, value) in tags {
                article = add_tag(&article, key, value.as_bytes());
            }
            assert_eq!(
                yenc::decode_part(&article).map(|got| got.data),
                expected,
                "crc32={crc}, pcrc32={pcrc}, crc_first={crc_first}",
            );
        }
    }
}

#[test]
fn single_mismatching_crc_with_matching_pcrc_is_rejected() {
    let crc_first = add_tag(
        &replace_tag(&single(), "crc32", mismatching().as_bytes()),
        "pcrc32",
        matching().as_bytes(),
    );
    assert_rejected(
        &crc_first,
        "single-part mismatching crc32 with matching pcrc32, crc first",
    );
    let base = remove_tag(&single(), "crc32");
    let base = add_tag(&base, "pcrc32", matching().as_bytes());
    let pcrc_first = add_tag(&base, "crc32", mismatching().as_bytes());
    assert_rejected(
        &pcrc_first,
        "single-part mismatching crc32 with matching pcrc32, pcrc first",
    );
}

#[test]
fn multipart_mismatching_pcrc_with_matching_crc_is_rejected() {
    let article = add_tag(&multi(None), "crc32", matching().as_bytes());
    let article = replace_tag(&article, "pcrc32", mismatching().as_bytes());
    assert_rejected(&article, "multipart mismatching pcrc32 with part-crc crc32");
}
