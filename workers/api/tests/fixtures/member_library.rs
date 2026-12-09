#[test]
fn member_library_is_a_session_only_account_list_with_a_cap() {
    const ALBUM: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const OTHER: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let call = |method: &str, path: &str, body: &str, signed_in: bool, origin: Option<&str>| {
        h.call_full(method, path, Some(body.to_string()), signed_in.then(|| cookie.clone()), origin)
    };
    let write = |method: &str, path: &str, body: &str| call(method, path, body, true, Some(ORIGIN));
    let one = format!("/v1/me/library/album/{ALBUM}");
    let saved = r#"{"title":"Time","subtitle":"Artist","art_path":"/v1/art/x"}"#;
    let ids = |response: Response| {
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        body["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap().to_owned()).collect::<Vec<_>>()
    };
    // Cookie session only, and a write needs the exact Origin.
    assert_eq!(call("GET", "/v1/me/library", "", false, None).status, 401);
    assert_eq!(call("PUT", &one, saved, true, None).status, 401);
    let bearer = Request {
        method: "GET".into(),
        path: "/v1/me/library".into(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 404);
    assert_eq!(write("PUT", &one, saved).status, 200);
    assert_eq!(ids(call("GET", "/v1/me/library", "", true, None)), [ALBUM]);
    // Ids are lowercase UUIDs, kinds are fixed, and a body is a strict object.
    for path in ["/v1/me/library/album/not-an-id", "/v1/me/library/song/aaaaaaaa-0000-4000-8000-000000000001"] {
        assert_eq!(write("PUT", path, saved).status, 404, "{path}");
    }
    assert_eq!(write("PUT", &format!("/v1/me/library/album/{}", ALBUM.to_uppercase()), saved).status, 404);
    let long = "x".repeat(301);
    for bad in [
        "[]".to_string(),
        r#"{"title":"","subtitle":""}"#.into(),
        format!(r#"{{"title":"{long}","subtitle":""}}"#),
        r#"{"title":"t","subtitle":"","art_path":"//evil.test/x"}"#.into(),
        r#"{"title":"t","subtitle":"","track_ids":["a"]}"#.into(),
        r#"{"title":"t","subtitle":"","x":1}"#.into(),
    ] {
        assert_eq!(write("PUT", &one, &bad).status, 422, "{bad}");
    }
    let mix = "/v1/me/library/playlist/aaaaaaaa-0000-4000-8000-000000000003";
    assert_eq!(write("PUT", mix, r#"{"title":"Mix","subtitle":"","track_ids":[""]}"#).status, 422);
    assert_eq!(write("PUT", mix, r#"{"title":"Mix","subtitle":"","track_ids":["t1"]}"#).status, 200);
    // Pin needs a saved item and a boolean.
    assert_eq!(write("PUT", &format!("{one}/pin"), r#"{"pinned":true}"#).status, 200);
    assert_eq!(write("PUT", &format!("/v1/me/library/album/{OTHER}/pin"), r#"{"pinned":true}"#).status, 404);
    assert_eq!(write("PUT", &format!("{one}/pin"), r#"{"pinned":"yes"}"#).status, 422);
    // Import is strict: duplicates and too many items are refused whole.
    let item = |id: &str| format!(r#"{{"kind":"album","id":"{id}","title":"T","subtitle":"","art_path":null,"saved_at":5}}"#);
    let import = |items: Vec<String>| write("POST", "/v1/me/library/import", &format!(r#"{{"items":[{}]}}"#, items.join(",")));
    assert_eq!(import(vec![item(OTHER), item(OTHER)]).status, 422);
    assert_eq!(import(vec![item(ALBUM); 501]).status, 422);
    assert_eq!(ids(import(vec![item(OTHER)])).len(), 3);
    // At the cap a new item is a 409 `library_full`, and removing frees room.
    let at_cap = |n: u32| format!("/v1/me/library/artist/bbbbbbbb-0000-4000-8000-{n:012}");
    for n in 0..497 {
        assert_eq!(write("PUT", &at_cap(n), saved).status, 200);
    }
    let full = write("PUT", &at_cap(497), saved);
    assert_eq!((full.status, full.body.contains("library_full")), (409, true), "{}", full.body);
    assert_eq!(write("PUT", &one, saved).status, 200);
    assert_eq!(write("DELETE", &one, "").status, 200);
    assert_eq!(write("DELETE", &one, "").status, 200);
    assert_eq!(write("PUT", &at_cap(497), saved).status, 200);
}
