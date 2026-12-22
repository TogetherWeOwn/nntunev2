#[test]
fn new_releases_query_is_bounded_and_refuses_the_rest() {
    use crate::catalogue_new_releases::{parse_new_releases_query as parse, Cursor, Kind};
    const ARTIST: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    // 2026-12-09 UTC.
    let now = 1_796_800_000;
    let query = parse("", now).unwrap();
    assert_eq!((query.kind, query.limit, query.year_now), (Kind::All, 30, 2026));
    let query = parse(&format!("type=ep&limit=60&artists={ARTIST},{ARTIST}"), now).unwrap();
    assert_eq!((query.kind, query.limit, query.artists), (Kind::Ep, 60, vec![ARTIST.to_string()]));
    let many = |n: u32| (0..n).map(|i| format!("aaaaaaaa-0000-4000-8000-{i:012}")).collect::<Vec<_>>().join(",");
    assert!(parse(&format!("artists={}", many(50)), now).is_ok());
    for refused in [
        format!("artists={}", many(51)),
        format!("artists={}", ARTIST.to_uppercase()),
        "artists=not-an-mbid".to_string(),
        "type=playlist".to_string(),
        "limit=0".to_string(),
        "limit=61".to_string(),
        "limit=1&limit=2".to_string(),
        "genre=jazz".to_string(),
        "cursor=garbage".to_string(),
        "q=x".to_string(),
    ] {
        assert!(parse(&refused, now).is_err(), "{refused}");
    }
    let cursor = Cursor { year: 2025, mbid: ARTIST.into() };
    let parsed = parse(&format!("cursor={}", cursor.encode()), now).unwrap();
    assert_eq!(parsed.cursor, Some(cursor));
}

#[test]
fn new_releases_marks_a_release_playable_when_any_recording_plays() {
    const OWNED: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const OTHER: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    let (h, cookie, _) = play_bearer_harness("library:read", false);
    seed_catalogue(&h);
    let release = |mbid: &str, recordings: &[&str]| crate::catalogue_new_releases::Release {
        hit: crate::catalogue_search::AlbumHit {
            mbid: mbid.into(),
            title: "T".into(),
            r#type: Some("Album".into()),
            year: Some(2026),
            artist_mbid: None,
            artist: None,
            art_url: format!("/v1/release-groups/{mbid}/art"),
        },
        release_mbid: Some(format!("{mbid}-release")),
        release_date: None,
        recordings: recordings.iter().map(|r| r.to_string()).collect(),
    };
    h.store.new_releases.replace(crate::catalogue_new_releases::Feed {
        items: vec![release("g1", &[OTHER, OWNED]), release("g2", &[OTHER])],
        next: Some("next".into()),
    });
    h.store.track_shared_audio.borrow_mut().insert(OWNED.into());
    // Through `route_path`, as the Worker sees it: the runtime path arrives without its query.
    let get = |path: &str, cookie: Option<String>| {
        let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
        let path = crate::worker_entry::route_path(worker::Method::Get, path.split('?').next().unwrap().into(), url);
        h.call_full("GET", &path, None, cookie, Some(ORIGIN))
    };
    assert_eq!(get("/v1/new-releases", None).status, 401);
    assert_eq!(get("/v1/new-releases?genre=jazz", Some(cookie.clone())).status, 422);
    let response = get("/v1/new-releases?type=album&limit=2", Some(cookie.clone()));
    assert_eq!(response.status, 200, "{}", response.body);
    let queried = h.store.new_releases_queries.borrow();
    assert_eq!(queried.len(), 1);
    assert_eq!(queried[0].limit, 2);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(body["next_cursor"], "next");
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.iter().map(|i| i["mbid"].as_str().unwrap()).collect::<Vec<_>>(), ["g1", "g2"]);
    assert_eq!(items.iter().map(|i| i["available"].as_bool().unwrap()).collect::<Vec<_>>(), [true, false]);
    assert!(items[0]["release_date"].is_null());
    assert!(items[0].get("recordings").is_none());
    assert_eq!(items[0]["art_url"], "/v1/release-groups/g1/art");
}
