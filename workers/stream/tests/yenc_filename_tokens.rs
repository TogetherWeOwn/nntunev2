use nntune_stream::yenc::{self, PartSpec, YencError};

fn payload() -> Vec<u8> {
    (0..=255u8).cycle().take(300).collect()
}

fn small_payload() -> Vec<u8> {
    b"tiny synthetic payload".to_vec()
}

fn with_first_line(article: &[u8], new_first_line: &[u8]) -> Vec<u8> {
    let eol = article
        .iter()
        .position(|&b| b == b'\n')
        .expect("article has a first line");
    let mut out = new_first_line.to_vec();
    out.extend_from_slice(&article[eol..]);
    out
}

fn replace_in_first_line(article: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    let eol = article
        .iter()
        .position(|&b| b == b'\n')
        .expect("article has a first line");
    let at = article[..eol]
        .windows(from.len())
        .position(|w| w == from)
        .expect("needle present in first line");
    let mut out = article.to_vec();
    out.splice(at..at + from.len(), to.iter().copied());
    out
}

fn remove_from_first_line(article: &[u8], token: &[u8]) -> Vec<u8> {
    replace_in_first_line(article, token, b"")
}

fn splice_name_bytes(article: &[u8], placeholder: &[u8], raw_name: &[u8]) -> Vec<u8> {
    let from = [b"name=".as_slice(), placeholder].concat();
    let to = [b"name=".as_slice(), raw_name].concat();
    replace_in_first_line(article, &from, &to)
}

fn assert_single_part_roundtrip(name: &str) {
    let data = payload();
    let article = yenc::encode(&data, name);
    assert_eq!(
        yenc::decode(&article).expect("decode"),
        data,
        "decode() roundtrip for name {name:?}"
    );
    let got = yenc::decode_part(&article).expect("decode_part");
    assert_eq!(got.data, data, "payload bytes for name {name:?}");
    assert_eq!(
        (got.file_size, got.offset, got.multipart),
        (data.len() as u64, 0, false),
        "placement for name {name:?}"
    );
}

fn multipart_article(data: &[u8], name: &str, spec: PartSpec) -> Vec<u8> {
    yenc::encode_part(data, name, spec)
}

fn part_spec(file_size: u64, part: u32, total: u32, offset: u64) -> PartSpec {
    PartSpec {
        file_size,
        part,
        total,
        offset,
        file_crc: None,
    }
}

#[test]
fn filename_with_nested_name_token_round_trips_single_part() {
    assert_single_part_roundtrip("Disc name=part=1 track.flac");
}

#[test]
fn filename_size_and_total_tokens_do_not_override_real_size() {
    assert_single_part_roundtrip("Disc size=999999 total=7 line=1 track.flac");
}

#[test]
fn genuine_multipart_with_tag_looking_filename_keeps_placement() {
    let data = payload();
    let article = multipart_article(
        &data,
        "Disc part=9 size=1 total=99 track.flac",
        part_spec(3000, 2, 3, 1000),
    );
    let got = yenc::decode_part(&article).expect("decode multipart");
    assert_eq!(got.data, data);
    assert_eq!(
        (got.file_size, got.offset, got.multipart),
        (3000, 1000, true)
    );
}

#[test]
fn tabs_and_repeated_spaces_between_real_control_fields_still_work() {
    let data = payload();
    let article = multipart_article(&data, "multi.bin", part_spec(3000, 2, 3, 1000));
    let article = with_first_line(
        &article,
        b"=ybegin\tpart=2  total=3\tline=128  size=3000\tname=multi.bin\r",
    );
    let got = yenc::decode_part(&article).expect("decode multipart with header whitespace");
    assert_eq!(got.data, data);
    assert_eq!(
        (got.file_size, got.offset, got.multipart),
        (3000, 1000, true)
    );
}

#[test]
fn latin1_single_part_filename_with_part_token_round_trips() {
    let data = payload();
    let article = yenc::encode(&data, "track.flac");
    let article = splice_name_bytes(&article, b"track.flac", b"Bj\xf6rk part=1 J\xf3ga.flac");
    let got = yenc::decode_part(&article).expect("decode single-part latin-1");
    assert_eq!(got.data, data);
    assert_eq!(
        (got.file_size, got.offset, got.multipart),
        (data.len() as u64, 0, false)
    );
}

#[test]
fn filename_size_token_cannot_satisfy_missing_real_size_single_part() {
    let data = small_payload();
    let name = format!("Disc size={} track.flac", data.len());
    let article = yenc::encode(&data, &name);
    let real_size = format!("size={} ", data.len());
    let article = remove_from_first_line(&article, real_size.as_bytes());
    assert_eq!(
        yenc::decode_part(&article),
        Err(YencError::Truncated),
        "filename size= must not stand in for the real =ybegin size="
    );
}

#[test]
fn genuine_multipart_without_ypart_is_bad_part() {
    let data = small_payload();
    let article = multipart_article(&data, "multi.bin", part_spec(100, 1, 2, 0));
    let no_ypart: Vec<u8> = article
        .split(|&b| b == b'\n')
        .filter(|l| !l.starts_with(b"=ypart"))
        .flat_map(|l| [l, b"\n"].concat())
        .collect();
    assert_eq!(yenc::decode_part(&no_ypart), Err(YencError::BadPart));
}

#[test]
fn genuine_multipart_with_inconsistent_ypart_length_is_bad_part() {
    let data = b"abcdef".to_vec();
    let mut article = multipart_article(&data, "multi.bin", part_spec(6, 1, 1, 0));
    let at = article
        .windows(b"end=6".len())
        .position(|w| w == b"end=6")
        .expect("ypart end tag present");
    article[at + b"end=".len()] = b'9';
    assert_eq!(yenc::decode_part(&article), Err(YencError::BadPart));
}
