use mb_import_validate::{reason, validate_line, Table};
use std::process::Command;

const MBID: &str = "652b9a5c-ee58-41f5-bb9e-b0d0a5a7c9d1";
const MBID2: &str = "752b9a5c-ee58-41f5-bb9e-b0d0a5a7c9d2";
const TS: &str = "2024-05-01T12:00:00Z";

fn artist(mbid: &str, name: &str, country: &str, ts: &str) -> String {
    format!("{mbid}\t{name}\tBand, The\tGroup\t{country}\t{ts}")
}

fn valid_artist() -> String {
    artist(MBID, "The Band", "US", TS)
}

fn valid_release_group() -> String {
    format!("{MBID}\tA Group\t{MBID2}\tAlbum\t{TS}")
}

fn valid_release() -> String {
    format!("{MBID2}\t{MBID}\tAlbum Title\tAlbum\t2024\t\\N\t{MBID}\t{TS}")
}

fn valid_recording() -> String {
    format!("{MBID}\t{MBID2}\tTrack One\t3\t180000\t{TS}")
}

fn valid_track() -> String {
    format!("{MBID2}\t{MBID}\t2\t0\tLive take\t{TS}")
}

fn valid_url() -> String {
    format!("{MBID}\thttps://example.test/a\t{TS}")
}

fn valid_artist_url() -> String {
    format!("{MBID}\t{MBID2}\tyoutube\t{TS}")
}

fn valid_recording_url() -> String {
    format!("{MBID}\t{MBID2}\tfree streaming\ttrue\t{TS}")
}

fn valid_recording_music_video() -> String {
    format!("{MBID}\t{MBID2}\t{TS}")
}

fn valid_recording_isrc() -> String {
    format!("{MBID}\tUSABC2400001\t{TS}")
}

#[test]
fn reason_literal_values() {
    assert_eq!(reason::COLUMN_COUNT, "column_count");
    assert_eq!(reason::EMPTY_LINE, "empty_line");
    assert_eq!(reason::BAD_UUID, "bad_uuid");
    assert_eq!(reason::BAD_INT, "bad_int");
    assert_eq!(reason::BAD_TIMESTAMP, "bad_timestamp");
    assert_eq!(reason::BAD_ESCAPE, "bad_escape");
    assert_eq!(reason::NULL_IN_NOT_NULL, "null_in_not_null");
    assert_eq!(reason::BAD_COUNTRY, "bad_country");
    assert_eq!(reason::NEGATIVE_DURATION, "negative_duration");
    assert_eq!(reason::NEGATIVE_POSITION, "negative_position");
    assert_eq!(reason::BAD_ISRC, "bad_isrc");
    assert_eq!(reason::BAD_BOOL, "bad_bool");
    assert_eq!(reason::INVALID_ENCODING, "invalid_encoding");
}

#[test]
fn valid_row_per_table_passes_with_line_no_appended() {
    for (table, raw) in [
        (Table::Artist, valid_artist()),
        (Table::ReleaseGroup, valid_release_group()),
        (Table::Release, valid_release()),
        (Table::Recording, valid_recording()),
        (Table::Track, valid_track()),
        (Table::Url, valid_url()),
        (Table::ArtistUrl, valid_artist_url()),
        (Table::RecordingUrl, valid_recording_url()),
        (Table::RecordingMusicVideo, valid_recording_music_video()),
        (Table::RecordingIsrc, valid_recording_isrc()),
    ] {
        let want = format!("{raw}\t21");
        assert_eq!(validate_line(table, 21, &raw), Ok(want), "{table:?}");
    }
}

#[test]
fn invalid_encoding_row_maps_to_literal_through_binary() {
    assert_invalid_encoding_quarantine(b"bad-\xff-row\n");
}

#[test]
fn invalid_encoding_crlf_row_maps_to_literal_through_binary() {
    assert_invalid_encoding_quarantine(b"bad-\xff-row\r\n");
}

fn assert_invalid_encoding_quarantine(input: &[u8]) {
    let dir = std::env::temp_dir().join(format!(
        "mb-validate-reason-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).expect("create scratch dir");
    let input_path = dir.join("in.tsv");
    let valid_path = dir.join("valid.tsv");
    let poison_path = dir.join("poison.tsv");
    std::fs::write(&input_path, input).expect("write input fixture");
    let output = Command::new(env!("CARGO_BIN_EXE_mb-validate"))
        .arg("--table")
        .arg("artist")
        .arg("--in")
        .arg(&input_path)
        .arg("--valid-out")
        .arg(&valid_path)
        .arg("--poison-out")
        .arg(&poison_path)
        .arg("--line-offset")
        .arg("50")
        .output()
        .expect("run mb-validate binary");
    assert!(
        output.status.success(),
        "poison quarantines with exit 0, got {} stderr={:?}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    let poison = std::fs::read(&poison_path).expect("read poison output");
    assert_eq!(
        poison,
        "invalid_encoding\t51\tbad-\u{FFFD}-row\n".as_bytes()
    );
    let _ = std::fs::remove_dir_all(&dir);
}
