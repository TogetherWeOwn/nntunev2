//! Fixtures are ListenBrainz responses recorded on 2026-12-03, trimmed to
//! the fields the parser reads (tag text dropped, genre MBIDs kept).

use super::*;

const SITEWIDE: &str = include_str!("../../tests/fixtures/sitewide_recordings_month.json");
const ARTIST: &str = include_str!("../../tests/fixtures/artist_top_recordings.json");
const BTS: &str = "0d79fe8e-ba27-4859-bb8c-2f255f346853";
const SWIM: &str = "6f33dc05-cdc0-4a2f-8039-e8fed082eec6";
const ARIRANG: &str = "bfa4553e-fa39-44b2-b17e-14f2875d352f";
const DARK_WAVE: &str = "c4a72fcd-e291-43c8-a546-9ce1764ff31b";
const SILENCE: &str = "8caee4aa-bc6e-454d-b8ab-16695a398c75";

#[test]
fn recorded_sitewide_keeps_only_entries_with_a_recording_mbid() {
    let entries = parse_sitewide(SITEWIDE.as_bytes()).unwrap();
    assert_eq!(
        entries.len(),
        9,
        "the 'Wild Flower' entry has no recording MBID"
    );
    assert_eq!(entries[0].recording_mbid, SWIM);
    assert_eq!(entries[0].release_mbid.as_deref(), Some(ARIRANG));
    assert_eq!(entries[0].artist_mbids, [BTS]);
    assert_eq!(entries[0].listen_count, 258_972);
}

#[test]
fn genre_blocklist_filters_artist_entries_and_no_tag_is_kept() {
    let all = parse_artist_top(ARTIST.as_bytes(), &[]).unwrap();
    let kept = parse_artist_top(ARTIST.as_bytes(), &[DARK_WAVE.into()]).unwrap();
    assert_eq!((all.len(), kept.len()), (8, 6));
    assert!(kept.iter().all(|e| e.recording_mbid != SILENCE));
    assert!(!serde_json::to_string(&kept).unwrap().contains("genre"));
    assert_eq!(parse_sitewide(b"{}"), Err(FeedError::Malformed));
}

#[test]
fn ids_are_normalised_and_invalid_ones_dropped() {
    let upper = SWIM.to_ascii_uppercase();
    let body = format!(
        r#"[{{"recording_mbid":"{upper}","release_mbid":"not-an-id","artist_mbids":["{BTS}","x"],"total_listen_count":7}},
            {{"recording_mbid":"../{SWIM}"}}, {{"recording_mbid":null,"tags":null}}]"#
    );
    let entries = parse_artist_top(body.as_bytes(), &[]).unwrap();
    let want = Entry {
        recording_mbid: SWIM.into(),
        release_mbid: None,
        artist_mbids: vec![BTS.into()],
        listen_count: 7,
    };
    assert_eq!(entries, [want]);
    let many = format!(
        "[{}]",
        vec![format!(r#"{{"recording_mbid":"{SWIM}"}}"#); 40].join(",")
    );
    assert_eq!(
        parse_artist_top(many.as_bytes(), &[]).unwrap().len(),
        PER_ARTIST
    );
    assert!(is_mbid(SWIM) && !is_mbid(&upper) && !is_mbid(&SWIM[1..]));
}
