fn fixture_token() -> String {
    ["v5", "live", "fixture"].join(".")
}

#[test]
fn service_key_live_play_follows_a_refused_library_start() {
    use crate::private_playback::{browser::ServiceOpen, live::LiveReceipt};
    let (mut h, _, secret) = play_bearer_harness("stream:read", false);
    h.config = h.config.with_headless_playback(true);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"owner","invite_ids":[1],"expires_at":1800000000}"#,
    );
    h.store.browser_playback_armed.set(true);
    let call = |session: &str| {
        let body = serde_json::json!({"track_id": RECORDING, "session_id": session});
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
        (
            resp.status,
            serde_json::from_str::<serde_json::Value>(&resp.body).unwrap_or_default(),
            resp.retry_after,
        )
    };
    const RECORDING: &str = "12345678-2222-4333-8444-555555555555";
    let live = LiveReceipt {
        lease: crate::playback::LeaseRow {
            session_id: "guild-1".into(),
            track_id: RECORDING.into(),
            play_id: format!("private_browser_{}", "A".repeat(22)),
            epoch: 4,
            expires_at: NOW + 600,
            continuation_deadline: NOW + 600,
        },
        grant: crate::play_grant::IssuedGrant {
            token: fixture_token(),
            exp_unix: NOW + 600,
        },
    };
    h.store.service_opens.replace(vec![
        ServiceOpen::Refused,
        ServiceOpen::Refused,
        ServiceOpen::Refused,
        ServiceOpen::Refused,
    ]);
    h.store.live_opens.replace(vec![
        ServiceOpen::Opened(live.clone()),
        ServiceOpen::Held {
            max_streams: 3,
            retry_after_secs: 25,
        },
        ServiceOpen::Refused,
    ]);
    let (status, body, _) = call("guild-1");
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["grant"], fixture_token().as_str());
    assert_eq!(body["play_id"], live.lease.play_id.as_str());
    assert_eq!(body["lease_epoch"], 4);
    assert_eq!(body["heartbeat_interval_secs"], serde_json::Value::Null);
    assert_eq!(
        body["stream_url"],
        serde_json::json!(h.config.stream_url(RECORDING))
    );
    let (status, _, retry_after) = call("guild-1");
    assert_eq!((status, retry_after), (429, Some(25)), "every stream is live");
    assert_eq!(call("guild-1").0, 403, "no open live request for the track");
    assert_eq!(call("guild-1").0, 403, "an ordinary refusal stays a refusal");
    let calls = h.store.live_open_calls.borrow().clone();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        calls[0],
        ("user-plays-1".into(), RECORDING.into(), "guild-1".into())
    );
}
