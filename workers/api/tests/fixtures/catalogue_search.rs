
#[test]
fn search_marks_what_each_caller_can_play() {
    const OWNED: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const SERVICE_ONLY: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    let (mut h, cookie, secret) = play_bearer_harness("library:read", false);
    h.config = h.config.with_headless_playback(true);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    seed_catalogue(&h);
    let sample = h.store.catalogue_tracks.borrow()[0].clone();
    let hit = |mbid: &str| crate::catalogue_search::TrackHit {
        mbid: mbid.into(),
        title: "Time".into(),
        artist_mbid: None,
        artist: None,
        artists: vec![],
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
    h.store.search_results.replace(crate::catalogue_search::SearchResults {
        tracks: vec![hit(OWNED), hit(SERVICE_ONLY)],
        ..Default::default()
    });
    h.store.track_shared_audio.borrow_mut().insert(OWNED.into());
    let member = |path: &str| h.call_full("GET", path, None, Some(cookie.clone()), Some(ORIGIN));
    let bearer = |path: &str| {
        let req = Request {
            method: "GET".into(),
            path: path.into(),
            cookie: None,
            origin: None,
            authorization: Some(format!("Bearer {secret}")),
            stripe_signature: None,
            body: Vec::new(),
        };
        block_on(handle(&h.ctx(), &req))
    };
    let flags = |response: Response| {
        assert_eq!(response.status, 200, "{}", response.body);
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(body["query"], "time");
        body["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|track| (track["mbid"].as_str().unwrap().to_owned(), track["available"].as_bool().unwrap()))
            .collect::<Vec<_>>()
    };
    // Playable tracks come first, whatever the order the mirror ranked them in.
    let order = |playable: &str, other: &str| [(playable.to_owned(), true), (other.to_owned(), false)];
    let path = "/v1/search?q=time";
    assert_eq!(h.call_full("GET", path, None, None, Some(ORIGIN)).status, 401);
    assert_eq!(member("/v1/search?q=t").status, 422);
    assert_eq!(flags(member(path)), order(OWNED, SERVICE_ONLY));
    assert_eq!(flags(bearer(path)), order(OWNED, SERVICE_ONLY));

    let credential = block_on(h.store.native_credentials_for_user("user-plays-1")).unwrap()[0]
        .record
        .id
        .clone();
    h.store.service_catalogue.credential.replace(Some(credential));
    let published = TrackDbRow {
        recording_mbid: SERVICE_ONLY.into(),
        ..sample
    };
    h.store.service_catalogue.rows.replace(vec![published]);
    assert_eq!(flags(bearer(path)), order(SERVICE_ONLY, OWNED));
    assert_eq!(flags(member(path)), order(OWNED, SERVICE_ONLY));
}

#[test]
fn search_query_string_follows_the_documented_contract() {
    use crate::catalogue_search::parse_search_query as parse;
    let all = parse("q=Pink%20%20Floyd").unwrap();
    assert_eq!((all.q.as_str(), all.limit), ("Pink Floyd", 10));
    assert!(all.artists && all.albums && all.tracks);
    // Separate accents are the same query, cache entry and length as one-character ones.
    let accents = parse("q=De%CC%81ja%CC%80").unwrap();
    assert_eq!((accents.q.as_str(), accents.text.as_str()), ("Déjà", "Déjà"));
    assert_eq!(accents.cache_key(), parse("q=D%C3%A9j%C3%A0").unwrap().cache_key());
    assert!(parse(&format!("q={}", "e%CC%81".repeat(100))).is_some());
    let some = parse("q=ab&type=album&type=track&limit=25").unwrap();
    assert!(!some.artists && some.albums && some.tracks);
    assert_eq!(some.limit, 25);
    let tagged = parse("q=Artist%3A%22Taylor+Swift%22++year%3A2019+lover+foo%3Abar").unwrap();
    assert_eq!(tagged.q, "Artist:\"Taylor Swift\" year:2019 lover foo:bar");
    assert_eq!((tagged.text.as_str(), tagged.filters.artist.as_deref()), ("lover foo:bar", Some("Taylor Swift")));
    assert_eq!(tagged.filters.years, Some((2019, 2019)));
    let kinds = parse("q=genre%3A%22Hip+Hop%22+label%3Awarp+lover").unwrap();
    assert_eq!((kinds.filters.genre.as_deref(), kinds.filters.label.as_deref()), (Some("Hip Hop"), Some("warp")));
    assert_eq!(kinds.text, "lover");
    assert_ne!(kinds.cache_key(), parse("q=lover").unwrap().cache_key());
    assert_ne!(kinds.cache_key(), parse("q=genre%3A%22Hip+Hop%22+lover").unwrap().cache_key());
    // The cache key follows what is searched: the same tags in another case or order share it.
    let reordered = parse("q=lover+foo%3Abar+YEAR%3A2019+artist%3A%22Taylor+Swift%22").unwrap();
    assert_eq!(tagged.cache_key(), reordered.cache_key());
    assert_ne!(tagged.cache_key(), parse("q=lover+foo%3Abar").unwrap().cache_key());
    let pattern = crate::catalogue_search::like_pattern;
    assert_eq!(pattern("Anti-Hero"), "anti_hero");
    assert_eq!(pattern("Short n' Sweet"), "short n_ sweet");
    // The LIKE pattern takes any character where the exact one then takes only the mark's spellings.
    assert_eq!(pattern("A&B"), "a_b");
    let exact = crate::catalogue_search::exact_pattern;
    assert_eq!(exact("A&B").as_deref(), Some(r"a[\&＆]b"));
    assert_eq!(exact("anti hero"), None);
    let long = format!("q={}", "x".repeat(101));
    for bad in [
        "", "q=a", "q=ab&q=cd", "q=ab&type=label", "q=ab&limit=0", "q=ab&limit=26",
        "q=ab&limit=%2B5", "q=ab&offset=1", "q=ab%00", &long,
    ] {
        assert_eq!(parse(bad), None, "{bad}");
    }
}

#[test]
fn suggest_lists_artists_then_albums_then_playable_tracks() {
    const OWNED: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    let (h, cookie, _) = play_bearer_harness("library:read", false);
    seed_catalogue(&h);
    let item = |kind: &str, mbid: &str| serde_json::json!({"kind": kind, "mbid": mbid, "title": "T", "subtitle": ""});
    let other = "aaaaaaaa-0000-4000-8000-000000000002";
    h.store.suggestions.replace(
        serde_json::from_value(serde_json::json!([item("artist", "artist-1"), item("track", other), item("track", OWNED)]))
            .unwrap(),
    );
    h.store.track_shared_audio.borrow_mut().insert(OWNED.into());
    // Through `route_path`, as the Worker sees it: the runtime path arrives without its query.
    let get = |path: &str, cookie: Option<String>| {
        let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
        let path = crate::worker_entry::route_path(worker::Method::Get, path.split('?').next().unwrap().into(), url);
        h.call_full("GET", &path, None, cookie, Some(ORIGIN))
    };
    assert_eq!(get("/v1/search/suggest?q=ti", None).status, 401);
    assert_eq!(get("/v1/search/suggest?q=t", Some(cookie.clone())).status, 422);
    let response = get("/v1/search/suggest?q=%20TI", Some(cookie));
    assert_eq!(response.status, 200, "{}", response.body);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(body["query"], "ti");
    let items: Vec<_> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["kind"].as_str().unwrap(), i["mbid"].as_str().unwrap(), i["available"].as_bool()))
        .collect();
    assert_eq!(
        items,
        [
            ("artist", "artist-1", None),
            ("track", OWNED, Some(true)),
            ("track", "aaaaaaaa-0000-4000-8000-000000000002", Some(false)),
        ]
    );
}

#[test]
fn lyrics_search_needs_three_words_and_keeps_rank_order_with_availability() {
    const OWNED: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const OTHER: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    let (h, cookie, _) = play_bearer_harness("library:read", false);
    seed_catalogue(&h);
    let hit = |mbid: &str| crate::lyrics_search::LyricsHit {
        track: crate::catalogue_search::TrackHit {
            mbid: mbid.into(),
            title: "Time".into(),
            artist_mbid: None,
            artist: None,
            artists: vec![],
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
        },
        snippet: "a line of the song".into(),
    };
    h.store.lyrics_hits.replace(vec![hit(OTHER), hit(OWNED)]);
    h.store.track_shared_audio.borrow_mut().insert(OWNED.into());
    // Through `route_path`, as the Worker sees it: the runtime path arrives without its query.
    let get = |path: &str, cookie: Option<String>| {
        let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
        let path = crate::worker_entry::route_path(worker::Method::Get, path.split('?').next().unwrap().into(), url);
        h.call_full("GET", &path, None, cookie, Some(ORIGIN))
    };
    let words = "/v1/search/lyrics?q=a+line+of";
    assert_eq!(get(words, None).status, 401);
    for short in ["/v1/search/lyrics", "/v1/search/lyrics?q=a+line", "/v1/search/lyrics?q=a+b+c&limit=11"] {
        assert_eq!(get(short, Some(cookie.clone())).status, 422, "{short}");
    }
    let response = get(words, Some(cookie.clone()));
    assert_eq!(response.status, 200, "{}", response.body);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    let items: Vec<_> = body["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| (i["mbid"].as_str().unwrap(), i["available"].as_bool().unwrap(), i["snippet"].as_str().unwrap()))
        .collect();
    assert_eq!(items, [(OTHER, false, "a line of the song"), (OWNED, true, "a line of the song")]);
    h.store.explicit.replace(HashMap::from([(OWNED.to_owned(), Some(true))]));
    let response = get(words, Some(cookie));
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    let marks: Vec<_> = body["items"].as_array().unwrap().iter().map(|i| i.get("explicit").cloned()).collect();
    assert_eq!(marks, [None, Some(true.into())], "{body}");
}

#[test]
fn explicit_flag_is_added_after_the_catalogue_and_omitted_when_unknown() {
    const KNOWN: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const UNANSWERED: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    let (h, cookie, _) = play_bearer_harness("library:read", false);
    seed_catalogue(&h);
    let hit = |mbid: &str| crate::catalogue_search::TrackHit {
        mbid: mbid.into(),
        title: "Time".into(),
        artist_mbid: None,
        artist: None,
        artists: vec![],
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
    h.store.search_results.replace(crate::catalogue_search::SearchResults {
        tracks: vec![hit(KNOWN), hit(UNANSWERED)],
        ..Default::default()
    });
    let item = |mbid: &str| serde_json::json!({"kind": "track", "mbid": mbid, "title": "T", "subtitle": ""});
    h.store.suggestions.replace(serde_json::from_value(serde_json::json!([item(KNOWN), item(UNANSWERED)])).unwrap());
    h.store.explicit.replace(HashMap::from([
        (KNOWN.to_owned(), Some(true)),
        (UNANSWERED.to_owned(), None),
        (CAT_REC_A.to_owned(), Some(false)),
    ]));
    let get = |path: &str| {
        let response = h.call_full("GET", path, None, Some(cookie.clone()), Some(ORIGIN));
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str::<serde_json::Value>(&response.body).unwrap()
    };
    let explicit = |items: &serde_json::Value| {
        items.as_array().unwrap().iter().map(|item| item.get("explicit").cloned()).collect::<Vec<_>>()
    };
    let expected = [Some(serde_json::json!(true)), None];
    assert_eq!(explicit(&get("/v1/search?q=time")["tracks"]), expected);
    assert_eq!(explicit(&get("/v1/search/suggest?q=ti")["items"]), expected);
    assert_eq!(get(&format!("/v1/tracks/{CAT_REC_A}"))["explicit"], false);
    h.store.explicit.replace(HashMap::new());
    assert_eq!(get(&format!("/v1/tracks/{CAT_REC_A}")).get("explicit"), None);
}

#[test]
fn a_row_found_by_an_editions_title_plays_only_that_editions_copy() {
    const SONG: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const TWO_DISCS: &str = "bbbbbbbb-0000-4000-8000-000000000002";
    const OTHER: &str = "bbbbbbbb-0000-4000-8000-000000000003";
    let (mut h, cookie, _) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    seed_catalogue(&h);
    h.store.browser_playback_armed.set(true);
    // The song repeats on the two-disc release: "Song (Reprise)" is its second position, 2-1.
    h.store.search_results.replace(crate::catalogue_search::SearchResults {
        tracks: vec![crate::catalogue_search::TrackHit {
            mbid: SONG.into(),
            title: "Song (Reprise)".into(),
            artist_mbid: None,
            artist: None,
            artists: vec![],
            artist_credit: None,
            release_mbid: Some(TWO_DISCS.into()),
            release: Some("Two Discs".into()),
            year: None,
            duration_ms: None,
            art_url: None,
            available: false,
            track_id: None,
            explicit: None,
            position: Some((2, 1)),
            other_prints: Vec::new(),
        }],
        ..Default::default()
    });
    let copy = |release: &str, position: (i16, i16), track: &str| {
        let audio = crate::catalogue::Audio { release: Some(release.into()), track_id: Some(track.into()), position: Some(position) };
        h.store.browser_playable.borrow_mut().push((SONG.into(), audio));
    };
    let rows = |path: &str| {
        let response = h.call_full("GET", path, None, Some(cookie.clone()), Some(ORIGIN));
        assert_eq!(response.status, 200, "{}", response.body);
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        (body["tracks"].as_array().unwrap().iter())
            .map(|t| format!("{} {} {} {}", t["title"], t["release_mbid"], t["available"], t["track_id"]))
            .collect::<Vec<_>>()
    };
    let shown = |available: bool, track: &str| {
        vec![format!("\"Song (Reprise)\" \"{TWO_DISCS}\" {available} {track}")]
    };
    // Copies of the song elsewhere (another release, and the first disc of this one) never play
    // the reprise: shown, it asks for this release; hidden, it is not listed.
    copy(OTHER, (1, 1), "t-other");
    copy(TWO_DISCS, (1, 1), "t-first-disc");
    assert_eq!(rows("/v1/search?q=song+reprise"), shown(false, "null"));
    assert_eq!(rows("/v1/search?q=song+reprise&playable=1"), Vec::<String>::new());
    copy(TWO_DISCS, (2, 1), "t-reprise");
    assert_eq!(rows("/v1/search?q=song+reprise"), shown(true, "\"t-reprise\""));
    assert_eq!(rows("/v1/search?q=song+reprise&playable=1"), shown(true, "\"t-reprise\""));
}
