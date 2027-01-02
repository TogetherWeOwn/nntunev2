#[test]
fn member_device_routes_are_cookie_only_and_validate_before_the_store() {
    let (h, cookie, secret) = play_bearer_harness("library:read", false);
    let sync_body = r#"{"device_id":"tab-1","label":"Chrome on Mac","kind":"desktop"}"#;
    let command_body = r#"{"kind":"volume","args":{"level":40}}"#;
    let routes = [
        ("POST", "/v1/me/devices/sync", sync_body),
        ("POST", "/v1/me/devices/tab-2/commands", command_body),
        ("POST", "/v1/me/devices/tab-2/handoff", r#"{"from":"tab-1","local":true}"#),
        ("DELETE", "/v1/me/devices/tab-2", ""),
    ];
    for (method, path, body) in routes {
        let call = |cookie: Option<String>, origin: Option<&str>| {
            h.call_full(method, path, Some(body.to_string()), cookie, origin).status
        };
        assert_eq!(call(None, Some(ORIGIN)), 401, "{path} needs a session");
        assert_eq!(call(Some(cookie.clone()), None), 401, "{path} needs the exact Origin");
        // The fixture store keeps no devices, so a request that clears every
        // gate reaches it and answers the unavailable envelope.
        assert_eq!(call(Some(cookie.clone()), Some(ORIGIN)), 503, "{path}");
        assert_eq!(
            h.call_full("OPTIONS", path, None, None, Some(ORIGIN)).status,
            204,
            "{path} preflight"
        );
        let bearer = Request {
            method: method.into(),
            path: path.into(),
            cookie: None,
            origin: None,
            authorization: Some(format!("Bearer {secret}")),
            stripe_signature: None,
            body: body.as_bytes().to_vec(),
        };
        assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 404, "{path} bearer");
    }
    for bad in [
        r#"{"device_id":"tab-1","label":"Chrome","kind":"watch"}"#,
        r#"{"device_id":"a/b","label":"Chrome","kind":"phone"}"#,
        "[]",
    ] {
        let sync = h.call_full(
            "POST",
            "/v1/me/devices/sync",
            Some(bad.into()),
            Some(cookie.clone()),
            Some(ORIGIN),
        );
        assert_eq!(sync.status, 400, "{bad}");
    }
    for bad in [r#"{"kind":"stop"}"#, r#"{"kind":"volume","args":{"level":101}}"#, ""] {
        let command = h.call_full(
            "POST",
            "/v1/me/devices/tab-2/commands",
            Some(bad.into()),
            Some(cookie.clone()),
            Some(ORIGIN),
        );
        assert_eq!(command.status, 400, "{bad}");
    }
    for bad in [r#"{"from":"tab-1"}"#, r#"{"from":"a/b","local":true}"#, r#"{"from":"tab-1","local":false,"after":0}"#, "[]"] {
        let handoff = h.call_full(
            "POST",
            "/v1/me/devices/tab-2/handoff",
            Some(bad.into()),
            Some(cookie.clone()),
            Some(ORIGIN),
        );
        assert_eq!(handoff.status, 400, "{bad}");
    }
    for (body, status) in [(r#"{"visit":7}"#, 503), (r#"{"visit":-1}"#, 400), ("[]", 400)] {
        let sign_off = h.call_full("DELETE", "/v1/me/devices/tab-2", Some(body.into()), Some(cookie.clone()), Some(ORIGIN));
        assert_eq!(sign_off.status, status, "{body}");
    }
    // An id that cannot be a device id is no route at all.
    for path in [
        "/v1/me/devices/a%2Fb/commands",
        "/v1/me/devices/a/b/commands",
        "/v1/me/devices/",
        "/v1/me/devices",
    ] {
        let resp = h.call_full(
            "POST",
            path,
            Some(command_body.into()),
            Some(cookie.clone()),
            Some(ORIGIN),
        );
        assert_eq!(resp.status, 404, "{path}");
    }
}

#[test]
fn member_device_routes_refuse_a_player_of_another_session() {
    let h = play_harness();
    let cookie = play_user(&h);
    let binding = current_likes_binding(&h, &cookie);
    seed_user(&h, "other-user", "other@example.com");
    let other_account = magic_login(&h, "other@example.com");
    for (method, path, body) in [
        (
            "POST",
            "/v1/me/devices/sync",
            serde_json::json!({"device_id":"tab-1", "label":"Chrome", "kind":"desktop"}),
        ),
        (
            "POST",
            "/v1/me/devices/tab-2/commands",
            serde_json::json!({"kind":"pause"}),
        ),
        (
            "POST",
            "/v1/me/devices/tab-2/handoff",
            serde_json::json!({"from":"tab-1","local":true}),
        ),
        ("DELETE", "/v1/me/devices/tab-1", serde_json::json!({})),
    ] {
        let refused = bound_play_request(&h, &other_account, &binding, method, path, body.clone());
        assert_eq!(refused.status, 412, "{method} {path}");
        // The fixture store keeps no devices, so a request that clears the check answers 503.
        let own = bound_play_request(&h, &cookie, &binding, method, path, body);
        assert_eq!(own.status, 503, "{method} {path}");
    }
}

#[test]
fn member_device_sync_polls_never_touch_the_slot_store() {
    let (h, cookie, _) = play_bearer_harness("library:read", false);
    let slots = || h.store.rate_limit_slots.borrow().len();
    let before = slots();
    let sync_body = r#"{"device_id":"tab-1","label":"Chrome on Mac","kind":"desktop"}"#;
    for _ in 0..3 {
        let resp = h.call_full(
            "POST",
            "/v1/me/devices/sync",
            Some(sync_body.to_string()),
            Some(cookie.clone()),
            Some(ORIGIN),
        );
        assert_eq!(resp.status, 503);
    }
    assert_eq!(
        slots(),
        before,
        "sync polls must not reserve rate-limit slots"
    );
}
