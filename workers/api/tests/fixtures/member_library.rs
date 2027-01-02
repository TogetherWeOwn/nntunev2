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
    // The answer names the sign-in it was made for. The browser can have another one by the time it reads it.
    let names = |response: Response| serde_json::from_str::<serde_json::Value>(&response.body).unwrap()["session_binding"].clone();
    let named: serde_json::Value = current_likes_binding(&h, &cookie).into();
    assert_eq!(names(call("GET", "/v1/me/library", "", true, None)), named);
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
    let mine = current_likes_binding(&h, &cookie);
    let import = |items: Vec<String>| write("POST", "/v1/me/library/import", &format!(r#"{{"session_binding":"{mine}","items":[{}]}}"#, items.join(",")));
    assert_eq!(import(vec![item(OTHER), item(OTHER)]).status, 422);
    assert_eq!(import(vec![item(ALBUM); 501]).status, 422);
    let imported = import(vec![item(OTHER)]);
    assert_eq!(names(import(vec![item(OTHER)])), named);
    assert_eq!(ids(imported).len(), 3);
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

#[test]
fn saved_albums_read_back_with_the_cover_their_page_shows() {
    use crate::catalogue_detail::{AlbumInfo, AlbumPage, Edition};
    let id = |n: u32| format!("aaaaaaaa-0000-4000-8000-{n:012}");
    let (h, cookie, _) = play_bearer_harness("library:read", false);
    let (shown, shown_too, release, artist) = (id(10), id(11), id(20), id(30));
    let group_page = |group: &str, edition: &str| AlbumPage {
        album: AlbumInfo {
            hit: crate::catalogue_search::AlbumHit {
                mbid: group.into(),
                title: "Album".into(),
                r#type: None,
                year: None,
                artist_mbid: None,
                artist: None,
                art_url: format!("/v1/release-groups/{group}/art"),
            },
            release_mbid: None,
            disambiguation: None,
        },
        requested: None,
        editions: vec![Edition {
            release: edition.into(),
            title: "Album".into(),
            year: Some(1999),
            countries: Vec::new(),
            disambiguation: None,
            tracks: Vec::new(),
        }],
    };
    h.store.group_pages.replace(vec![group_page(&shown, &id(101)), group_page(&shown_too, &id(102))]);
    let save = |kind: &str, id: &str, art: &str| {
        let body = format!(r#"{{"title":"T","subtitle":"","art_path":"{art}"}}"#);
        let path = format!("/v1/me/library/{kind}/{id}");
        assert_eq!(h.call_full("PUT", &path, Some(body), Some(cookie.clone()), Some(ORIGIN)).status, 200);
    };
    save("album", &shown, &format!("/v1/art/release-group/{shown}/500"));
    save("album", &shown_too, "/v1/art/x");
    save("album", &release, &format!("/v1/art/release/{release}/1200"));
    save("artist", &artist, &format!("/v1/art/artist/{artist}/500"));
    let stored = || {
        let rows = h.store.member_library.borrow();
        rows.iter().map(|(_, i)| (i.id.clone(), i.art_path.clone())).collect::<Vec<_>>()
    };
    let before = stored();
    let response = h.call_full("GET", "/v1/me/library", None, Some(cookie.clone()), None);
    assert_eq!(response.status, 200, "{}", response.body);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    let art = |id: &str| {
        let items = body["items"].as_array().unwrap().iter();
        items.filter(|i| i["id"] == id).map(|i| i["art_path"].clone()).next().unwrap()
    };
    // The size the client saved is kept, and a path with none gets 250.
    assert_eq!(art(&shown), format!("/v1/art/release/{}/500", id(101)));
    assert_eq!(art(&shown_too), format!("/v1/art/release/{}/250", id(102)));
    assert_eq!(art(&release), format!("/v1/art/release/{release}/1200"));
    assert_eq!(art(&artist), format!("/v1/art/artist/{artist}/500"));
    assert_eq!(stored(), before);
}

#[test]
fn saved_albums_and_artists_change_only_for_the_sign_in_that_a_request_names() {
    let h = harness();
    seed_user(&h, "alice", "alice@example.com");
    seed_user(&h, "bob", "bob@example.com");
    let [earlier, alice, bob] = ["alice@example.com", "alice@example.com", "bob@example.com"].map(|email| magic_login(&h, email));
    let of = |cookie: &str| current_likes_binding(&h, cookie);
    let call = |method: &str, path: &str, cookie: &str, binding: Option<&str>, body: serde_json::Value| {
        let req = Request {
            method: method.into(),
            path: path.into(),
            cookie: Some(cookie.into()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: if body.is_null() { Vec::new() } else { body.to_string().into_bytes() },
        };
        let resp = block_on(handle_with_session_binding(&h.ctx(), &req, binding));
        (resp.status, resp.body)
    };
    let list = |cookie: &str| {
        let body: serde_json::Value = serde_json::from_str(&call("GET", "/v1/me/library", cookie, None, serde_json::Value::Null).1).unwrap();
        body["items"].as_array().unwrap().iter().map(|item| (item["title"].as_str().unwrap().to_owned(), item["pinned_at"].is_null())).collect::<Vec<_>>()
    };
    let refused = (412, r#"{"error":"session binding mismatch"}"#.to_string());
    for (n, kind) in ["album", "artist"].into_iter().enumerate() {
        let id = format!("aaaaaaaa-0000-4000-8000-{n:012}");
        let one = format!("/v1/me/library/{kind}/{id}");
        let (pin, saved) = (format!("{one}/pin"), serde_json::json!({"title": "Saved", "subtitle": ""}));
        let import = |cookie: &str, binding: Option<serde_json::Value>| {
            let mut body = serde_json::json!({"items": [{"kind": kind, "id": id, "title": "Imported", "subtitle": "", "art_path": null, "saved_at": 5}]});
            if let Some(binding) = binding {
                body["session_binding"] = binding;
            }
            call("POST", "/v1/me/library/import", cookie, None, body)
        };
        for binding in [of(&alice), of(&earlier), String::new(), "nope".into()] {
            assert_eq!(import(&bob, Some(binding.into())), refused, "{kind}");
        }
        assert_eq!(import(&alice, Some(of(&earlier).into())), refused, "{kind} of an earlier sign-in of the same member");
        assert_eq!(import(&alice, Some(1.into())).0, 422);
        assert_eq!((list(&alice), list(&bob)), (vec![], vec![]), "{kind}");
        assert_eq!(import(&alice, Some(of(&alice).into())).0, 200);
        assert_eq!((list(&alice), list(&bob)), (vec![("Imported".into(), true)], vec![]), "{kind}");
        // A page from before this names no sign-in, and its items can be of the member before.
        assert_eq!(import(&bob, None), refused);
        assert_eq!(import(&bob, Some(of(&bob).into())).0, 200);
        // One click, sent with the cookie of someone else who has the same item.
        let (before, a) = (list(&bob), of(&alice));
        assert_eq!(call("PUT", &one, &bob, Some(&a), saved.clone()), refused);
        assert_eq!(call("PUT", &pin, &bob, Some(&a), serde_json::json!({"pinned": true})), refused);
        assert_eq!(call("DELETE", &one, &bob, Some(&a), serde_json::Value::Null), refused);
        assert_eq!(list(&bob), before, "{kind}");
        for binding in [Some(of(&bob)), None] {
            assert_eq!(call("PUT", &one, &bob, binding.as_deref(), saved.clone()).0, 200);
            assert_eq!(call("PUT", &pin, &bob, binding.as_deref(), serde_json::json!({"pinned": true})).0, 200);
            assert_eq!(list(&bob), [("Saved".into(), false)], "{kind}");
            assert_eq!(call("DELETE", &one, &bob, binding.as_deref(), serde_json::Value::Null).0, 200);
            assert_eq!(list(&bob), [], "{kind}");
        }
        assert_eq!(call("DELETE", &one, &alice, None, serde_json::Value::Null).0, 200);
    }
}
