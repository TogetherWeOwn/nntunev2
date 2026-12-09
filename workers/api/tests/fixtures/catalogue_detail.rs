
#[test]
fn artist_and_album_pages_flag_playable_tracks_and_hide_unknown_ids() {
    use crate::catalogue_detail::{AlbumInfo, AlbumPage, AlbumTrack, ArtistPage, Page};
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
    };
    let artist_page = Page::Artist(ArtistPage {
        albums: vec![album_hit(300)],
        candidates: (1..=12).map(hit).collect(),
        artist,
    });
    let track = |release: u32, no: i16| AlbumTrack {
        mbid: mbid(400 + u32::try_from(no).unwrap_or(0) + release),
        title: "Song".into(),
        medium_no: 1,
        track_no: no,
        duration_ms: None,
        artist: None,
        artist_mbid: None,
        release_mbid: mbid(release),
        available: false,
        track_id: None,
        other_edition: false,
    };
    let titled = |release: u32, no: i16, title: &str| AlbumTrack {
        title: title.into(),
        ..track(release, no)
    };
    // All three releases play two songs; 600 misses the fewest and wins.
    let album_page = Page::Album(AlbumPage {
        album: AlbumInfo {
            hit: album_hit(300),
            release_mbid: None,
        },
        tracks: vec![
            titled(500, 1, "One"),
            titled(500, 2, "Bonus"),
            titled(500, 3, " three "),
            titled(500, 4, "Lost"),
            titled(550, 1, "one"),
            titled(550, 2, "bonus"),
            titled(550, 3, "two"),
            titled(550, 4, "Lost"),
            titled(600, 1, "One"),
            titled(600, 2, "Two"),
            titled(600, 3, "Three"),
        ],
    });
    for playable in [112, 901, 903, 952, 953, 1001, 1002] {
        h.store.track_shared_audio.borrow_mut().insert(mbid(playable));
    }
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
    assert_eq!(page["albums"][0]["art_url"], format!("/v1/release-groups/{}/art", mbid(300)));
    h.store.detail_page.replace(Some(album_page.clone()));
    let (status, page) = get(&h, &format!("/v1/release-groups/{}", mbid(300)));
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["album"]["release_mbid"], mbid(600));
    let rows: Vec<_> = page["tracks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| {
            let text = |key| t[key].as_str().unwrap().to_owned();
            (text("mbid"), text("title"), t["other_edition"] == true)
        })
        .collect();
    // "Three" plays 500's recording in place; 550's "bonus" follows once.
    let want = [
        (1001, "One", false),
        (1002, "Two", false),
        (903, "Three", false),
        (952, "bonus", true),
    ]
    .map(|(n, title, other)| (mbid(n), title.to_owned(), other));
    assert_eq!(rows, want, "{page}");
    // Nothing playable: the earliest release, not the shortest.
    let shared = h.store.track_shared_audio.take();
    h.store.detail_page.replace(Some(album_page.clone()));
    let (_, page) = get(&h, &format!("/v1/release-groups/{}", mbid(300)));
    assert_eq!(page["album"]["release_mbid"], mbid(500), "{page}");
    h.store.track_shared_audio.replace(shared);
    h.store.detail_page.replace(None);
    for path in [
        format!("/v1/artists/{}", mbid(2)),
        "/v1/artists/not-an-mbid".into(),
        "/v1/release-groups/not-an-mbid".into(),
    ] {
        assert_eq!(get(&h, &path).0, 404, "{path}");
    }
    h.store.detail_page.replace(Some(album_page));
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        &serde_json::json!({"owner_user_id": "user-plays-1", "invite_ids": [1], "expires_at": NOW + 3600}).to_string(),
    );
    // Browser play on: the page lists what browser play would open, by track id.
    h.store.browser_playback_armed.set(true);
    h.store.browser_playable.borrow_mut().insert(mbid(1001), "track-1001".into());
    let (status, page) = get(&h, &format!("/v1/release-groups/{}", mbid(300)));
    assert_eq!(status, 200, "{page}");
    let tracks = page["tracks"].as_array().unwrap();
    assert_eq!(tracks.iter().filter(|t| t["available"] == true).count(), 1);
    assert!(tracks.iter().any(|t| t["mbid"] == mbid(1001) && t["track_id"] == "track-1001"));
    assert!(tracks.iter().all(|t| t["available"] == true || t.get("track_id").is_none()));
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
