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
    let (from, from_nothing) = (format!("{order}?from={}", "a".repeat(64)), format!("{order}?from="));
    for (method, path, body) in [
        ("POST", "/v1/me/playlists", "[]"),
        ("POST", "/v1/me/playlists", r#"{"name":"  "}"#),
        ("POST", "/v1/me/playlists", r#"{"request_key":"again"}"#),
        ("POST", duplicate.as_str(), r#"{"request_key":"again"}"#),
        ("POST", duplicate.as_str(), r#"{"name":"x"}"#),
        ("POST", "/v1/me/playlists", r#"{"track_mbids":["nope"]}"#),
        ("POST", "/v1/me/playlists", r#"{"owner":"x"}"#),
        ("POST", "/v1/me/playlists?daylist=", "{}"),
        ("POST", "/v1/me/playlists?daylist=2026-12-22-noon", "{}"),
        ("POST", "/v1/me/playlists?daylist=2026-12-2é-night", "{}"),
        ("PATCH", list.as_str(), r#"{"description":"x","name":""}"#),
        ("POST", tracks.as_str(), "{}"),
        ("PUT", order.as_str(), r#"{"track_mbids":["x"]}"#),
        ("PUT", from_nothing.as_str(), r#"{"track_mbids":[]}"#),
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
        ("POST", "/v1/me/playlists?daylist=2026-12-22-evening", r#"{"name":"Mix"}"#),
        ("PATCH", list.as_str(), r#"{"folder_id":null}"#),
        ("POST", "/v1/me/playlists", r#"{"request_key":"aaaaaaaa-0000-4000-8000-000000000001"}"#),
        ("POST", duplicate.as_str(), r#"{"request_key":"aaaaaaaa-0000-4000-8000-000000000001"}"#),
        ("POST", duplicate.as_str(), "{}"),
        ("POST", duplicate.as_str(), ""),
        ("DELETE", track.as_str(), ""),
        ("PUT", from.as_str(), r#"{"track_mbids":[]}"#),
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
    // The part of the day a Daylist came from, and the recommendations query, survive the production router.
    let url = || url::Url::parse("https://example.test/v1/me/playlists?daylist=2026-12-22-evening").ok();
    let routed = crate::worker_entry::route_path(worker::Method::Post, "/v1/me/playlists".into(), url);
    assert_eq!(routed, "/v1/me/playlists?daylist=2026-12-22-evening");
    let url = || url::Url::parse(&format!("https://example.test{list}/recommendations?limit=5")).ok();
    let routed = crate::worker_entry::route_path(worker::Method::Get, format!("{list}/recommendations"), url);
    assert_eq!(routed, format!("{list}/recommendations?limit=5"));
    // So does the order that a new one changes.
    let url = || url::Url::parse(&format!("https://example.test{from}")).ok();
    let routed = crate::worker_entry::route_path(worker::Method::Put, order.clone(), url);
    assert_eq!(routed, from);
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

#[test]
fn a_playlist_import_reaches_the_store_only_for_the_sign_in_it_names() {
    let h = harness();
    seed_user(&h, "alice", "alice@example.com");
    seed_user(&h, "bob", "bob@example.com");
    let [earlier, alice, bob] = ["alice@example.com", "alice@example.com", "bob@example.com"].map(|email| magic_login(&h, email));
    let import = |cookie: &str, binding: Option<serde_json::Value>| {
        let mut body = serde_json::json!({"playlists": [{"local_id": "old", "name": "Old", "track_mbids": []}]});
        if let Some(binding) = binding {
            body["session_binding"] = binding;
        }
        let resp = h.call_full("POST", "/v1/me/playlists/import", Some(body.to_string()), Some(cookie.into()), Some(ORIGIN));
        (resp.status, resp.body)
    };
    let of = |cookie: &str| Some(current_likes_binding(&h, cookie).into());
    // The fake has no store for playlists, so 503 means that the request got there.
    assert_eq!(import(&alice, of(&alice)).0, 503);
    assert_eq!(import(&bob, of(&bob)).0, 503);
    let refused = (412, r#"{"error":"session binding mismatch"}"#.to_string());
    for binding in [of(&alice), of(&earlier), Some("".into()), Some("nope".into())] {
        assert_eq!(import(&bob, binding), refused);
    }
    assert_eq!(import(&alice, of(&earlier)), refused, "an earlier sign-in of the same member");
    assert_eq!(import(&alice, Some(1.into())).0, 422);
    // A page from before this names no sign-in, and it can be of the member before.
    assert_eq!(import(&alice, None), refused);
}

#[test]
fn a_page_from_before_that_could_not_send_its_playlists_signs_nobody_in_until_it_is_reloaded() {
    let h = harness();
    seed_user(&h, "alice", "alice@example.com");
    seed_user(&h, "bob", "bob@example.com");
    let alice = magic_login(&h, "alice@example.com");
    let ask = |method: &str, path: &str, cookie: Option<String>, body: serde_json::Value, named: Option<&str>| {
        let req = Request {
            method: method.into(),
            path: path.into(),
            cookie,
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: body.to_string().into_bytes(),
        };
        block_on(handle_with_session_binding(&h.ctx(), &req, named))
    };
    let old = |binding: Option<&str>| {
        let mut body = serde_json::json!({"playlists": [{"local_id": "old", "name": "Old", "track_mbids": []}]});
        if let Some(binding) = binding {
            body["session_binding"] = binding.into();
        }
        ask("POST", "/v1/me/playlists/import", Some(alice.clone()), body, None)
    };
    assert_eq!(old(Some("nope")).set_cookie, None, "a page of now");
    let refused = old(None);
    let set = refused.set_cookie.unwrap();
    assert!(set.contains("; HttpOnly; Secure; SameSite=Lax; Max-Age=2592000"), "{set}");
    let held = set.split(';').next().unwrap().to_owned();
    let items = serde_json::json!({"items": []});
    assert_eq!(ask("POST", "/v1/me/library/import", Some(alice.clone()), items, None).set_cookie, Some(set));

    h.call("POST", "/v1/auth/magic/start", serde_json::json!({"email": "bob@example.com"}));
    let token = h.mailer.sent.borrow().last().unwrap().1.clone();
    let finish = |cookie: Option<String>, named: Option<&str>| {
        ask("POST", "/v1/auth/magic/finish", cookie, serde_json::json!({"token": token}), named)
    };
    let refused = finish(Some(held.clone()), None);
    assert_eq!((refused.status, refused.set_cookie), (503, None));
    for path in ["/v1/auth/passkey/login/finish", "/v1/auth/passkey/register/finish"] {
        assert_eq!(ask("POST", path, Some(held.clone()), serde_json::json!({}), None).status, 503, "{path}");
        assert_eq!(ask("POST", path, None, serde_json::json!({}), None).status, 401, "{path}");
        assert_eq!(ask("POST", path, Some(held.clone()), serde_json::json!({}), Some("-")).status, 401, "{path}");
    }
    // Its library is not there, instead of a sign-in that has ended.
    let library = |cookie: &str, named: Option<&str>| {
        ask("GET", "/api/library", Some(cookie.into()), serde_json::Value::Null, named).status
    };
    assert_eq!(library(&held, None), 404);
    assert_eq!(library(&held, Some("-")), 401);
    assert_eq!(library("other=1", None), 401);
    assert_eq!(library(&format!("{held}; {alice}"), None), library(&alice, None));
    // After a reload the same link still works.
    assert_eq!(finish(Some(held), Some("-")).status, 200);
}

#[test]
fn a_change_that_names_its_sign_in_is_not_made_by_another_one() {
    let h = harness();
    seed_user(&h, "alice", "alice@example.com");
    let [earlier, alice] = ["alice@example.com"; 2].map(|email| magic_login(&h, email));
    let publish = |named: Option<&str>| {
        let req = Request {
            method: "PATCH".into(),
            path: "/v1/me/playlists/abcdefghijklmnopqrstuv".into(),
            cookie: Some(alice.clone()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: br#"{"is_public":true}"#.to_vec(),
        };
        block_on(handle_with_session_binding(&h.ctx(), &req, named)).status
    };
    // The fake has no store for playlists, so 503 means that the request got there.
    assert_eq!(publish(Some(&current_likes_binding(&h, &alice))), 503);
    assert_eq!(publish(Some(&current_likes_binding(&h, &earlier))), 412);
    assert_eq!(publish(None), 503);
}

#[test]
fn only_the_member_of_a_sign_in_gets_the_key_of_its_unsent_playlists_again() {
    let h = harness();
    seed_user(&h, "alice", "alice@example.com");
    seed_user(&h, "bob", "bob@example.com");
    let [earlier, alice, bob] = ["alice@example.com", "alice@example.com", "bob@example.com"].map(|email| magic_login(&h, email));
    let ask = |cookie: &str, body: serde_json::Value| {
        let resp = h.call_full("POST", "/v1/me/playlists/import/key", Some(body.to_string()), Some(cookie.into()), Some(ORIGIN));
        let answer: serde_json::Value = serde_json::from_str(&resp.body).unwrap();
        (resp.status, answer["nonce"].as_str().map(str::to_string), answer["key"].as_str().map(str::to_string))
    };
    let mark = mark_of(&h, &earlier);
    let again = |cookie: &str, mark: &str, nonce: &str| ask(cookie, serde_json::json!({"sign_in": mark, "nonce": nonce}));

    // Whoever is signed in can lock with a new key, and gets another one each time.
    let (status, nonce, key) = ask(&bob, serde_json::json!({"sign_in": mark}));
    let (nonce, key) = (nonce.unwrap(), key.unwrap());
    assert_eq!((status, b64url_decode(&key).unwrap().len()), (200, 32));
    assert_ne!(ask(&bob, serde_json::json!({"sign_in": mark})).2.unwrap(), key);
    // Only Alice opens, from this sign-in and from one after it.
    for cookie in [&earlier, &alice] {
        assert_eq!(again(cookie, &mark, &nonce), (200, Some(nonce.clone()), Some(key.clone())));
    }
    assert_eq!(again(&bob, &mark, &nonce), (403, None, None));
    assert_eq!(again(&alice, &b64url_encode(&[7; 32]), &nonce).0, 403);
    // The same nonce under a sign-in of Bob gives another key.
    assert_ne!(again(&bob, &mark_of(&h, &bob), &nonce).2.unwrap(), key);
    for bad in ["", "1", "99.abc", "x.abc"] {
        assert_eq!(again(&alice, &mark, bad).0, 422, "{bad}");
    }
    assert_eq!(ask(&alice, serde_json::json!({"sign_in": "short"})).0, 422);
    assert_eq!(h.call_full("POST", "/v1/me/playlists/import/key", Some("{}".into()), None, Some(ORIGIN)).status, 401);
    // After an end of the sign-in too: that is when a member comes back for them.
    for session in h.store.sessions.borrow_mut().values_mut() {
        session.revoked |= mark == b64url_encode(&session_mark(&session.id));
    }
    assert_eq!(again(&alice, &mark, &nonce).2.unwrap(), key);
    *h.store.fail_earlier_sign_in.borrow_mut() = true;
    assert_eq!(again(&alice, &mark, &nonce).0, 503);
}
