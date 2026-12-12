#[test]
fn member_settings_default_on_and_follow_the_member() {
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let call = |method: &str, body: Option<&str>, cookie: Option<String>, origin: Option<&str>| {
        h.call_full(method, "/v1/me/settings", body.map(str::to_string), cookie, origin)
    };
    let shown = |response: Response| {
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str::<serde_json::Value>(&response.body).unwrap()["show_unavailable"].clone()
    };
    assert_eq!(call("GET", None, None, None).status, 401);
    assert_eq!(shown(call("GET", None, Some(cookie.clone()), None)), true);
    // A write needs the exact Origin and a strict body.
    assert_eq!(call("PUT", Some(r#"{"show_unavailable":false}"#), Some(cookie.clone()), None).status, 401);
    for bad in ["[false]", r#"{"show_unavailable":"no"}"#, r#"{"show_unavailable":false,"x":1}"#, "{}"] {
        let response = call("PUT", Some(bad), Some(cookie.clone()), Some(ORIGIN));
        assert_eq!(response.status, 422, "{bad}");
    }
    let off = call("PUT", Some(r#"{"show_unavailable":false}"#), Some(cookie.clone()), Some(ORIGIN));
    assert_eq!(shown(off), false);
    assert_eq!(shown(call("GET", None, Some(cookie.clone()), None)), false);
    let on = call("PUT", Some(r#"{"show_unavailable":true}"#), Some(cookie.clone()), Some(ORIGIN));
    assert_eq!(shown(on), true);
    // An API key never reads or writes it.
    let bearer = Request {
        method: "GET".into(),
        path: "/v1/me/settings".into(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 404);
}

#[test]
fn member_settings_save_part_at_a_time_and_refuse_bad_values() {
    let (h, cookie, _) = play_bearer_harness("library:read", false);
    let call = |method: &str, body: &str| {
        h.call_full(method, "/v1/me/settings", Some(body.to_string()), Some(cookie.clone()), Some(ORIGIN))
    };
    let put = |body: &str| call("PUT", body);
    let json = |response: Response| {
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str::<serde_json::Value>(&response.body).unwrap()
    };
    let read = json(h.call_full("GET", "/v1/me/settings", None, Some(cookie.clone()), None));
    assert_eq!(
        read,
        serde_json::json!({
            "show_unavailable": true, "tailored_recommendations": true, "streaming_quality": "auto",
            "mono_audio": false, "country": null, "birthday": null, "gender": null,
            "email_news": false, "email_new_music": false, "autoplay": true,
        })
    );
    let saved = json(put(r#"{"country":"NZ","birthday":"2000-02-29","gender":"non_binary","tailored_recommendations":false}"#));
    assert_eq!(saved["country"], "NZ");
    assert_eq!(saved["birthday"], "2000-02-29");
    assert_eq!(saved["gender"], "non_binary");
    assert_eq!(saved["tailored_recommendations"], false);
    // A later partial write keeps everything it does not name; null clears a profile field.
    let next = json(put(r#"{"mono_audio":true,"streaming_quality":"data_saver","country":null}"#));
    assert_eq!((next["mono_audio"].clone(), next["streaming_quality"].clone()), (true.into(), "data_saver".into()));
    assert_eq!((next["country"].clone(), next["birthday"].clone()), (serde_json::Value::Null, "2000-02-29".into()));
    assert_eq!(next["tailored_recommendations"], false);
    // Autoplay saves alone and leaves the other choices as they were.
    let off = json(put(r#"{"autoplay":false}"#));
    assert_eq!((off["autoplay"].clone(), off["mono_audio"].clone()), (false.into(), true.into()));
    let next = json(put(r#"{"mono_audio":false}"#));
    assert_eq!(next["autoplay"], false);
    for bad in [
        r#"{"country":"nz"}"#,
        r#"{"country":"NZL"}"#,
        r#"{"birthday":"2000-02-30"}"#,
        r#"{"birthday":"1899-12-31"}"#,
        r#"{"birthday":"2999-01-01"}"#,
        r#"{"birthday":"2000-2-3"}"#,
        r#"{"gender":"other"}"#,
        r#"{"streaming_quality":"hifi"}"#,
        r#"{"mono_audio":null}"#,
        r#"{"autoplay":null}"#,
        r#"{"email_news":"yes"}"#,
        r#"{"theme":"dark"}"#,
    ] {
        assert_eq!(put(bad).status, 422, "{bad}");
    }
    assert_eq!(json(h.call_full("GET", "/v1/me/settings", None, Some(cookie.clone()), None)), next);
}

#[test]
fn taste_exclusions_are_idempotent_capped_and_private_to_the_member() {
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let path = "/v1/me/taste-exclusions";
    let call = |method: &str, body: Option<&str>, origin: Option<&str>| {
        h.call_full(method, path, body.map(str::to_string), Some(cookie.clone()), origin)
    };
    let json = |response: Response| {
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str::<serde_json::Value>(&response.body).unwrap()
    };
    assert_eq!(h.call_full("GET", path, None, None, None).status, 401);
    assert_eq!(call("PUT", Some(r#"{"kind":"track","target_id":"t1"}"#), None).status, 401);
    assert_eq!(json(call("GET", None, None))["items"], serde_json::json!([]));
    let first = json(call("PUT", Some(r#"{"kind":"track","target_id":"t1"}"#), Some(ORIGIN)));
    assert_eq!((first["kind"].clone(), first["target_id"].clone()), ("track".into(), "t1".into()));
    // Replay keeps the first created_at.
    let again = json(call("PUT", Some(r#"{"kind":"track","target_id":"t1"}"#), Some(ORIGIN)));
    assert_eq!(again["created_at"], first["created_at"]);
    json(call("PUT", Some(r#"{"kind":"playlist","target_id":"p1"}"#), Some(ORIGIN)));
    assert_eq!(json(call("GET", None, None))["items"].as_array().unwrap().len(), 2);
    for bad in [
        r#"{"kind":"album","target_id":"x"}"#,
        r#"{"kind":"track","target_id":""}"#,
        r#"{"kind":"track","target_id":"a\nb"}"#,
        r#"{"kind":"track"}"#,
        r#"["track","x"]"#,
    ] {
        assert_eq!(call("PUT", Some(bad), Some(ORIGIN)).status, 422, "{bad}");
        assert_eq!(call("DELETE", Some(bad), Some(ORIGIN)).status, 422, "{bad}");
    }
    assert_eq!(json(call("DELETE", Some(r#"{"kind":"track","target_id":"t1"}"#), Some(ORIGIN)))["cleared"], true);
    assert_eq!(json(call("DELETE", Some(r#"{"kind":"track","target_id":"t1"}"#), Some(ORIGIN)))["cleared"], false);
    // The cap refuses a new row but still answers a replay.
    for i in 0..999 {
        let body = format!(r#"{{"kind":"track","target_id":"fill-{i}"}}"#);
        assert_eq!(call("PUT", Some(&body), Some(ORIGIN)).status, 200);
    }
    assert_eq!(call("PUT", Some(r#"{"kind":"track","target_id":"over"}"#), Some(ORIGIN)).status, 422);
    assert_eq!(call("PUT", Some(r#"{"kind":"track","target_id":"fill-0"}"#), Some(ORIGIN)).status, 200);
    let bearer = Request {
        method: "GET".into(),
        path: path.into(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 404);
}

#[test]
fn account_export_needs_a_cookie_session_and_is_rate_limited() {
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let request = |cookie: Option<String>, origin: Option<&str>, authorization: Option<String>| Request {
        method: "POST".into(),
        path: "/v1/me/export".into(),
        cookie,
        origin: origin.map(str::to_string),
        authorization,
        stripe_signature: None,
        body: Vec::new(),
    };
    let build = |req: &Request| block_on(account_export::build(&h.ctx(), req));
    assert_eq!(build(&request(None, Some(ORIGIN), None)).err().unwrap().status, 401);
    assert_eq!(build(&request(Some(cookie.clone()), None, None)).err().unwrap().status, 401);
    assert_eq!(
        build(&request(None, None, Some(format!("Bearer {secret}")))).err().unwrap().status,
        404
    );
    h.call_full(
        "PUT",
        "/v1/me/taste-exclusions",
        Some(r#"{"kind":"track","target_id":"t1"}"#.into()),
        Some(cookie.clone()),
        Some(ORIGIN),
    );
    let ok = request(Some(cookie.clone()), Some(ORIGIN), None);
    let archive = build(&ok).ok().unwrap();
    assert!(archive.filename.starts_with("nntune-data-") && archive.filename.ends_with(".zip"));
    assert_eq!(&archive.bytes[..4], b"PK\x03\x04");
    assert!(String::from_utf8_lossy(&archive.bytes).contains("\"target_id\": \"t1\""));
    for _ in 0..2 {
        assert!(build(&ok).is_ok());
    }
    let refused = build(&ok).err().unwrap();
    assert_eq!((refused.status, refused.retry_after), (429, Some(3600)));
}

#[test]
fn playable_reads_search_and_filter_only_what_the_member_can_play() {
    const OWNED: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const OTHER: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    const SECOND: &str = "aaaaaaaa-0000-4000-8000-000000000003";
    let (mut h, cookie, _) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    seed_catalogue(&h);
    h.store.browser_playback_armed.set(true);
    for (mbid, track_id) in [(OWNED, "track-1"), (SECOND, "track-2")] {
        h.store.browser_playable.borrow_mut().push((mbid.into(), crate::catalogue::Audio { release: None, track_id: Some(track_id.into()) }));
    }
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
    };
    h.store.search_results.replace(crate::catalogue_search::SearchResults {
        tracks: vec![hit(OTHER), hit(OWNED), hit(SECOND)],
        ..Default::default()
    });
    let get = |path: &str| {
        let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
        let path = crate::worker_entry::route_path(worker::Method::Get, path.split('?').next().unwrap().into(), url);
        h.call_full("GET", &path, None, Some(cookie.clone()), Some(ORIGIN))
    };
    // The search reads a wide page of the shared mirror search, asks about the recordings that
    // page found and nothing else (never the whole catalogue), and keeps the playable ones.
    let tracks = |response: Response| {
        assert_eq!(response.status, 200, "{}", response.body);
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        body["tracks"].as_array().unwrap().iter().map(|t| (t["mbid"].as_str().unwrap().to_owned(), t["track_id"].as_str().map(str::to_owned))).collect::<Vec<_>>()
    };
    // The playable set comes out of a hash map, so its order is not fixed.
    let sorted = |only: &Option<Vec<String>>| {
        let mut only = only.clone().unwrap();
        only.sort();
        only
    };
    let playable = |mbid: &str, id: &str| (mbid.to_owned(), Some(id.to_owned()));
    assert_eq!(tracks(get("/v1/search?q=time&playable=1")), [playable(OWNED, "track-1"), playable(SECOND, "track-2")]);
    assert_eq!(*h.store.search_limits.borrow(), [crate::catalogue_search::PLAYABLE_WINDOW]);
    assert_eq!(*h.store.playable_reads.borrow(), [Some(vec![OTHER.to_owned(), OWNED.to_owned(), SECOND.to_owned()])]);
    // The page is trimmed to the limit asked for, after the unplayable rows are dropped.
    assert_eq!(tracks(get("/v1/search?q=time&limit=1&playable=1")), [playable(OWNED, "track-1")]);
    assert!(h.store.playable_reads.borrow().iter().all(Option::is_some), "search asked for the whole playable catalogue");
    // Without the flag the page is the limit asked for and every row stays, marked.
    assert_eq!(get("/v1/search?q=time").status, 200);
    assert_eq!(h.store.search_limits.borrow()[2], 10);
    // Typeahead reads the shared cached part, then asks about only its tracks.
    let suggestion = |mbid: &str| crate::catalogue_suggest::Suggestion {
        kind: crate::catalogue_suggest::Kind::Track,
        title: "Time".into(),
        subtitle: "Song".into(),
        art_url: None,
        album_mbid: None,
        available: Some(false),
        artists: Vec::new(),
        artist_credit: None,
        explicit: None,
        mbid: mbid.into(),
    };
    h.store.suggestions.replace(vec![suggestion(OTHER), suggestion(OWNED)]);
    let suggested = |response: Response| {
        assert_eq!(response.status, 200, "{}", response.body);
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        body["items"].as_array().unwrap().iter().map(|t| t["mbid"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(suggested(get("/v1/search/suggest?q=time&playable=1")), [OWNED]);
    assert_eq!(h.store.playable_reads.borrow().last(), Some(&Some(vec![OTHER.to_owned(), OWNED.to_owned()])));
    assert_eq!(suggested(get("/v1/search/suggest?q=time")), [OWNED, OTHER]);
    // Artist and album pages take the flag through `route_path`; anything else is refused.
    // An artist page asks about the artist's own recordings and scopes the mirror read to the playable ones.
    let page = "/v1/artists/bbbbbbbb-0000-4000-8000-000000000001";
    h.store.artist_recordings.replace(vec![OTHER.to_owned(), OWNED.to_owned(), SECOND.to_owned()]);
    assert_eq!(get(&format!("{page}?playable=1")).status, 404);
    assert_eq!(sorted(&h.store.catalogue_only.borrow()[0]), [OWNED, SECOND]);
    assert_eq!(h.store.playable_reads.borrow().last(), Some(&Some(vec![OTHER.to_owned(), OWNED.to_owned(), SECOND.to_owned()])));
    assert_eq!(get(&format!("{page}?playable=2")).status, 422);
    // An album page keeps only the rows the member can play.
    let row = |mbid: &str, no: i16| crate::catalogue_detail::AlbumTrack {
        mbid: mbid.into(),
        title: format!("Song {no}"),
        medium_no: 1,
        track_no: no,
        duration_ms: None,
        artist: None,
        artist_mbid: None,
        release_mbid: "bbbbbbbb-0000-4000-8000-000000000002".into(),
        available: false,
        track_id: None,
        other_version: false,
        explicit: None,
    };
    h.store.detail_page.replace(Some(crate::catalogue_detail::Page::Album(crate::catalogue_detail::AlbumPage {
        album: crate::catalogue_detail::AlbumInfo {
            hit: crate::catalogue_search::AlbumHit {
                mbid: "bbbbbbbb-0000-4000-8000-000000000003".into(),
                title: "Album".into(),
                r#type: None,
                year: None,
                artist_mbid: None,
                artist: None,
                art_url: String::new(),
            },
            release_mbid: None,
        },
        requested: None,
        editions: vec![crate::catalogue_detail::Edition {
            releases: vec!["bbbbbbbb-0000-4000-8000-000000000002".into()],
            title: "Album".into(),
            year: None,
            countries: Vec::new(),
            tracks: vec![row(OTHER, 1), row(OWNED, 2)],
        }],
        group: Vec::new(),
    })));
    let album = "/v1/release-groups/bbbbbbbb-0000-4000-8000-000000000003";
    let mbids = |response: Response| {
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        body["tracks"].as_array().unwrap().iter().map(|t| t["mbid"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    assert_eq!(mbids(get(album)), [OTHER, OWNED]);
    assert_eq!(mbids(get(&format!("{album}?playable=1"))), [OWNED]);
    // An album page is read unscoped and shared; only its own recordings are asked about.
    assert_eq!(h.store.catalogue_only.borrow().last(), Some(&None));
    assert_eq!(sorted(h.store.playable_reads.borrow().last().unwrap()), [OWNED, OTHER].map(str::to_owned));
    assert!(h.store.playable_reads.borrow().iter().all(Option::is_some), "a page asked for the whole playable catalogue");
    // Browser playback off: the flag is ignored, so the mirror is read for the limit asked for, not
    // the wide window, and no row is dropped or moved up from beyond it.
    h.store.browser_playback_armed.set(false);
    assert_eq!(get("/v1/search?q=time&limit=2&playable=1").status, 200);
    assert_eq!(h.store.search_limits.borrow().last(), Some(&2));
    // An artist page then reads unscoped, with no recording list asked for.
    let asked = h.store.playable_reads.borrow().len();
    get(&format!("{page}?playable=1"));
    assert_eq!(h.store.catalogue_only.borrow().last(), Some(&None));
    assert_eq!(h.store.playable_reads.borrow().len(), asked);
}
