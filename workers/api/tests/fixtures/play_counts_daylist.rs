fn counts_harness() -> (Harness, String, String) {
    let (mut h, cookie, secret) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    h.store.browser_playback_armed.set(true);
    (h, cookie, secret)
}

fn routed_get(h: &Harness, cookie: &str, path: &str) -> Response {
    let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
    let bare = path.split('?').next().unwrap().into();
    let routed = crate::worker_entry::route_path(worker::Method::Get, bare, url);
    h.call_full("GET", &routed, None, Some(cookie.to_owned()), Some(ORIGIN))
}

fn recording(n: usize) -> String {
    format!("aaaaaaaa-0000-4000-8000-{n:012}")
}

#[test]
fn pages_show_counts_that_cleared_the_threshold_and_survive_a_store_failure() {
    let (h, cookie, _) = counts_harness();
    for n in 1..=2 {
        h.store.browser_playable.borrow_mut().push((recording(n), crate::catalogue::Audio { release: None, track_id: Some(format!("track-{n}")), position: None }));
    }
    let hit = |n: usize| crate::catalogue_search::TrackHit {
        mbid: recording(n),
        title: format!("Song {n}"),
        artist_mbid: None,
        artist: None,
        artists: Vec::new(),
        artist_credit: None,
        release_mbid: None,
        release: None,
        year: None,
        duration_ms: None,
        art_url: None,
        available: false,
        track_id: None,
        explicit: None,
        position: None,
        other_prints: Vec::new(),
    };
    h.store.detail_page.replace(Some(crate::catalogue_detail::Page::Artist(
        crate::catalogue_detail::ArtistPage {
            artist: crate::catalogue_search::ArtistHit {
                mbid: "bbbbbbbb-0000-4000-8000-000000000001".into(),
                name: "Artist".into(),
                r#type: None,
                country: None,
            },
            albums: Vec::new(),
            candidates: vec![hit(1), hit(2), hit(3)],
            pool: vec![hit(1).mbid, hit(2).mbid, hit(3).mbid],
        },
    )));
    let page = "/v1/artists/bbbbbbbb-0000-4000-8000-000000000001";
    let counts = crate::play_counts::Plays {
        tracks: [("track-1".to_owned(), 7)].into(),
        monthly_listeners: Some(5),
    };
    h.store.play_counts.replace(Some(counts));
    let body: serde_json::Value = serde_json::from_str(&routed_get(&h, &cookie, page).body).unwrap();
    assert_eq!(body["top_tracks"][0]["track_id"], "track-1");
    assert_eq!(body["top_tracks"][0]["plays"], 7);
    assert!(body["top_tracks"][1].get("plays").is_none());
    assert_eq!(body["artist"]["monthly_listeners"], 5);
    assert_eq!(body["artist"]["name"], "Artist");
    // Counts are decoration: a store failure drops them and keeps the page.
    h.store.play_counts.replace(None);
    let response = routed_get(&h, &cookie, page);
    assert_eq!(response.status, 200, "{}", response.body);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    assert!(body["top_tracks"][0].get("plays").is_none());
    assert!(body["artist"].get("monthly_listeners").is_none());
}

#[test]
fn a_shown_song_keeps_its_play_and_count_whatever_the_artists_song_list_holds() {
    const ARTIST: &str = "bbbbbbbb-0000-4000-8000-000000000001";
    let (h, cookie, _) = counts_harness();
    h.store.browser_playable.borrow_mut().push((recording(1), crate::catalogue::Audio { release: Some("held".into()), track_id: Some("track-1".into()), position: None }));
    h.store.play_counts.replace(Some(crate::play_counts::Plays {
        tracks: [("track-1".to_owned(), 7)].into(),
        monthly_listeners: Some(5),
    }));
    // Pages as the cache stores them.
    let cached = |release: &str, year: i16, songs: &[usize]| -> crate::catalogue_detail::Page {
        let tracks: Vec<_> = songs.iter().map(|&n| serde_json::json!([recording(n), release, year])).collect();
        let card = serde_json::json!({
            "mbid": format!("group of {release}"), "title": release, "year": year, "art_url": "",
            "release_mbid": release, "track_count": 1, "original": true,
        });
        serde_json::from_value(serde_json::json!({ "Artist": {
            "artist": { "mbid": ARTIST, "name": "Artist" }, "albums": [card], "tracks": tracks, "pool": null,
        } })).unwrap()
    };
    h.store.detail_page.replace(Some(cached("missing", 2015, &[2, 1])));
    h.store.playable_page.replace(Some(cached("held", 1990, &[1])));
    let check = |case: &str, query: &str, cards: &[&str]| {
        let response = routed_get(&h, &cookie, &format!("/v1/artists/{ARTIST}{query}"));
        assert_eq!(response.status, 200, "{case}: {}", response.body);
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        let song = &body["top_tracks"][0];
        assert_eq!((song["mbid"].as_str(), song["track_id"].as_str(), song["plays"].as_i64()), (Some(recording(1).as_str()), Some("track-1"), Some(7)), "{case}");
        assert_eq!(body["artist"]["monthly_listeners"], 5, "{case}");
        let shown: Vec<_> = body["albums"].as_array().unwrap().iter().map(|card| card["release_mbid"].as_str().unwrap()).collect();
        assert_eq!(shown, cards, "{case}");
    };
    let list = |songs: Vec<String>| h.store.artist_recordings.borrow_mut().insert(ARTIST.into(), songs);
    list(vec![recording(1), recording(2)]);
    check("missing music hidden", "?playable=1", &["held"]);
    check("missing music shown", "", &["missing", "held"]);
    // How many times the member's copies are read. A list at its limit lacks songs, so then the
    // artist's other lists are asked about too.
    let reads = |list_len: usize, query: &str, cards: &[&str]| -> usize {
        list((100..100 + list_len).map(recording).collect());
        h.store.playable_reads.borrow_mut().clear();
        check(&format!("{list_len} songs listed{query}"), query, cards);
        h.store.playable_reads.borrow().len()
    };
    for (query, cards) in [("?playable=1", &["held"][..]), ("", &["missing", "held"])] {
        assert_eq!(reads(50_000, query, cards), 1);
    }
    assert_eq!(reads(49_999, "", &["missing", "held"]), 1);
    // More copies than one read returns, so the artist's releases are asked for as well, then
    // the page's own songs.
    let elsewhere = |n| (recording(1), crate::catalogue::Audio { release: Some(format!("elsewhere {n}")), track_id: Some(format!("copy-{n}")), position: None });
    h.store.browser_playable.borrow_mut().extend((0..40_000).map(elsewhere));
    assert_eq!(reads(49_999, "", &["missing", "held"]), 3);
    // If one of those fails, the page shows what the reads before it found. Without the first,
    // it has no cards of the member's own, but its songs still play.
    for (failed, cards) in [(&[1][..], &["missing", "held"][..]), (&[2], &["missing", "held"]), (&[1, 2], &["missing", "held"]), (&[0], &["missing"]), (&[0, 2], &["missing"])] {
        h.store.failed_playable_reads.replace(failed.to_vec());
        assert_eq!(reads(49_999, "", cards), 3, "{failed:?}");
    }
    // With missing music hidden the page can't stand without the member's songs, and neither
    // page can without any read.
    for (failed, query) in [(&[0][..], "?playable=1"), (&[0, 1], "")] {
        h.store.failed_playable_reads.replace(failed.to_vec());
        h.store.playable_reads.borrow_mut().clear();
        assert_eq!(routed_get(&h, &cookie, &format!("/v1/artists/{ARTIST}{query}")).status, 503, "{failed:?}{query}");
    }
    h.store.failed_playable_reads.borrow_mut().clear();
    h.store.browser_playable.borrow_mut().truncate(1);
    // The copy is found by its release, or as a song that another artist's release has too.
    for (list, found) in [(ArtistList::Releases, "held".to_owned()), (ArtistList::SharedSongs, recording(1))] {
        h.store.artist_lists.replace([(list, vec![found])].into());
        assert_eq!(reads(50_000, "?playable=1", &["held"]), 1, "{list:?}");
    }
    // Or in the pages of all the artist's songs. An artist with too many has none, and the
    // list of shared songs can time out. The songs their page shows are still checked.
    let full = || (100..50_100).map(recording).collect::<Vec<_>>();
    let page = ArtistList::SongPage;
    for (case, lists) in [
        ("first page", vec![(page(0), vec![recording(1)])]),
        ("second page", vec![(page(0), full()), (page(1), vec![recording(1)])]),
        ("past the last page", (0..4).map(|n| (page(n), full())).chain([(ArtistList::SharedSongs, vec![recording(1)])]).collect()),
        ("too many songs", vec![(page(0), vec![]), (ArtistList::Releases, vec!["other".into()])]),
        ("no list", vec![]),
    ] {
        h.store.artist_lists.replace(lists.into_iter().collect());
        for (query, cards) in [("?playable=1", &["held"][..]), ("", &["missing", "held"])] {
            assert_eq!(reads(50_000, query, cards), 1, "{case}{query}");
        }
    }
    // With too many songs, a song held only on a release the mirror doesn't know is in one of
    // the blocks. They are asked one at a time, and end at one that fails or is cut short.
    let block = |n| (ArtistList::SongBlock(n), vec![recording(60_000 + n)]);
    let last = |n, songs: Vec<String>| (ArtistList::SongBlock(n), songs);
    for (case, blocks, count) in [
        ("last block", (0..15).map(block).chain([last(15, vec![recording(1)])]).collect::<Vec<_>>(), 17),
        ("a block fails", vec![block(0), last(1, vec![recording(1)]), block(3)], 3),
        ("a block is cut short", vec![last(0, full().into_iter().skip(1).chain([recording(1)]).collect()), block(1)], 2),
    ] {
        h.store.artist_lists.replace(blocks.into_iter().chain([(page(0), vec![])]).collect());
        for (query, cards) in [("?playable=1", &["held"][..]), ("", &["missing", "held"])] {
            assert_eq!(reads(50_000, query, cards), count, "{case}{query}");
        }
    }
    // One that can't be asked leaves the songs before it, and a full answer needs no more.
    h.store.artist_lists.replace([(page(0), vec![]), (ArtistList::SharedSongs, vec![recording(1)]), block(0), block(1)].into());
    h.store.failed_playable_reads.replace(vec![1]);
    assert_eq!(reads(50_000, "?playable=1", &["held"]), 2);
    h.store.failed_playable_reads.borrow_mut().clear();
    h.store.browser_playable.borrow_mut().extend((0..40_000).map(elsewhere));
    assert_eq!(reads(50_000, "", &["missing", "held"]), 2);
    h.store.browser_playable.borrow_mut().truncate(1);
    // The list is cached apart from the page.
    list(vec![recording(9)]);
    check("the list lacks the song", "", &["missing", "held"]);
    h.store.artist_failures.borrow_mut().insert(ARTIST.into());
    check("the list cannot be read", "", &["missing", "held"]);
    h.store.playable_page_fails.set(true);
    check("the playable cards cannot be read", "", &["missing"]);
}

fn seed_daylist(h: &Harness, listened: std::ops::RangeInclusive<usize>) {
    for n in listened {
        let artist = format!("cccccccc-0000-4000-8000-{:012}", n.min(10).div_ceil(2));
        h.store.catalogue_tracks.borrow_mut().push(crate::catalogue::TrackDbRow {
            release_mbid: CAT_RELEASE.into(),
            recording_mbid: recording(n),
            title: format!("Song {n}"),
            duration_ms: None,
            medium_no: Some(1),
            track_no: Some(1),
            release_title: "Album".into(),
            artist_mbid: Some(artist.clone()),
            artist_name: Some(format!("Artist {}", &artist[artist.len() - 1..])),
        });
        h.store.browser_playable.borrow_mut().push((recording(n), crate::catalogue::Audio { release: None, track_id: Some(format!("new-{n}")), position: None }));
        let play = |days: u64| crate::daylist_plan::Play {
            track_id: format!("old-{n}"),
            mbid: recording(n),
            recorded_at: i64::try_from(NOW - days * 86_400).unwrap(),
        };
        h.store.daylist_events.borrow_mut().extend([play(1), play(2)]);
    }
}

#[test]
fn daylist_needs_a_session_a_valid_offset_and_enough_playable_history() {
    let (h, cookie, secret) = counts_harness();
    let path = "/v1/me/daylist?utc_offset=0";
    assert_eq!(h.call_full("GET", path, None, None, None).status, 401);
    for bad in ["", "?utc_offset=841", "?utc_offset=-841", "?utc_offset=x", "?utc_offset=+60", "?utc_offset=60&a=1", "?offset=60"] {
        let response = routed_get(&h, &cookie, &format!("/v1/me/daylist{bad}"));
        assert_eq!(response.status, 422, "{bad}");
    }
    let reason = |response: &Response| {
        assert_eq!(response.status, 200, "{}", response.body);
        assert!(response.extra_headers.contains(&("cache-control".into(), "private, no-store".into())));
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        (body["reason"].clone(), body["tracks"].as_array().unwrap().len())
    };
    assert_eq!(reason(&routed_get(&h, &cookie, path)), (serde_json::json!("no_history"), 0));
    // NOW is 22:13 UTC on a Tuesday: the night slot that began at 22:00.
    assert_eq!(h.store.daylist_reads.borrow()[0].1, i64::try_from(NOW).unwrap() - 800);

    seed_daylist(&h, 1..=7);
    assert_eq!(reason(&routed_get(&h, &cookie, path)), (serde_json::json!("not_enough_history"), 0));
    // Twelve songs by five artists: the cap of two each leaves ten.
    seed_daylist(&h, 8..=12);
    let response = routed_get(&h, &cookie, path);
    assert_eq!(reason(&response), (serde_json::Value::Null, 10));
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(body["slot"], "2023-11-14-night");
    assert_eq!(body["title"], "Tuesday night");
    assert!(body["subtitle"].as_str().unwrap().ends_with(" and more"));
    let first = &body["tracks"][0];
    assert_eq!(first["available"], true);
    assert!(first["track_id"].as_str().unwrap().starts_with("new-"));
    // Another timezone is another slot: 09:13 the next morning at +660.
    let body: serde_json::Value =
        serde_json::from_str(&routed_get(&h, &cookie, "/v1/me/daylist?utc_offset=660").body).unwrap();
    assert_eq!(body["slot"], "2023-11-15-morning");
    // An API key never reads it.
    let bearer = Request {
        method: "GET".into(),
        path: "/v1/me/daylist?utc_offset=0".into(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 404);
}

#[test]
fn daylist_stays_empty_and_unread_while_tailored_recommendations_is_off() {
    let (h, cookie, _) = counts_harness();
    seed_daylist(&h, 1..=12);
    let path = "/v1/me/daylist?utc_offset=0";
    h.store
        .member_settings
        .borrow_mut()
        .entry("user-plays-1".into())
        .or_default()
        .tailored_recommendations = false;
    let response = routed_get(&h, &cookie, path);
    assert_eq!(response.status, 200, "{}", response.body);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(body["reason"], "tailored_off");
    assert_eq!(body["tracks"].as_array().unwrap().len(), 0);
    assert!(h.store.daylist_reads.borrow().is_empty(), "history was read while tailored recommendations is off");
}
