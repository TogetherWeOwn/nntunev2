#[test]
fn member_mixes_are_session_only_checked_and_never_cached() {
    let (mut h, cookie, secret) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    let get = |path: &str, cookie: Option<String>| {
        let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
        let path = crate::worker_entry::route_path(worker::Method::Get, path.split('?').next().unwrap().into(), url);
        h.call_full("GET", &path, None, cookie, None)
    };
    let artist = "aaaaaaaa-0000-4000-8000-000000000001";
    assert_eq!(get("/v1/me/mixes", None).status, 401);
    // Only `follow`, once, with at most 50 lowercase MBIDs.
    for bad in [
        "?follow=nope",
        "?follow=AAAAAAAA-0000-4000-8000-000000000001",
        "?x=1",
        &format!("?follow={artist}&follow={artist}"),
        &format!("?follow={artist},bbbbbbbb-0000-4000-8000-00000000000g"),
    ] {
        let response = get(&format!("/v1/me/mixes{bad}"), Some(cookie.clone()));
        assert_eq!(response.status, 422, "{bad}");
    }
    let many: Vec<String> = (0..51).map(|n| format!("aaaaaaaa-0000-4000-8000-{n:012}")).collect();
    assert_eq!(get(&format!("/v1/me/mixes?follow={}", many.join(",")), Some(cookie.clone())).status, 422);
    // Browser playback off: nothing to play, so an empty answer, not an error.
    let off = get("/v1/me/mixes", Some(cookie.clone()));
    assert_eq!(off.status, 200, "{}", off.body);
    assert!(off.extra_headers.iter().any(|(k, v)| k == "cache-control" && v == "no-store"));
    let body: serde_json::Value = serde_json::from_str(&off.body).unwrap();
    assert_eq!(body["mixes"], serde_json::json!([]));
    assert_eq!(body["reason"], serde_json::Value::Null);
    // On: the store's candidates are ranked; thin history says so. The playable
    // lookup is always bounded to the candidates, never the whole catalogue.
    h.store.browser_playback_armed.set(true);
    assert_eq!(get("/v1/me/mixes", Some(cookie.clone())).status, 503);
    let mut candidates = crate::mixes::Candidates::default();
    candidates.add_songs((0..crate::mixes::MAX_CANDIDATES + 50).map(|n| crate::mixes::Song {
        mbid: format!("00000000-0000-4000-8000-{n:012}"),
        ..Default::default()
    }));
    h.store.mix_candidates.replace(Some(candidates));
    let thin = get(&format!("/v1/me/mixes?follow={artist}%2C{artist}"), Some(cookie.clone()));
    assert_eq!(thin.status, 200, "{}", thin.body);
    let body: serde_json::Value = serde_json::from_str(&thin.body).unwrap();
    assert_eq!((body["mixes"].clone(), body["reason"].clone()), (serde_json::json!([]), "no_history".into()));
    assert_eq!(*h.store.playable_asked.borrow(), vec![Some(crate::mixes::MAX_CANDIDATES)]);
    // With Tailored recommendations off nothing is read for the mixes.
    h.store
        .member_settings
        .borrow_mut()
        .entry("user-plays-1".into())
        .or_default()
        .tailored_recommendations = false;
    let off = get("/v1/me/mixes", Some(cookie.clone()));
    let body: serde_json::Value = serde_json::from_str(&off.body).unwrap();
    assert_eq!((body["mixes"].clone(), body["reason"].clone()), (serde_json::json!([]), "tailored_off".into()));
    assert_eq!(h.store.playable_asked.borrow().len(), 1);
    // An API key never reads it.
    let bearer = Request {
        method: "GET".into(),
        path: "/v1/me/mixes".into(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 404);
}

#[test]
fn a_first_save_keeps_the_starter_mix_and_a_full_one_reads_no_starters() {
    use crate::mixes::{Candidates, Mark, Song, MIN_TRACKS};
    let (mut h, cookie, _) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    h.store.browser_playback_armed.set(true);
    let song = |n: usize| Song {
        mbid: format!("00000000-0000-4000-8000-{n:012}"),
        title: format!("Song {n}"),
        artist_mbid: Some(format!("a0000000-0000-4000-8000-{n:012}")),
        release_mbid: Some(format!("b0000000-0000-4000-8000-{n:012}")),
        medium_no: Some(1),
        track_no: Some(1),
        ..Song::default()
    };
    // Songs 90 to 99 are published but not for this member.
    h.store.browser_playable.replace((0..90).map(|n| (song(n).mbid, crate::catalogue::Audio {
        release: song(n).release_mbid, position: Some((1, 1)), track_id: Some(format!("t-{n}")),
    })).collect());
    let mut starters = Candidates::default();
    starters.add_songs((60..100).map(song));
    h.store.mix_starters.replace(starters);
    let discover = |saves: std::ops::Range<usize>, reads: usize| {
        let mut own = Candidates::new(Vec::new(), saves.clone().map(|n| Mark::LoveTrack(song(n).mbid)).collect(), Vec::new());
        own.add_songs(saves.map(song));
        h.store.mix_candidates.replace(Some(own));
        h.store.mix_starter_reads.set(0);
        let response = h.call_full("GET", "/v1/me/mixes", None, Some(cookie.clone()), None);
        assert_eq!(response.status, 200, "{}", response.body);
        assert_eq!(h.store.mix_starter_reads.get(), reads);
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        let mix = body["mixes"].as_array().unwrap().iter().find(|mix| mix["id"] == "discover").unwrap().clone();
        mix["tracks"].as_array().unwrap().iter().map(|t| t["track_id"].as_str().unwrap().to_owned()).collect::<std::collections::BTreeSet<_>>()
    };
    let start = discover(0..0, 1);
    assert!(start.len() >= MIN_TRACKS);
    // The song was saved from the starter mix, so every song of that mix is still there.
    assert_eq!(discover(60..61, 1), start);
    assert_eq!(discover(0..50, 0).len(), 50);
}
