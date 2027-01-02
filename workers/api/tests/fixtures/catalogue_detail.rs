
#[test]
fn artist_and_album_pages_flag_playable_tracks_and_hide_unknown_ids() {
    use crate::catalogue_detail::{
        AlbumInfo, AlbumPage, AlbumTrack, ArtistAlbum, ArtistPage, Edition, Page,
    };
    use crate::catalogue_search::AlbumHit;
    let mbid = |n: u32| format!("bbbbbbbb-0000-4000-8000-{n:012}");
    let (mut h, cookie, secret) = play_bearer_harness("library:read", false);
    h.config = h.config.with_headless_playback(true);
    let artist = crate::catalogue_search::ArtistHit {
        mbid: mbid(1),
        name: "Artist".into(),
        r#type: None,
        country: None,
    };
    let album_hit = |n: u32| AlbumHit {
        mbid: mbid(n),
        title: "Album".into(),
        r#type: Some("Album".into()),
        year: Some(1999),
        artist_mbid: None,
        artist: None,
        art_url: format!("/v1/release-groups/{}/art", mbid(n)),
    };
    let hit = |n: u32| crate::catalogue_search::TrackHit {
        mbid: mbid(100 + n),
        title: format!("Song {n}"),
        artist_mbid: Some(artist.mbid.clone()),
        artist: Some(artist.name.clone()),
        artists: vec![],
        artist_credit: None,
        release_mbid: Some(mbid(200)),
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
    let artist_page = Page::Artist(ArtistPage {
        albums: vec![ArtistAlbum {
            hit: album_hit(300),
            release_mbid: mbid(500),
            track_count: 3,
            reissue: false,
            original: true,
            issued: None,
        }],
        candidates: (1..=12).map(hit).collect(),
        pool: Vec::new(),
        artist,
    });
    let track = |release: u32, n: u32| AlbumTrack {
        mbid: mbid(1000 + n),
        title: format!("Song {n}"),
        medium_no: 1,
        track_no: i16::try_from(n).unwrap_or(1),
        duration_ms: None,
        artist: None,
        artist_mbid: None,
        release_mbid: mbid(release),
        available: false,
        track_id: None,
        other_version: false,
        explicit: None,
    };
    // The original (500, and its reprint 501) and a remaster (600) with a bonus
    // track share recordings 1001-1003, as MusicBrainz files them.
    let edition = |release: u32, title: &str, year: i16, n: u32| Edition {
        release: mbid(release),
        title: title.into(),
        year: Some(year),
        countries: Vec::new(),
        disambiguation: None,
        tracks: (1..=n).map(|n| track(release, n)).collect(),
    };
    let group_page = || AlbumPage {
        album: AlbumInfo {
            hit: album_hit(300),
            release_mbid: None,
            disambiguation: None,
        },
        requested: None,
        editions: vec![
            edition(500, "Album", 1999, 3),
            edition(501, "Album", 1999, 3),
            edition(600, "Album (Remaster)", 2020, 4),
        ],
    };
    let album_page = |requested: Option<u32>| {
        Page::Album(AlbumPage {
            requested: requested.map(mbid),
            ..group_page()
        })
    };
    h.store.track_shared_audio.borrow_mut().insert(mbid(112));
    let get = |h: &Harness, path: &str| {
        let req = Request {
            method: "GET".into(),
            path: path.into(),
            cookie: Some(cookie.clone()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: Vec::new(),
        };
        let response = block_on(handle(&h.ctx(), &req));
        let body = serde_json::from_str::<serde_json::Value>(&response.body).unwrap_or_default();
        (response.status, body)
    };
    h.store.detail_page.replace(Some(artist_page));
    let (status, page) = get(&h, &format!("/v1/artists/{}", mbid(1)));
    assert_eq!(status, 200, "{page}");
    let top = page["top_tracks"].as_array().unwrap();
    assert_eq!(top.len(), 10);
    assert_eq!((top[0]["mbid"].clone(), top[0]["available"].clone()), (mbid(112).into(), true.into()));
    assert!(top[1..].iter().all(|t| t["available"] == false));
    assert!(top.iter().all(|t| t.get("explicit").is_none()), "nothing is marked until the flags are known");
    h.store.explicit.replace(HashMap::from([(mbid(112), Some(true)), (mbid(101), Some(false))]));
    let (_, marked) = get(&h, &format!("/v1/artists/{}", mbid(1)));
    let marks = |tracks: &serde_json::Value| tracks.as_array().unwrap().iter().map(|t| t.get("explicit").cloned()).collect::<Vec<_>>();
    assert_eq!(marks(&marked["top_tracks"])[..3], [Some(true.into()), Some(false.into()), None], "{marked}");
    h.store.explicit.replace(HashMap::new());
    assert_eq!(page["albums"][0]["art_url"], format!("/v1/release-groups/{}/art", mbid(300)));
    assert_eq!((page["albums"][0]["release_mbid"].clone(), page["albums"][0]["track_count"].clone()), (mbid(500).into(), 3.into()));
    h.store.detail_page.replace(None);
    for path in [
        format!("/v1/artists/{}", mbid(2)),
        "/v1/artists/not-an-mbid".into(),
        "/v1/release-groups/not-an-mbid".into(),
    ] {
        assert_eq!(get(&h, &path).0, 404, "{path}");
    }
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        &serde_json::json!({"owner_user_id": "user-plays-1", "invite_ids": [1], "expires_at": NOW + 3600}).to_string(),
    );
    h.store.browser_playback_armed.set(true);
    let open = |h: &Harness, requested: Option<u32>| {
        h.store.detail_page.replace(Some(album_page(requested)));
        let id = mbid(requested.unwrap_or(300));
        let (status, page) = get(h, &format!("/v1/release-groups/{id}"));
        assert_eq!(status, 200, "{page}");
        page
    };
    let rows = |page: &serde_json::Value| -> Vec<(String, Option<String>, bool)> {
        let rows = page["tracks"].as_array().unwrap().iter();
        rows.map(|t| (t["mbid"].as_str().unwrap().to_owned(), t["track_id"].as_str().map(str::to_owned), t["other_version"] == true))
            .collect()
    };
    // The search and suggest cards of the album show the cover of the edition the page opens on.
    let cards = |h: &Harness| {
        use crate::catalogue_suggest::{Kind, Suggestion};
        let group_art = format!("/v1/release-groups/{}/art", mbid(300));
        h.store.search_results.replace(crate::catalogue_search::SearchResults {
            albums: vec![album_hit(300)],
            ..Default::default()
        });
        h.store.suggestions.replace(vec![Suggestion {
            kind: Kind::Album,
            mbid: mbid(300),
            title: "Album".into(),
            subtitle: String::new(),
            art_url: Some(group_art),
            album_mbid: None,
            release_mbid: None,
            position: None,
            other_prints: Vec::new(),
            available: None,
            explicit: None,
            artists: Vec::new(),
            artist_credit: None,
        }]);
        let search = get(h, "/v1/search?q=album").1;
        let suggest = get(h, "/v1/search/suggest?q=album").1;
        (search["albums"][0]["art_url"].clone(), suggest["items"][0]["art_url"].clone())
    };
    let agree = |h: &Harness, release: u32| {
        let page = open(h, None);
        assert_eq!(page["album"]["release_mbid"], mbid(release), "{page}");
        let art = serde_json::Value::from(format!("/v1/releases/{}/art", mbid(release)));
        assert_eq!(cards(h), (art.clone(), art));
    };
    h.store.group_pages.replace(vec![group_page()]);
    // Nothing playable: the earliest edition.
    agree(&h, 500);
    let copy = |recording: u32, release: u32, track: &str| {
        (mbid(recording), crate::catalogue::Audio { release: Some(mbid(release)), track_id: Some(track.into()), position: Some((1, i16::try_from(recording - 1000).unwrap())) })
    };
    // Song 1 is on the reprint and the remaster, song 2 on the remaster and an
    // edition past the cut (700), song 3 on a compilation outside the album.
    // Each release plays only its own copies: same recordings are not proof of
    // the same audio.
    h.store.browser_playable.borrow_mut().extend([
        copy(1001, 501, "orig-1"),
        copy(1001, 600, "remaster-1"),
        copy(1002, 600, "remaster-2"),
        copy(1002, 700, "cut-2"),
        copy(1003, 999, "comp-3"),
    ]);
    // The album opens on the edition that plays the most.
    agree(&h, 600);
    // Without editions from the mirror the cards keep the group's cover.
    h.store.group_pages.replace(Vec::new());
    let group_art = serde_json::Value::from(format!("/v1/release-groups/{}/art", mbid(300)));
    assert_eq!(cards(&h), (group_art.clone(), group_art));
    let page = open(&h, Some(500));
    assert_eq!((&page["album"]["release_mbid"], &page["album"]["title"]), (&mbid(500).into(), &"Album".into()), "{page}");
    let want = [(1001, None, true), (1002, None, true), (1003, None, true)];
    assert_eq!(rows(&page), want.map(|(n, t, o)| (mbid(n), t.map(str::to_owned), o)), "{page}");
    let versions = page["versions"].as_array().unwrap();
    let version = |v: &serde_json::Value| (v["release_mbid"].clone(), v["track_count"].clone(), v["playable_count"].clone());
    assert_eq!(versions.iter().map(version).collect::<Vec<_>>(), [
        (mbid(500).into(), 3.into(), 0.into()),
        (mbid(501).into(), 3.into(), 1.into()),
        (mbid(600).into(), 4.into(), 2.into()),
    ]);
    // The remaster opens by its release and plays its own copies, never the original's.
    h.store.explicit.replace(HashMap::from([(mbid(1002), Some(true)), (mbid(1001), Some(false))]));
    assert_eq!(marks(&open(&h, Some(600))["tracks"])[..3], [Some(false.into()), Some(true.into()), None]);
    h.store.explicit.replace(HashMap::new());
    let page = open(&h, Some(600));
    assert_eq!((&page["album"]["release_mbid"], &page["album"]["title"], &page["album"]["year"]),
        (&mbid(600).into(), &"Album (Remaster)".into(), &2020.into()), "{page}");
    let want = [(1001, Some("remaster-1"), false), (1002, Some("remaster-2"), false), (1003, None, true), (1004, None, false)];
    assert_eq!(rows(&page), want.map(|(n, t, o)| (mbid(n), t.map(str::to_owned), o)), "{page}");
    // A reprint opens itself and plays its own copy.
    let page = open(&h, Some(501));
    assert_eq!(page["album"]["release_mbid"], mbid(501), "{page}");
    assert_eq!(page["versions"][1]["release_mbid"], mbid(501), "{page}");
    assert!(page["tracks"].as_array().unwrap().iter().all(|t| t["release_mbid"] == mbid(501)));
    assert_eq!(rows(&page)[0], (mbid(1001), Some("orig-1".to_owned()), false), "{page}");
    h.store.browser_playback_armed.set(false);
    h.config.private_listening = None;
    let bearer = Request {
        method: "GET".into(),
        path: format!("/v1/release-groups/{}", mbid(300)),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 200);
}

#[test]
fn artist_pick_serves_only_a_cookie_caller_with_browser_play_on() {
    use crate::catalogue_artist_extras::{About, PickCandidates, Recording};
    let mbid = |n: u32| format!("bbbbbbbb-0000-4000-8000-{n:012}");
    let (mut h, cookie, secret) = play_bearer_harness("library:read", false);
    h.config = h.config.with_headless_playback(true);
    let artist = crate::catalogue_search::ArtistHit {
        mbid: mbid(1),
        name: "Artist".into(),
        r#type: Some("Group".into()),
        country: None,
    };
    h.store.artist_extras_page.replace(Some(About {
        r#type: artist.r#type.clone(),
        country: None,
        links: Vec::new(),
    }));
    h.store.artist_pick_page.replace(Some(PickCandidates {
        artist,
        recordings: vec![Recording { mbid: mbid(2), release_mbid: mbid(3), year: Some(1999) }],
    }));
    h.store.artist_pick_id.replace(Some("track-2".into()));
    let get = |h: &Harness, path: String, cookie: Option<String>, authorization: Option<String>| {
        let req = Request {
            method: "GET".into(),
            path,
            cookie,
            origin: Some(ORIGIN.into()),
            authorization,
            stripe_signature: None,
            body: Vec::new(),
        };
        let response = block_on(handle(&h.ctx(), &req));
        let body = serde_json::from_str::<serde_json::Value>(&response.body).unwrap_or_default();
        (response.status, body)
    };
    let extras = format!("/v1/artists/{}/extras", mbid(1));
    let path = format!("/v1/artists/{}/pick", mbid(1));
    let (status, body) = get(&h, extras, Some(cookie.clone()), None);
    assert_eq!((status, &body["about"]["type"], body.get("pick")), (200, &"Group".into(), None), "{body}");
    let cookie_get = |h: &Harness| get(h, path.clone(), Some(cookie.clone()), None);
    let (status, body) = cookie_get(&h);
    assert_eq!((status, &body["pick"]), (200, &serde_json::Value::Null), "{body}");
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        &serde_json::json!({"owner_user_id": "user-plays-1", "invite_ids": [1], "expires_at": NOW + 3600}).to_string(),
    );
    h.store.browser_playback_armed.set(true);
    h.store.browser_playable.borrow_mut().push((mbid(2), crate::catalogue::Audio { release: None, track_id: Some("track-2".into()), position: None }));
    let (status, body) = cookie_get(&h);
    assert_eq!(status, 200, "{body}");
    assert_eq!((body["pick"]["mbid"].clone(), body["pick"]["track_id"].clone()), (mbid(2).into(), "track-2".into()));
    assert_eq!((body["pick"]["title"].clone(), body["pick"]["available"].clone()), ("Picked".into(), true.into()));
    h.store.artist_pick_id.replace(None);
    assert_eq!(cookie_get(&h).1["pick"], serde_json::Value::Null);
    h.config.private_listening = None;
    let bearer = Some(format!("Bearer {secret}"));
    let (status, body) = get(&h, path, None, bearer.clone());
    assert_eq!((status, &body["pick"]), (200, &serde_json::Value::Null), "{body}");
    for bad in [
        "/v1/artists/not-an-mbid/extras".to_owned(),
        "/v1/artists/not-an-mbid/pick".to_owned(),
        format!("/v1/artists/{}/sections/popular", mbid(1)),
    ] {
        assert_eq!(get(&h, bad.clone(), Some(cookie.clone()), None).0, 404, "{bad}");
    }
    h.store.artist_extras_page.replace(None);
    h.store.artist_pick_page.replace(None);
    for unknown in ["extras", "pick"] {
        assert_eq!(get(&h, format!("/v1/artists/{}/{unknown}", mbid(9)), Some(cookie.clone()), None).0, 404, "{unknown}");
    }
}
