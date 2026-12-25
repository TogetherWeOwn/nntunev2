#[test]
fn hidden_items_are_private_idempotent_and_capped() {
    const SONG: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const ARTIST: &str = "bbbbbbbb-0000-4000-8000-000000000002";
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let call = |method: &str, path: &str, body: Option<&str>, cookie: Option<String>, origin: Option<&str>| {
        h.call_named(method, path, body.map(str::to_string), cookie, origin)
    };
    let song_path = format!("/v1/me/hidden/tracks/{SONG}");
    let artist_path = format!("/v1/me/hidden/artists/{ARTIST}");
    let song = r#"{"title":"Time","artist":"Pink Floyd"}"#;
    let listed = || {
        let response = call("GET", "/v1/me/hidden", None, Some(cookie.clone()), None);
        assert_eq!(response.status, 200, "{}", response.body);
        let mut body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        assert_eq!(body.as_object_mut().unwrap().remove("session_binding").unwrap(), current_likes_binding(&h, &cookie));
        body
    };

    // Reads need a session; writes also need the exact Origin.
    assert_eq!(call("GET", "/v1/me/hidden", None, None, None).status, 401);
    assert_eq!(call("PUT", &song_path, Some(song), Some(cookie.clone()), None).status, 401);
    assert_eq!(call("DELETE", &song_path, None, Some(cookie.clone()), None).status, 401);
    assert_eq!(listed(), serde_json::json!({"tracks": [], "artists": []}));

    // Strict bodies and ids.
    for (path, bad) in [
        (&song_path, "[]"),
        (&song_path, r#"{"title":"","artist":"x"}"#),
        (&song_path, r#"{"title":"Time"}"#),
        (&song_path, r#"{"title":"Time","artist":"x","extra":1}"#),
        (&artist_path, r#"{"title":"Pink Floyd"}"#),
    ] {
        assert_eq!(call("PUT", path, Some(bad), Some(cookie.clone()), Some(ORIGIN)).status, 422, "{bad}");
    }
    let long = format!(r#"{{"name":"{}"}}"#, "x".repeat(201));
    assert_eq!(call("PUT", &artist_path, Some(&long), Some(cookie.clone()), Some(ORIGIN)).status, 422);
    for path in ["/v1/me/hidden/tracks/not-a-uuid", &format!("/v1/me/hidden/albums/{SONG}"), &format!("{song_path}/x")] {
        assert_eq!(call("PUT", path, Some(song), Some(cookie.clone()), Some(ORIGIN)).status, 404, "{path}");
    }

    // Hiding twice leaves one row; a repeat refreshes the labels.
    let put = |path: &str, body: &str| call("PUT", path, Some(body), Some(cookie.clone()), Some(ORIGIN));
    assert_eq!(put(&song_path, song).status, 200);
    assert_eq!(put(&song_path, r#"{"title":"Time (remaster)","artist":"Pink Floyd"}"#).status, 200);
    assert_eq!(put(&artist_path, r#"{"name":"Pink Floyd"}"#).status, 200);
    assert_eq!(
        listed(),
        serde_json::json!({
            "tracks": [{"id": SONG, "title": "Time (remaster)", "artist": "Pink Floyd"}],
            "artists": [{"id": ARTIST, "name": "Pink Floyd"}],
        })
    );

    // Unhiding is idempotent too.
    for _ in 0..2 {
        assert_eq!(call("DELETE", &song_path, None, Some(cookie.clone()), Some(ORIGIN)).status, 200);
    }
    assert_eq!(listed()["tracks"], serde_json::json!([]));

    // At the limit a new item is refused and an existing one still refreshes.
    {
        let mut rows = h.store.member_hidden.borrow_mut();
        for n in 1..crate::preference_rows::HIDDEN_LIMIT {
            rows.push((
                "user-plays-1".into(),
                crate::preference_rows::HiddenRow {
                    kind: "track".into(),
                    mbid: format!("cccccccc-0000-4000-8000-{n:012}"),
                    title: "Song".into(),
                    artist: String::new(),
                },
            ));
        }
    }
    assert_eq!(put(&song_path, song).status, 422);
    assert_eq!(put(&artist_path, r#"{"name":"Pink Floyd, The"}"#).status, 200);

    // An API key never reads or writes them.
    let bearer = |method: &str, path: &str| Request {
        method: method.into(),
        path: path.into(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: song.as_bytes().to_vec(),
    };
    for (method, path) in [("GET", "/v1/me/hidden"), ("PUT", song_path.as_str()), ("DELETE", artist_path.as_str())] {
        assert_eq!(block_on(handle(&h.ctx(), &bearer(method, path))).status, 404, "{method} {path}");
    }
}
