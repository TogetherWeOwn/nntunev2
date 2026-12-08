use super::{subsonic_flac_headers, subsonic_stream_track, StreamRefusal};
use crate::{catalogue::LibraryEntry, subsonic_dispatch::private_catalogue};
use nntune_subsonic::endpoints::Params;

const TRACK: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
const RELEASE: &str = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";

#[test]
fn stream_checks_request_before_relay() {
    let params = |suffix| Params::parse(&format!("id={TRACK}&{suffix}"));
    let valid = params("format=raw&timeOffset=0&maxBitRate=0");
    assert_eq!(subsonic_stream_track(&valid, Some("bytes=12-")), Ok(TRACK));
    for invalid in ["format=mp3", "maxBitRate=128", "timeOffset=42"] {
        assert_eq!(
            subsonic_stream_track(&params(invalid), None),
            Err(StreamRefusal::Transcode)
        );
    }
    for invalid in ["bytes=💿-", "bytes=0-\n", "A".repeat(129).as_str()] {
        assert_eq!(
            subsonic_stream_track(&valid, Some(invalid)),
            Err(StreamRefusal::Unavailable)
        );
    }
    for invalid in ["", "id=alias", "id=../../play"] {
        assert_eq!(
            subsonic_stream_track(&Params::parse(invalid), None),
            Err(StreamRefusal::Unavailable)
        );
    }
}

#[test]
fn stream_only_exposes_flac_and_media_headers() {
    assert!(subsonic_flac_headers(200, Some("audio/flac")).is_some());
    let range = subsonic_flac_headers(206, Some("audio/flac")).unwrap();
    assert!(range.contains(&"content-range"));
    assert!(range.contains(&"cache-control"));
    for internal in [
        "set-cookie",
        "content-disposition",
        "authorization",
        "location",
    ] {
        assert!(!range.contains(&internal));
    }
    for refused in [
        (302, Some("audio/flac")),
        (200, Some("audio/mpeg")),
        (206, None),
    ] {
        assert_eq!(subsonic_flac_headers(refused.0, refused.1), None);
    }
}

#[test]
fn stream_adapter_reuses_ranges_and_replaces_upstream_headers() {
    // The native fixture cannot construct a Worker service binding or response.
    let (_, adapter) = include_str!("../../src/worker_entry.rs")
        .split_once("\nasync fn subsonic_stream(")
        .unwrap();
    let (adapter, _) = adapter.split_once("\n}\n").unwrap();
    let adapter = adapter.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(adapter.contains(".open_subsonic( &mut db, principal, track, range.is_some(),"));
    assert!(adapter.contains("let headers = Headers::new(); for name in allowed {"));
    assert!(adapter.ends_with("Ok(response.with_headers(headers))"));
}

#[test]
fn private_catalogue_groups_admitted_occurrences_by_release() {
    let track = LibraryEntry {
        id: TRACK.into(),
        release_mbid: Some(RELEASE.into()),
        title: Some("Synthetic track".into()),
        duration_ms: Some(1250),
        medium_no: Some(1),
        track_no: Some(2),
        occurrence_key: "private:first".into(),
        like_target_id: None,
        recording_mbids: vec!["unrelated-recording-id".into()],
        artist: None,
        artist_mbid: None,
        release: None,
        art_url: None,
        album_artist: None,
        album_artist_mbid: None,
    };
    let second = LibraryEntry {
        id: "second-local-track".into(),
        ..track.clone()
    };
    let no_release = LibraryEntry {
        release_mbid: None,
        ..track.clone()
    };
    let no_title = LibraryEntry {
        title: None,
        ..track.clone()
    };
    let (artists, releases, tracks) = private_catalogue(vec![track, second, no_release, no_title]);
    assert_eq!(artists[0].name, "Unknown Artist");
    assert_eq!(releases.len(), 1);
    assert_eq!(releases[0].mbid, RELEASE);
    assert_eq!(releases[0].title, "Unknown Album");
    assert_eq!(tracks.len(), 2);
    assert_eq!(tracks[0].recording_mbid, TRACK);
    assert_eq!(tracks[0].title, "Synthetic track");
    assert_eq!(tracks[1].release_mbid, RELEASE);
}
