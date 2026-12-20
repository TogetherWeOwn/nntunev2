#[test]
fn member_playlist_routes_need_a_session_and_a_valid_request() {
    const ID: &str = "abcdefghijklmnopqrstuv";
    const MBID: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let call = |method: &str, path: &str, body: Option<&str>, cookie: Option<String>, origin: Option<&str>| {
        h.call_full(method, path, body.map(str::to_string), cookie, origin).status
    };
    let me = |method, path, body| call(method, path, body, Some(cookie.clone()), Some(ORIGIN));
    assert_eq!(call("GET", "/v1/me/playlists", None, None, None), 401);
    assert_eq!(call("GET", "/v1/public-playlists/abcdefghijklmnopqrstuv", None, None, None), 401);
    // A write needs the exact Origin.
    assert_eq!(call("POST", "/v1/me/playlists", Some("{}"), Some(cookie.clone()), None), 401);
    // Malformed input never reaches the store; a well-formed one does (the fake has none: 503).
    let list = format!("/v1/me/playlists/{ID}");
    let import = |rows: &str| format!(r#"{{"source":"{}","preview":"invalid","name":"Mix","rows":{rows}}}"#, "a".repeat(64));
    let (empty_import, bare_song) = (import("[]"), import(&format!(r#"[{{"track_mbid":"{MBID}"}}]"#)));
    let unpreviewed = import(&format!(r#"[{{"track_mbid":"{MBID}","release_mbid":"{MBID}"}}]"#));
    assert_eq!(me("POST", "/v1/me/playlists/import/confirm", Some(&unpreviewed)), 412);
    let place = |at: &str| format!(r#"{{"track_mbid":"{MBID}","release_mbid":"{MBID}"{at}}}"#);
    let (no_place, bad_place, unseen, a_place) = (
        place(r#","seen":null"#),
        place(r#","seen":null,"place":{"medium_no":1,"track_no":-1}"#),
        place(r#","place":{"medium_no":1,"track_no":3}"#),
        place(r#","seen":null,"place":{"medium_no":1,"track_no":3}"#),
    );
    let (tracks, order, cover, track) = (
        format!("{list}/tracks"),
        format!("{list}/tracks/order"),
        format!("{list}/cover"),
        format!("{list}/tracks/{MBID}"),
    );
    for (method, path, body) in [
        ("POST", "/v1/me/playlists", "[]"),
        ("POST", "/v1/me/playlists", r#"{"name":"  "}"#),
        ("POST", "/v1/me/playlists", r#"{"track_mbids":["nope"]}"#),
        ("POST", "/v1/me/playlists", r#"{"owner":"x"}"#),
        ("PATCH", list.as_str(), r#"{"description":"x","name":""}"#),
        ("POST", tracks.as_str(), "{}"),
        ("PUT", order.as_str(), r#"{"track_mbids":["x"]}"#),
        ("PUT", cover.as_str(), "not a jpeg"),
        ("POST", "/v1/me/playlists/import/preview", r#"{"source":"x","rows":[]}"#),
        ("POST", "/v1/me/playlists/import/confirm", empty_import.as_str()),
        // A song needs its release; a recording alone is not a confirmed edition.
        ("POST", "/v1/me/playlists/import/confirm", bare_song.as_str()),
        // Choosing a row's place names the row's song, its release and a whole place.
        ("PUT", track.as_str(), no_place.as_str()),
        ("PUT", track.as_str(), bad_place.as_str()),
        // It also names the place it replaces, null for none, so a stale page cannot overwrite a choice.
        ("PUT", track.as_str(), unseen.as_str()),
    ] {
        assert_eq!(me(method, path, Some(body)), 422, "{method} {path} {body}");
    }
    for (method, path, body) in [
        ("POST", "/v1/me/playlists", r#"{"name":"Mix","track_mbids":["AAAAAAAA-0000-4000-8000-000000000001"]}"#),
        ("PATCH", list.as_str(), r#"{"folder_id":null}"#),
        ("DELETE", track.as_str(), ""),
        ("PUT", track.as_str(), a_place.as_str()),
    ] {
        assert_eq!(me(method, path, Some(body)), 503, "{method} {path}");
    }
    // Only a 22-character handle names a playlist, and the route is not for API keys.
    assert_eq!(me("GET", "/v1/me/playlists/short", None), 404);
    let bearer = Request {
        method: "GET".into(),
        path: "/v1/me/playlists".into(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 404);
    // The recommendations query survives the production router.
    let url = || url::Url::parse(&format!("https://example.test{list}/recommendations?limit=5")).ok();
    let routed = crate::worker_entry::route_path(worker::Method::Get, format!("{list}/recommendations"), url);
    assert_eq!(routed, format!("{list}/recommendations?limit=5"));
    // Playlist search needs a session, a good query reaches the store, and its query survives the router.
    assert_eq!(call("GET", "/v1/search/playlists?q=chill", None, None, None), 401);
    for bad in ["", "?q=c", "?q=chill&type=x", "?q=chill&limit=0", "?q=chill&limit=26", "?q=chill&q=again"] {
        let path = format!("/v1/search/playlists{bad}");
        assert_eq!(call("GET", &path, None, Some(cookie.clone()), Some(ORIGIN)), 422, "{bad}");
    }
    assert_eq!(me("GET", "/v1/search/playlists?q=Chill+out&limit=25", None), 503);
    // A query with no letter or digit is an empty list, not an error.
    assert_eq!(me("GET", "/v1/search/playlists?q=!!", None), 200);
    let url = || url::Url::parse("https://example.test/v1/search/playlists?q=chill").ok();
    let routed = crate::worker_entry::route_path(worker::Method::Get, "/v1/search/playlists".into(), url);
    assert_eq!(routed, "/v1/search/playlists?q=chill");
}
