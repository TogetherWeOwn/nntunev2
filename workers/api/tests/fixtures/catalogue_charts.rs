#[test]
fn charts_show_each_member_only_what_they_can_play_and_only_counts() {
    use crate::catalogue_charts::{Candidates, Chart, Entry};
    use crate::catalogue_search::{AlbumHit, TrackHit};
    const PLAYABLE: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const GONE: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let track = |mbid: &str| TrackHit {
        mbid: mbid.into(),
        title: "Time".into(),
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
    let ranked = |mbid: &str, plays: u64| Entry { plays, hit: track(mbid), recordings: vec![mbid.into()] };
    h.store.chart_track_rows.replace(Candidates {
        generated_at: 1_800_000_000,
        entries: vec![ranked(GONE, 9), ranked(PLAYABLE, 4)],
    });
    h.store.chart_album_rows.replace(Candidates {
        generated_at: 1_800_000_000,
        entries: vec![
            Entry {
                plays: 7,
                hit: AlbumHit {
                    mbid: "bbbbbbbb-0000-4000-8000-000000000001".into(),
                    title: "Album".into(),
                    r#type: Some("Album".into()),
                    year: Some(1973),
                    artist_mbid: None,
                    artist: None,
                    art_url: "/v1/release-groups/bbbbbbbb-0000-4000-8000-000000000001/art".into(),
                },
                recordings: vec![GONE.into(), PLAYABLE.into()],
            },
            Entry {
                plays: 5,
                hit: AlbumHit {
                    mbid: "bbbbbbbb-0000-4000-8000-000000000002".into(),
                    title: "Unplayable".into(),
                    r#type: None,
                    year: None,
                    artist_mbid: None,
                    artist: None,
                    art_url: "/v1/release-groups/bbbbbbbb-0000-4000-8000-000000000002/art".into(),
                },
                recordings: vec![GONE.into()],
            },
        ],
    });
    h.store.track_shared_audio.borrow_mut().insert(PLAYABLE.into());
    let get = |path: &str, cookie: Option<&str>| h.call_full("GET", path, None, cookie.map(str::to_owned), Some(ORIGIN));
    let json = |response: Response| {
        assert_eq!(response.status, 200, "{}", response.body);
        serde_json::from_str::<serde_json::Value>(&response.body).unwrap()
    };

    // A session is required, and nothing is read without one.
    assert_eq!(get("/v1/charts/tracks/week", None).status, 401);
    assert!(h.store.chart_reads.borrow().is_empty());

    // Twice: a second request answers the same.
    let first = json(get("/v1/charts/tracks/week", Some(&cookie)));
    assert_eq!(json(get("/v1/charts/tracks/week", Some(&cookie))), first);
    assert_eq!(first["period"], "week");
    assert_eq!(first["generated_at"], 1_800_000_000);
    let items = first["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "a track the catalogue cannot play is not listed");
    assert_eq!(items[0]["rank"], 1);
    assert_eq!(items[0]["plays"], 4);
    assert_eq!(items[0]["track"]["mbid"], PLAYABLE);
    assert_eq!(items[0]["track"]["available"], true);
    assert!(items[0]["track"].get("explicit").is_none(), "unknown stays unmarked");
    h.store.explicit.replace(HashMap::from([(PLAYABLE.to_owned(), Some(true)), (GONE.to_owned(), Some(false))]));
    let marked = json(get("/v1/charts/tracks/week", Some(&cookie)));
    assert_eq!(marked["items"][0]["track"]["explicit"], true, "{marked}");
    h.store.explicit.replace(HashMap::new());
    // Counts only: the response has nothing else to say about members.
    let keys = |value: &serde_json::Value| {
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(&first), ["generated_at", "items", "period"]);
    assert_eq!(keys(&items[0]), ["plays", "rank", "track"]);

    let albums = json(get("/v1/charts/albums/day", Some(&cookie)));
    assert_eq!(albums["period"], "day");
    let items = albums["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "an album needs one track the caller can play");
    assert_eq!(keys(&items[0]), ["album", "plays", "rank"]);
    assert_eq!(items[0]["plays"], 7);
    assert_eq!(items[0]["album"]["art_url"], "/v1/release-groups/bbbbbbbb-0000-4000-8000-000000000001/art");

    assert_eq!(json(get("/v1/charts/trending", Some(&cookie)))["period"], "trending");
    let asked: Vec<_> = h.store.chart_reads.borrow().iter().map(|(chart, _)| *chart).collect();
    assert_eq!(
        asked,
        [Chart::TracksWeek, Chart::TracksWeek, Chart::TracksWeek, Chart::AlbumsDay, Chart::Trending]
    );

    // Not served: other paths, other methods, and an API key.
    assert_eq!(get("/v1/charts/tracks/month", Some(&cookie)).status, 404);
    assert_eq!(get("/v1/charts", Some(&cookie)).status, 404);
    assert_ne!(h.call_full("POST", "/v1/charts/trending", None, Some(cookie.clone()), Some(ORIGIN)).status, 200);
    let bearer = h.call_bearer("GET", "/v1/charts/trending", Some(format!("Bearer {secret}")));
    assert_ne!(bearer.status, 200);
    assert_eq!(h.store.chart_reads.borrow().len(), 5);
}
