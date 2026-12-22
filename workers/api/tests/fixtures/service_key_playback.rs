#[test]
fn service_key_plays_take_the_private_path_only_when_armed() {
    use crate::private_playback::browser::ServiceOpen;
    let (mut h, cookie, secret) = play_bearer_harness("stream:read", false);
    h.config = h.config.with_headless_playback(true);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"owner","invite_ids":[1],"expires_at":1800000000}"#,
    );
    let credential = block_on(h.store.native_credentials_for_user("user-plays-1")).unwrap()[0]
        .record
        .id
        .clone();
    let call = |body: serde_json::Value| {
        let req = Request {
            method: "POST".into(),
            path: "/v1/plays".into(),
            cookie: None,
            origin: None,
            authorization: Some(format!("Bearer {secret}")),
            stripe_signature: None,
            body: body.to_string().into_bytes(),
        };
        let resp = block_on(handle(&h.ctx(), &req));
        let json = serde_json::from_str(&resp.body).unwrap_or(serde_json::Value::Null);
        (resp.status, json, resp.retry_after)
    };
    let recording = "12345678-2222-4333-8444-555555555555";
    let start = serde_json::json!({"track_id": recording, "session_id": "guild-1"});
    // Unarmed private storage never consults the service path.
    let (ordinary, ..) = call(start.clone());
    assert!(h.store.service_open_calls.borrow().is_empty());
    h.store.browser_playback_armed.set(true);
    let receipt = browser_playback_relay::BrowserReceipt {
        recording_mbid: Some(recording.into()),
        user_id: "user-plays-1".into(),
        session_binding: format!("service:{credential}"),
        lease: crate::playback::LeaseRow {
            session_id: "guild-1".into(),
            track_id: "track-9".into(),
            play_id: format!("private_browser_{}", "A".repeat(22)),
            epoch: 2,
            expires_at: NOW + 300,
            continuation_deadline: NOW + 300,
        },
        artifact_sha256: "a".repeat(64),
        duration_ms: 180_000.try_into().unwrap(),
        grant: crate::play_grant::IssuedGrant {
            token: "v4.service-fixture.signature".into(),
            exp_unix: NOW + 300,
        },
    };
    let foreign = browser_playback_relay::BrowserReceipt {
        user_id: "someone-else".into(),
        ..receipt.clone()
    };
    h.store.service_opens.replace(vec![
        ServiceOpen::Opened(receipt.clone()),
        ServiceOpen::Held {
            max_streams: 3,
            retry_after_secs: 40,
        },
        ServiceOpen::Refused,
        ServiceOpen::Opened(foreign),
        ServiceOpen::Renewal,
        ServiceOpen::NotService,
    ]);
    let (status, body, _) = call(start.clone());
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["grant"], "v4.service-fixture.signature");
    assert_eq!(body["play_id"], receipt.lease.play_id.as_str());
    assert_eq!(body["lease_epoch"], 2);
    assert_eq!(body["expires_at"], NOW + 300);
    assert_eq!(body["heartbeat_interval_secs"], serde_json::Value::Null);
    assert_eq!(
        body["stream_url"],
        serde_json::json!(h.config.stream_url(recording))
    );
    let (status, _, retry_after) = call(start.clone());
    assert_eq!((status, retry_after), (429, Some(40)));
    assert_eq!(call(start.clone()).0, 403, "not admitted to this account");
    assert_eq!(call(start.clone()).0, 403, "a receipt for another account");
    let renewal = serde_json::json!({
        "track_id": recording, "session_id": "guild-1", "play_id": receipt.lease.play_id,
    });
    assert_eq!(call(renewal).0, 409);
    assert_eq!(call(start.clone()).0, ordinary, "an ordinary account");
    let calls = h.store.service_open_calls.borrow().clone();
    assert_eq!(calls.len(), 6);
    let expected = |renewal| {
        let ids = ("user-plays-1", credential.as_str(), recording, "guild-1");
        (
            ids.0.into(),
            ids.1.into(),
            ids.2.into(),
            ids.3.into(),
            renewal,
        )
    };
    assert_eq!(calls[0], expected(false));
    assert_eq!(calls[4], expected(true));
    // A cookie session never reaches the service path; a store error is 503.
    play_call(&h, &cookie, start.clone());
    assert_eq!(h.store.service_open_calls.borrow().len(), 6);
    assert_eq!(call(start).0, 503);
}
