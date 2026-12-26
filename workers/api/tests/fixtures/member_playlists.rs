#[test]
fn a_request_key_belongs_to_one_request() {
    use crate::member_playlists::Command;
    let key = |path: &str, body: &str, key: Option<&str>| {
        let request = Request {
            method: "POST".into(),
            path: path.into(),
            cookie: None,
            origin: None,
            authorization: None,
            stripe_signature: None,
            body: body.into(),
        };
        match member_playlists_http::once(&request, key.map(str::to_owned), Command::List) {
            Ok((201, Command::Once(stored, _))) => Some(stored),
            Ok((201, Command::List)) => None,
            _ => panic!("{path} {body}"),
        }
    };
    const LIST: &str = "/v1/me/playlists";
    let uuid = |n: u8| format!("aaaaaaaa-0000-4000-8000-00000000000{n}");
    let sent = |path: &str, name: &str, n: u8| {
        let body = format!(r#"{{"name":"{name}","request_key":"{}"}}"#, uuid(n));
        key(path, &body, Some(&uuid(n))).unwrap()
    };
    let reordered = format!(r#"{{ "request_key":"{}", "name":"Mix" }}"#, uuid(1));
    assert_eq!(key(LIST, &reordered, Some(&uuid(1))), Some(sent(LIST, "Mix", 1)));
    let different: std::collections::HashSet<_> = [
        sent(LIST, "Mix", 1),
        sent(LIST, "Mix", 2),
        sent(LIST, "Other", 1),
        sent("/v1/me/playlists/aaaaaaaaaaaaaaaaaaaaaa/duplicate", "Mix", 1),
        sent("/v1/me/playlists/bbbbbbbbbbbbbbbbbbbbbb/duplicate", "Mix", 1),
    ]
    .into();
    assert_eq!(different.len(), 5);
    assert_eq!(key(LIST, r#"{"name":"Mix"}"#, None), None);
}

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
    let duplicate = format!("{list}/duplicate");
    let (tracks, order, cover, track) = (
        format!("{list}/tracks"),
        format!("{list}/tracks/order"),
        format!("{list}/cover"),
        format!("{list}/tracks/{MBID}"),
    );
    for (method, path, body) in [
        ("POST", "/v1/me/playlists", "[]"),
        ("POST", "/v1/me/playlists", r#"{"name":"  "}"#),
        ("POST", "/v1/me/playlists", r#"{"request_key":"again"}"#),
        ("POST", duplicate.as_str(), r#"{"request_key":"again"}"#),
        ("POST", duplicate.as_str(), r#"{"name":"x"}"#),
        ("POST", "/v1/me/playlists", r#"{"track_mbids":["nope"]}"#),
        ("POST", "/v1/me/playlists", r#"{"owner":"x"}"#),
        ("PATCH", list.as_str(), r#"{"description":"x","name":""}"#),
        ("POST", tracks.as_str(), "{}"),
        ("PUT", order.as_str(), r#"{"track_mbids":["x"]}"#),
        ("PUT", cover.as_str(), "not a jpeg"),
    ] {
        assert_eq!(me(method, path, Some(body)), 422, "{method} {path} {body}");
    }
    for (method, path, body) in [
        ("POST", "/v1/me/playlists", r#"{"name":"Mix","track_mbids":["AAAAAAAA-0000-4000-8000-000000000001"]}"#),
        ("PATCH", list.as_str(), r#"{"folder_id":null}"#),
        ("POST", "/v1/me/playlists", r#"{"request_key":"aaaaaaaa-0000-4000-8000-000000000001"}"#),
        ("POST", duplicate.as_str(), r#"{"request_key":"aaaaaaaa-0000-4000-8000-000000000001"}"#),
        ("POST", duplicate.as_str(), "{}"),
        ("POST", duplicate.as_str(), ""),
        ("DELETE", track.as_str(), ""),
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
