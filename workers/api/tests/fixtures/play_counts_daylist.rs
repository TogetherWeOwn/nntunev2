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
