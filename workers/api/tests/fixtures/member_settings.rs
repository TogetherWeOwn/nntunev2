#[test]
fn member_settings_default_on_and_follow_the_member() {
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let call = |method: &str, body: Option<&str>, cookie: Option<String>, origin: Option<&str>| {
        h.call_named(method, "/v1/me/settings", body.map(str::to_string), cookie, origin)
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
        h.call_named(method, "/v1/me/settings", Some(body.to_string()), Some(cookie.clone()), Some(ORIGIN))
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
            "session_binding": current_likes_binding(&h, &cookie),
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
    let mut stored = json(h.call_full("GET", "/v1/me/settings", None, Some(cookie.clone()), None));
    stored.as_object_mut().unwrap().remove("session_binding");
    assert_eq!(stored, next);
}

#[test]
fn taste_exclusions_are_idempotent_capped_and_private_to_the_member() {
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let path = "/v1/me/taste-exclusions";
    let call = |method: &str, body: Option<&str>, origin: Option<&str>| {
        h.call_named(method, path, body.map(str::to_string), Some(cookie.clone()), origin)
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
    h.call_named(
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
        h.store.browser_playable.borrow_mut().push((mbid.into(), crate::catalogue::Audio { release: None, track_id: Some(track_id.into()), position: None }));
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
        position: None,
        other_prints: Vec::new(),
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
    let sorted = |only: &Vec<String>| {
        let mut only = only.clone();
        only.sort();
        only
    };
    let playable = |mbid: &str, id: &str| (mbid.to_owned(), Some(id.to_owned()));
    assert_eq!(tracks(get("/v1/search?q=time&playable=1")), [playable(OWNED, "track-1"), playable(SECOND, "track-2")]);
    assert_eq!(*h.store.search_limits.borrow(), [crate::catalogue_search::PLAYABLE_WINDOW]);
    assert_eq!(*h.store.playable_reads.borrow(), [vec![OTHER.to_owned(), OWNED.to_owned(), SECOND.to_owned()]]);
    // The page is trimmed to the limit asked for, after the unplayable rows are dropped.
    assert_eq!(tracks(get("/v1/search?q=time&limit=1&playable=1")), [playable(OWNED, "track-1")]);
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
        release_mbid: None,
        position: None,
        other_prints: Vec::new(),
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
    assert_eq!(h.store.playable_reads.borrow().last(), Some(&vec![OTHER.to_owned(), OWNED.to_owned()]));
    assert_eq!(suggested(get("/v1/search/suggest?q=time")), [OWNED, OTHER]);
    // Lyrics search keeps to every song the member can play, and says which copy to play.
    let line = |mbid: &str| crate::lyrics_search::LyricsHit { track: hit(mbid), snippet: "a line".into() };
    h.store.lyrics_hits.replace(vec![line(OTHER), line(SECOND)]);
    let lyrics: serde_json::Value = serde_json::from_str(&get("/v1/search/lyrics?q=a+line+of&playable=1").body).unwrap();
    let sung: Vec<_> = lyrics["items"].as_array().unwrap().iter().map(|t| (&t["mbid"], &t["track_id"], &t["available"])).collect();
    assert_eq!(sung, [(&SECOND.into(), &"track-2".into(), &true.into())]);
    // Artist and album pages take the flag through `route_path`; anything else is refused.
    // An artist page asks about the artist's own recordings and scopes the mirror read to the playable ones.
    let page = "/v1/artists/bbbbbbbb-0000-4000-8000-000000000001";
    h.store.artist_recordings.borrow_mut().insert("bbbbbbbb-0000-4000-8000-000000000001".into(), vec![OTHER.to_owned(), OWNED.to_owned(), SECOND.to_owned()]);
    assert_eq!(get(&format!("{page}?playable=1")).status, 404);
    assert_eq!(sorted(h.store.catalogue_only.borrow()[0].as_ref().unwrap()), [OWNED, SECOND]);
    assert_eq!(h.store.playable_reads.borrow().last(), Some(&vec![OTHER.to_owned(), OWNED.to_owned(), SECOND.to_owned()]));
    assert_eq!(get(&format!("{page}?playable=2")).status, 422);
    // An album page keeps only the rows the member can play.
    {
        let mut copies = h.store.browser_playable.borrow_mut();
        let (_, owned) = copies.iter_mut().find(|(id, _)| id == OWNED).unwrap();
        owned.release = Some("bbbbbbbb-0000-4000-8000-000000000002".into());
        owned.position = Some((1, 2));
    }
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
            disambiguation: None,
        },
        requested: None,
        editions: vec![crate::catalogue_detail::Edition {
            release: "bbbbbbbb-0000-4000-8000-000000000002".into(),
            title: "Album".into(),
            year: None,
            countries: Vec::new(),
            disambiguation: None,
            tracks: vec![row(OTHER, 1), row(OWNED, 2)],
        }],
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

#[test]
fn playable_search_and_typeahead_hide_artists_and_albums_with_nothing_to_play() {
    use crate::catalogue_detail::{AlbumInfo, AlbumPage, AlbumTrack, Edition};
    let id = |n: u32| format!("aaaaaaaa-0000-4000-8000-{n:012}");
    let (plays, empty) = (id(11), id(12));
    let (plays_group, empty_group) = (id(21), id(22));
    let (first_release, second_release) = (id(31), id(32));
    let (first_song, second_song, other_song) = (id(41), id(42), id(43));
    let (mut h, cookie, _) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    seed_catalogue(&h);
    h.store.browser_playback_armed.set(true);
    let artist = |mbid: &str| crate::catalogue_search::ArtistHit { mbid: mbid.into(), name: "Artist".into(), r#type: None, country: None };
    let album = |mbid: &str| crate::catalogue_search::AlbumHit {
        mbid: mbid.into(),
        title: "Album".into(),
        r#type: None,
        year: None,
        artist_mbid: None,
        artist: None,
        art_url: format!("/v1/release-groups/{mbid}/art"),
    };
    // Two editions of one album: the member can play a song of the second only.
    let edition = |release: &str, song: &str| Edition {
        release: release.into(),
        title: "Album".into(),
        year: None,
        countries: Vec::new(),
        disambiguation: None,
        tracks: vec![AlbumTrack {
            mbid: song.into(),
            title: "Song".into(),
            medium_no: 1,
            track_no: 1,
            duration_ms: None,
            artist: None,
            artist_mbid: None,
            release_mbid: release.into(),
            available: false,
            track_id: None,
            other_version: false,
            explicit: None,
        }],
    };
    let page = |group: &str, editions: Vec<Edition>| AlbumPage {
        album: AlbumInfo { hit: album(group), release_mbid: None, disambiguation: None },
        requested: None,
        editions,
    };
    h.store.group_pages.replace(vec![
        page(&empty_group, vec![edition(&id(33), &other_song)]),
        page(&plays_group, vec![edition(&first_release, &first_song), edition(&second_release, &second_song)]),
    ]);
    h.store.artist_recordings.borrow_mut().insert(empty.clone(), vec![other_song.clone()]);
    h.store.artist_recordings.borrow_mut().insert(plays.clone(), vec![first_song.clone(), second_song.clone()]);
    h.store.search_results.replace(crate::catalogue_search::SearchResults {
        artists: vec![artist(&empty), artist(&plays)],
        albums: vec![album(&empty_group), album(&plays_group)],
        tracks: Vec::new(),
    });
    let suggestion = |kind, mbid: &str| crate::catalogue_suggest::Suggestion {
        kind,
        title: "Time".into(),
        subtitle: String::new(),
        art_url: None,
        album_mbid: None,
        release_mbid: None,
        position: None,
        other_prints: Vec::new(),
        available: None,
        artists: Vec::new(),
        artist_credit: None,
        explicit: None,
        mbid: mbid.into(),
    };
    use crate::catalogue_suggest::Kind;
    h.store.suggestions.replace(vec![
        suggestion(Kind::Artist, &empty),
        suggestion(Kind::Artist, &plays),
        suggestion(Kind::Album, &empty_group),
        suggestion(Kind::Album, &plays_group),
    ]);
    let get = |path: &str| {
        let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
        let path = crate::worker_entry::route_path(worker::Method::Get, path.split('?').next().unwrap().into(), url);
        let response = h.call_full("GET", &path, None, Some(cookie.clone()), Some(ORIGIN));
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str::<serde_json::Value>(&response.body).unwrap()
    };
    let found = |body: &serde_json::Value, kind: &str| {
        let items = body[kind].as_array().unwrap();
        items.iter().map(|i| (i["mbid"].as_str().unwrap().to_owned(), i["art_url"].as_str().map(str::to_owned))).collect::<Vec<_>>()
    };
    let typed = |body: &serde_json::Value, kind: &str| {
        let items = body["items"].as_array().unwrap().iter();
        items.filter(|i| i["kind"] == kind).map(|i| i["mbid"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    // Nothing is playable: no artist or album is offered, in search or in typeahead.
    let body = get("/v1/search?q=time&playable=1");
    assert_eq!((found(&body, "artists"), found(&body, "albums")), (vec![], vec![]));
    let body = get("/v1/search/suggest?q=time&playable=1");
    assert_eq!((typed(&body, "artist"), typed(&body, "album")), (vec![], vec![]));
    // The same catalogue without the flag keeps every row.
    let body = get("/v1/search?q=time");
    assert_eq!((found(&body, "artists").len(), found(&body, "albums").len()), (2, 2));
    let body = get("/v1/search/suggest?q=time");
    assert_eq!((typed(&body, "artist").len(), typed(&body, "album").len()), (2, 2));
    // One song of the second edition is playable: its artist and album stay, shown by that edition.
    let release = Some(second_release.clone());
    h.store.browser_playable.borrow_mut().push((second_song.clone(), crate::catalogue::Audio { release, track_id: Some("track-2".into()), position: Some((1, 1)) }));
    let cover = Some(format!("/v1/releases/{second_release}/art"));
    let body = get("/v1/search?q=time&playable=1");
    assert_eq!(found(&body, "artists").into_iter().map(|a| a.0).collect::<Vec<_>>(), [plays.as_str()]);
    assert_eq!(found(&body, "albums"), [(plays_group.clone(), cover.clone())]);
    let body = get("/v1/search/suggest?q=time&playable=1");
    assert_eq!((typed(&body, "artist"), typed(&body, "album")), (vec![plays.clone()], vec![plays_group.clone()]));
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.iter().find(|i| i["kind"] == "album").unwrap()["art_url"].as_str().map(str::to_owned), cover);
    // Browser playback off: the flag filters nothing.
    h.store.browser_playback_armed.set(false);
    let body = get("/v1/search?q=time&playable=1");
    assert_eq!((found(&body, "artists").len(), found(&body, "albums").len()), (2, 2));
}

#[test]
fn playable_search_and_typeahead_find_lower_ranked_matches_with_bounded_work() {
    use crate::catalogue_detail::{AlbumInfo, AlbumPage, AlbumTrack, Edition};
    use crate::catalogue_suggest::Kind;
    let id = |n: u32| format!("aaaaaaaa-0000-4000-8000-{n:012}");
    let (mut h, cookie, _) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    h.store.browser_playback_armed.set(true);
    let artist = |n: u32| crate::catalogue_search::ArtistHit { mbid: id(n), name: "Artist".into(), r#type: None, country: None };
    let artists = |n: u32| (0..n).map(|i| artist(100 + i)).collect::<Vec<_>>();
    let song = |artist: u32| id(1000 + artist);
    let play = |h: &Harness, mbid: String| {
        let audio = crate::catalogue::Audio { release: None, track_id: Some("track".into()), position: None };
        h.store.browser_playable.borrow_mut().push((mbid, audio));
    };
    // Every artist holds one song of their own; the member can play the songs named.
    let give_songs = |h: &Harness, n: u32| {
        for i in 0..n {
            h.store.artist_recordings.borrow_mut().insert(id(100 + i), vec![song(100 + i)]);
        }
    };
    give_songs(&h, 60);
    let get = |path: &str| {
        let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
        let path = crate::worker_entry::route_path(worker::Method::Get, path.split('?').next().unwrap().into(), url);
        let response = h.call_full("GET", &path, None, Some(cookie.clone()), Some(ORIGIN));
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str::<serde_json::Value>(&response.body).unwrap()
    };
    let names = |body: &serde_json::Value, key: &str| {
        let items = body[key].as_array().unwrap();
        items.iter().map(|i| i["mbid"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    let search = |n: u32| h.store.search_results.replace(crate::catalogue_search::SearchResults { artists: artists(n), ..Default::default() });
    let reads = || std::mem::take(&mut *h.store.artist_reads.borrow_mut()).len();
    // A playable artist ranked 12th is found past a limit of 1, in the second of three rounds.
    search(100);
    play(&h, song(111));
    let body = get("/v1/search?q=time&type=artist&limit=1&playable=1");
    assert_eq!(names(&body, "artists"), [id(111)]);
    assert_eq!(reads(), 18);
    // The work is bounded: the 30th ranked artist is never asked about, and nothing plays before it.
    h.store.browser_playable.borrow_mut().clear();
    play(&h, song(129));
    let body = get("/v1/search?q=time&type=artist&limit=1&playable=1");
    assert_eq!(names(&body, "artists"), Vec::<String>::new());
    assert_eq!(reads(), crate::catalogue_search::PLAYABLE_ARTISTS);
    assert!(h.store.playable_reads.borrow().iter().all(|asked| asked.len() <= 9), "a round asked about more than its artists");
    // A cold large artist costs one bounded lookup: only its first recordings are asked about.
    let big = id(100);
    let songs: Vec<String> = (0..20_000).map(|n| id(50_000 + n)).collect();
    h.store.artist_recordings.borrow_mut().insert(big.clone(), songs.clone());
    h.store.browser_playable.borrow_mut().clear();
    play(&h, songs[0].clone());
    h.store.playable_reads.borrow_mut().clear();
    assert_eq!(names(&get("/v1/search?q=time&type=artist&limit=1&playable=1"), "artists"), [big.as_str()]);
    assert_eq!(reads(), 9);
    assert!(h.store.playable_reads.borrow().iter().all(|asked| asked.len() <= 5_000 + 8));
    h.store.browser_playable.borrow_mut().clear();
    play(&h, songs[6_000].clone());
    assert_eq!(names(&get("/v1/search?q=time&type=artist&limit=1&playable=1"), "artists"), Vec::<String>::new());
    reads();
    // A failed artist read leaves that artist out and stops further rounds; the rest of the
    // round, and the tracks, are still answered.
    h.store.browser_playable.borrow_mut().clear();
    play(&h, song(101));
    play(&h, song(120));
    h.store.artist_failures.borrow_mut().insert(id(100));
    let body = get("/v1/search?q=time&type=artist&limit=5&playable=1");
    assert_eq!(names(&body, "artists"), [id(101)]);
    assert_eq!(reads(), 9, "a failed round went on to the next");
    h.store.artist_failures.borrow_mut().clear();
    // Albums: an edition keeps its album only with a song it plays itself, as on the album
    // page. A copy published under another edition or another album does not count.
    let (first, second, elsewhere) = (id(31), id(32), id(39));
    let edition = |release: &str, song: &str| Edition {
        release: release.into(),
        title: "Album".into(),
        year: None,
        countries: Vec::new(),
        disambiguation: None,
        tracks: vec![AlbumTrack {
            mbid: song.into(),
            title: "Song".into(),
            medium_no: 1,
            track_no: 1,
            duration_ms: None,
            artist: None,
            artist_mbid: None,
            release_mbid: release.into(),
            available: false,
            track_id: None,
            other_version: false,
            explicit: None,
        }],
    };
    let page = |group: &str, editions: Vec<Edition>| AlbumPage {
        album: AlbumInfo {
            hit: crate::catalogue_search::AlbumHit { mbid: group.into(), title: "Album".into(), r#type: None, year: None, artist_mbid: None, artist: None, art_url: String::new() },
            release_mbid: None,
            disambiguation: None,
        },
        requested: None,
        editions,
    };
    let (own, other_edition, outside) = (id(21), id(22), id(23));
    h.store.group_pages.replace(vec![
        page(&own, vec![edition(&first, &song(1)), edition(&second, &song(2))]),
        page(&other_edition, vec![edition(&id(33), &song(3)), edition(&id(34), &song(4))]),
        page(&outside, vec![edition(&id(35), &song(5))]),
    ]);
    let album = |mbid: &str| crate::catalogue_search::AlbumHit { mbid: mbid.into(), title: "Album".into(), r#type: None, year: None, artist_mbid: None, artist: None, art_url: String::new() };
    h.store.search_results.replace(crate::catalogue_search::SearchResults {
        albums: vec![album(&other_edition), album(&outside), album(&own)],
        ..Default::default()
    });
    h.store.browser_playable.borrow_mut().clear();
    let copy = |h: &Harness, mbid: String, release: &str| {
        let audio = crate::catalogue::Audio { release: Some(release.into()), track_id: Some("track".into()), position: Some((1, 1)) };
        h.store.browser_playable.borrow_mut().push((mbid, audio));
    };
    copy(&h, song(2), &second);
    copy(&h, song(3), &id(34));
    copy(&h, song(5), &elsewhere);
    let body = get("/v1/search?q=time&type=album&playable=1");
    assert_eq!(names(&body, "albums"), [own.as_str()]);
    let covers: Vec<_> = body["albums"].as_array().unwrap().iter().map(|a| a["art_url"].as_str().unwrap().to_owned()).collect();
    assert_eq!(covers, [format!("/v1/releases/{second}/art")]);
    // A failed edition read hides the albums it could not check; the search still answers.
    h.store.group_editions_fail.set(true);
    assert_eq!(names(&get("/v1/search?q=time&type=album&playable=1"), "albums"), Vec::<String>::new());
    h.store.group_editions_fail.set(false);
    // Typeahead reads wider for `playable=1`, checks artists in rounds and cuts back to three.
    let suggestion = |kind, mbid: String| crate::catalogue_suggest::Suggestion {
        kind,
        title: "Time".into(),
        subtitle: String::new(),
        art_url: None,
        album_mbid: None,
        release_mbid: None,
        position: None,
        other_prints: Vec::new(),
        available: None,
        artists: Vec::new(),
        artist_credit: None,
        explicit: None,
        mbid,
    };
    h.store.suggestions.replace((0..9).map(|n| suggestion(Kind::Artist, id(100 + n))).collect());
    h.store.browser_playable.borrow_mut().clear();
    for n in [104, 105, 106, 107] {
        play(&h, song(n));
    }
    reads();
    let body = get("/v1/search/suggest?q=time&playable=1");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.iter().map(|i| i["mbid"].as_str().unwrap().to_owned()).collect::<Vec<_>>(), [id(104), id(105), id(106)]);
    assert_eq!(reads(), 9, "typeahead checked more than nine artists");
    // A stalled read cannot hold the check past its deadline: what the earlier rounds verified
    // is kept, the rest is left out. (`block_on` never waits, so poll with a real pause.)
    h.store.artist_stalls.borrow_mut().insert(id(103));
    h.store.browser_playable.borrow_mut().clear();
    play(&h, song(102));
    let (stalled, ids) = (id(103), [id(102), id(103)]);
    let asked: Vec<&str> = ids.iter().map(String::as_str).collect();
    let mut check = Box::pin(crate::handlers::playable_holders(&h.store, &h.config, "user", &[], &asked, 3, 50));
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    let started = std::time::Instant::now();
    let holders = loop {
        if let std::task::Poll::Ready(holders) = check.as_mut().poll(&mut cx) {
            break holders;
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(5), "the deadline never fired");
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    drop(check);
    assert_eq!(holders.artists.into_iter().collect::<Vec<_>>(), [id(102)]);
    assert!(h.store.artist_reads.borrow().contains(&stalled));
    h.store.artist_stalls.borrow_mut().clear();
    reads();
    // Without the flag, or with browser playback off, no artist is read at all.
    get("/v1/search/suggest?q=time");
    h.store.browser_playback_armed.set(false);
    get("/v1/search/suggest?q=time&playable=1");
    get("/v1/search?q=time&type=artist&playable=1");
    assert_eq!(reads(), 0);
}

#[test]
fn typeahead_answers_inside_its_budget_across_every_sequential_read() {
    use crate::catalogue_suggest::Kind;
    const BUDGET_MS: u64 = 800;
    let id = |n: u32| format!("aaaaaaaa-0000-4000-8000-{n:012}");
    let (mut h, cookie, _) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    h.store.browser_playback_armed.set(true);
    let suggestion = |kind, mbid: String| crate::catalogue_suggest::Suggestion {
        kind,
        title: "Time".into(),
        subtitle: String::new(),
        art_url: None,
        album_mbid: None,
        release_mbid: None,
        position: None,
        other_prints: Vec::new(),
        available: None,
        artists: Vec::new(),
        artist_credit: None,
        explicit: None,
        mbid,
    };
    // An artist that plays, a track that plays and one that does not.
    h.store.suggestions.replace(vec![
        suggestion(Kind::Artist, id(1)),
        suggestion(Kind::Track, id(2)),
        suggestion(Kind::Track, id(3)),
    ]);
    h.store.artist_recordings.borrow_mut().insert(id(1), vec![id(10)]);
    for mbid in [id(10), id(2)] {
        let audio = crate::catalogue::Audio { release: None, track_id: Some("track".into()), position: None };
        h.store.browser_playable.borrow_mut().push((mbid, audio));
    }
    // Only a lookup that asks about the tracks is slow; the artist's check is quick.
    h.store.slow_playable.borrow_mut().extend([id(2), id(3)]);
    // `block_on` never waits, so poll with a real pause; the delays are real too.
    let run = |delays: &[(&'static str, u64)]| {
        *h.store.delays.borrow_mut() = delays.iter().copied().collect();
        let request = Request {
            method: "GET".into(),
            path: "/v1/search/suggest?q=time&playable=1".into(),
            cookie: Some(cookie.clone()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: Vec::new(),
        };
        let ctx = h.ctx();
        let mut answer = std::pin::pin!(crate::handlers::suggest_within(&ctx, &request, None, "q=time&playable=1", BUDGET_MS));
        let waker = std::task::Waker::noop();
        let mut cx = std::task::Context::from_waker(waker);
        let started = std::time::Instant::now();
        let response = loop {
            if let std::task::Poll::Ready(response) = answer.as_mut().poll(&mut cx) {
                break response;
            }
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "no answer");
            std::thread::sleep(std::time::Duration::from_millis(2));
        };
        let elapsed = started.elapsed();
        let items = serde_json::from_str::<serde_json::Value>(&response.body)
            .ok()
            .and_then(|body| body["items"].as_array().cloned())
            .unwrap_or_default();
        let mbids = items.iter().map(|i| i["mbid"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
        (response.status, mbids, elapsed)
    };
    let slack = std::time::Duration::from_millis(BUDGET_MS + 150);
    // Every read quick: the artist and the playable track, within the budget.
    let (status, mbids, elapsed) = run(&[("suggest", 100), ("playable", 100), ("editions", 100), ("flags", 100)]);
    assert_eq!((status, mbids), (200, vec![id(1), id(2)]));
    assert!(elapsed < slack, "{elapsed:?}");
    // The track check stalls: the artist, which was verified, stays; no unchecked track shows.
    let (status, mbids, elapsed) = run(&[("suggest", 200), ("playable", 60_000)]);
    assert_eq!((status, mbids), (200, vec![id(1)]));
    assert!(elapsed < slack, "{elapsed:?}");
    // The SQL leaves little: the checks get what remains and the answer is still on time.
    let (status, _, elapsed) = run(&[("suggest", 500), ("playable", 60_000)]);
    assert_eq!(status, 200);
    assert!(elapsed < slack, "{elapsed:?}");
    // The flags stall after the checks passed: the verified rows stay, unflagged.
    let (status, mbids, elapsed) = run(&[("suggest", 150), ("playable", 150), ("flags", 60_000)]);
    assert_eq!((status, mbids), (200, vec![id(1), id(2)]));
    assert!(elapsed < slack, "{elapsed:?}");
    // The SQL alone uses the budget: a 503 at the budget, not later.
    let (status, _, elapsed) = run(&[("suggest", 60_000)]);
    assert_eq!(status, 503);
    assert!(elapsed < slack, "{elapsed:?}");
}
