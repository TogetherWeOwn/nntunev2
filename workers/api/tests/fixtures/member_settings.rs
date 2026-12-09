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
    assert_eq!(get("/v1/search/suggest?q=time&playable=1").status, 200);
    assert_eq!(sorted(&h.store.catalogue_only.borrow()[0]), [OWNED, SECOND]);
    // Artist and album pages take the flag through `route_path`; anything else is refused.
    let page = "/v1/artists/bbbbbbbb-0000-4000-8000-000000000001";
    assert_eq!(get(&format!("{page}?playable=1")).status, 404);
    assert_eq!(sorted(&h.store.catalogue_only.borrow()[1]), [OWNED, SECOND]);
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
    // Browser playback off: no row is dropped as unplayable, and the page is still the limit asked for.
    h.store.browser_playback_armed.set(false);
    assert_eq!(tracks(get("/v1/search?q=time&limit=2&playable=1")).len(), 2);
}
