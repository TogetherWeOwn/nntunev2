#[test]
fn radio_plays_what_the_member_can_play_in_a_fixed_order() {
    use crate::radio::{Candidate, Features, Kind, Pool, ResolvedSeed, Seed};
    const SEED: &str = "aaaaaaaa-0000-4000-8000-000000000001";
    const NEAR: &str = "aaaaaaaa-0000-4000-8000-000000000002";
    const FAR: &str = "aaaaaaaa-0000-4000-8000-000000000003";
    const UNPLAYABLE: &str = "aaaaaaaa-0000-4000-8000-000000000004";
    const ARTIST: &str = "bbbbbbbb-0000-4000-8000-000000000001";
    const OTHER_ARTIST: &str = "bbbbbbbb-0000-4000-8000-000000000002";
    let (mut h, cookie, secret) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    seed_catalogue(&h);
    h.store.browser_playback_armed.set(true);
    {
        let mut playable = h.store.browser_playable.borrow_mut();
        for (mbid, track) in [(SEED, "t-seed"), (NEAR, "t-near"), (FAR, "t-far")] {
            playable.push((
                mbid.into(),
                crate::catalogue::Audio {
                    release: None,
                    track_id: Some(track.into()),
                    position: None,
                },
            ));
        }
    }
    let song = |mbid: &str, artist: &str, year: i16| Candidate {
        track: TrackDbRow {
            release_mbid: "cccccccc-0000-4000-8000-000000000001".into(),
            recording_mbid: mbid.into(),
            title: format!("Song {mbid}"),
            duration_ms: Some(1000),
            medium_no: Some(1),
            track_no: Some(1),
            release_title: "Album".into(),
            artist_mbid: Some(artist.into()),
            artist_name: Some("Artist".into()),
        },
        features: Features {
            artist_mbid: Some(artist.into()),
            year: Some(year),
            ..Default::default()
        },
    };
    let candidates = vec![
        song(FAR, OTHER_ARTIST, 2020),
        song(SEED, ARTIST, 1990),
        song(UNPLAYABLE, ARTIST, 1990),
        song(NEAR, ARTIST, 1991),
    ];
    let seed = |kind, mbid: &str| Seed {
        kind,
        mbid: mbid.into(),
    };
    let resolved = ResolvedSeed {
        seed: seed(Kind::Track, SEED),
        title: "Seed song".into(),
        artist: Some("Artist".into()),
        features: candidates[1].features.clone(),
    };
    h.store.radio_ingested.replace(
        candidates
            .iter()
            .map(|c| (c.track.recording_mbid.clone(), None))
            .collect(),
    );
    h.store.radio_pool.replace(Some(Pool {
        seeds: vec![resolved],
        candidates,
    }));
    // Through `route_path`, as the Worker sees it: the runtime path arrives without its query.
    let get = |path: &str, cookie: Option<String>| {
        let url = || url::Url::parse(&format!("https://example.test{path}")).ok();
        let path = crate::worker_entry::route_path(
            worker::Method::Get,
            path.split('?').next().unwrap().into(),
            url,
        );
        h.call_full("GET", &path, None, cookie, Some(ORIGIN))
    };
    let member = |path: &str| get(path, Some(cookie.clone()));
    let path = format!("/v1/radio?seed=track:{SEED}&limit=10");
    assert_eq!(get(&path, None).status, 401);
    let too_many = (0..11)
        .map(|n| format!("artist:bbbbbbbb-0000-4000-8000-{n:012}"))
        .collect::<Vec<_>>()
        .join(",");
    for bad in [
        "/v1/radio".to_owned(),
        format!("/v1/radio?limit=5&seed=nonsense:{SEED}"),
        format!("/v1/radio?seed=track:{SEED}&seed=track:{NEAR}"),
        format!("/v1/radio?seed=track:{SEED}&limit=0"),
        format!("/v1/radio?seed=track:{SEED}&limit=101"),
        format!("/v1/radio?seed=track:{SEED}&playable=1"),
        format!("/v1/radio?seed=track:{SEED}x"),
        format!("/v1/radio?seed={too_many}"),
    ] {
        assert_eq!(member(&bad).status, 422, "{bad}");
    }
    assert!(h.store.radio_asked.borrow().is_empty());

    let ids = |response: &Response| {
        let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
        body["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["mbid"].as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let response = member(&path);
    assert_eq!(response.status, 200, "{}", response.body);
    // The seed first, then the playable songs, nearest first. The unplayable
    // song ranks above them and is skipped, not asked for again.
    assert_eq!(ids(&response), [SEED, NEAR, FAR]);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(
        body["seeds"],
        serde_json::json!([{"kind": "track", "mbid": SEED, "title": "Seed song", "artist": "Artist"}])
    );
    assert_eq!(body["items"][0]["track_id"], "t-seed");
    assert!(body["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|t| t["available"] == true));
    let (asked, mut recordings) = h.store.radio_asked.borrow()[0].clone();
    assert_eq!(asked, [seed(Kind::Track, SEED)]);
    recordings.sort();
    assert_eq!(recordings, [SEED, NEAR, FAR, UNPLAYABLE]);
    // Everything the mirror gave was cached, once per request.
    assert_eq!(h.store.radio_stored.borrow()[0].len(), 4);
    // The playable check got the shortlist, never the whole set.
    let mut checked = h.store.playable_reads.borrow()[0].clone().unwrap();
    checked.sort();
    assert_eq!(checked, recordings);
    // The same seeds and playable set give the same answer, and a short limit cuts it.
    assert_eq!(member(&path).body, response.body);
    assert_eq!(
        ids(&member(&format!("/v1/radio?seed=track:{SEED}&limit=2"))),
        [SEED, NEAR]
    );

    // The explicit mark rides on each song once it is known, and is left off while it is not.
    h.store.explicit.replace(HashMap::from([(NEAR.to_owned(), Some(true)), (FAR.to_owned(), Some(false))]));
    let marked: serde_json::Value = serde_json::from_str(&member(&path).body).unwrap();
    let marks: Vec<_> = marked["items"].as_array().unwrap().iter().map(|t| t.get("explicit").cloned()).collect();
    assert_eq!(marks, [None, Some(true.into()), Some(false.into())], "{marked}");
    h.store.explicit.replace(HashMap::new());

    h.store.radio_pool.replace(None);
    assert_eq!(member(&path).status, 404);
    let asked = h.store.radio_asked.borrow().len();
    let checks = h.store.playable_reads.borrow().len();
    // Browser playback off: nothing is playable, and nothing is asked.
    h.store.browser_playback_armed.set(false);
    let response = member(&path);
    assert_eq!(response.status, 200, "{}", response.body);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    assert_eq!(
        (
            body["seeds"].as_array().unwrap().len(),
            body["items"].as_array().unwrap().len()
        ),
        (0, 0)
    );
    assert_eq!(h.store.radio_asked.borrow().len(), asked);
    assert_eq!(h.store.playable_reads.borrow().len(), checks);
    // An API key never reads it.
    let bearer = Request {
        method: "GET".into(),
        path: path.clone(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {secret}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 404);
}

#[test]
fn radio_checks_playability_of_a_bounded_shortlist() {
    use crate::radio::{Candidate, Features, Kind, Pool, ResolvedSeed, Seed};
    const ARTIST: &str = "bbbbbbbb-0000-4000-8000-000000000001";
    let (mut h, cookie, _) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    seed_catalogue(&h);
    h.store.browser_playback_armed.set(true);
    let features = Features {
        artist_mbid: Some(ARTIST.into()),
        year: Some(1990),
        ..Default::default()
    };
    let candidates: Vec<Candidate> = (1..=1000)
        .map(|n| Candidate {
            track: TrackDbRow {
                release_mbid: "cccccccc-0000-4000-8000-000000000001".into(),
                recording_mbid: format!("aaaaaaaa-0000-4000-8000-{n:012}"),
                title: format!("Song {n}"),
                duration_ms: Some(1000),
                medium_no: Some(1),
                track_no: Some(1),
                release_title: "Album".into(),
                artist_mbid: Some(ARTIST.into()),
                artist_name: Some("Artist".into()),
            },
            features: features.clone(),
        })
        .collect();
    {
        let mut playable = h.store.browser_playable.borrow_mut();
        for c in candidates.iter().step_by(2) {
            playable.push((
                c.track.recording_mbid.clone(),
                crate::catalogue::Audio {
                    release: None,
                    track_id: Some(format!("t-{}", c.track.title)),
                    position: None,
                },
            ));
        }
    }
    // 400 songs are cached; the mirror is asked for 60 of the 600 that are not.
    h.store.radio_ingested.replace(
        candidates
            .iter()
            .enumerate()
            .map(|(n, c)| {
                let cached = (n < 400).then(|| c.clone());
                (c.track.recording_mbid.clone(), cached)
            })
            .collect(),
    );
    h.store.radio_pool.replace(Some(Pool {
        seeds: vec![ResolvedSeed {
            seed: Seed {
                kind: Kind::Artist,
                mbid: ARTIST.into(),
            },
            title: "Artist".into(),
            artist: None,
            features,
        }],
        candidates: candidates[400..460].to_vec(),
    }));
    let path = format!("/v1/radio?seed=artist:{ARTIST}&limit=100");
    let response = h.call_full("GET", &path, None, Some(cookie), Some(ORIGIN));
    assert_eq!(response.status, 200, "{}", response.body);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    let items = body["items"].as_array().unwrap();
    assert_eq!(items.len(), 100);
    assert!(items
        .iter()
        .all(|t| t["available"] == true && t["track_id"].is_string()));
    // One check of at most 300 songs, though 1000 were ranked.
    let asked = h.store.playable_reads.borrow();
    assert_eq!(asked.len(), 1);
    assert_eq!(asked[0].as_ref().map(Vec::len), Some(300));
    // The mirror was asked for the first 60 songs not cached, and no more.
    let asked_ids = h.store.radio_asked.borrow()[0].1.clone();
    assert_eq!(asked_ids.len(), 60);
}

#[test]
fn radio_ranks_cached_songs_and_caches_sixty_more_per_request() {
    use crate::radio::{Candidate, Features, Kind, Pool, ResolvedSeed, Seed};
    const ARTIST: &str = "bbbbbbbb-0000-4000-8000-000000000001";
    let (mut h, cookie, _) = play_bearer_harness("library:read", false);
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        r#"{"owner_user_id":"user-plays-1","invite_ids":[1],"expires_at":1800000000}"#,
    );
    seed_catalogue(&h);
    h.store.browser_playback_armed.set(true);
    let features = Features {
        artist_mbid: Some(ARTIST.into()),
        year: Some(1990),
        ..Default::default()
    };
    let song = |n: usize| Candidate {
        track: TrackDbRow {
            release_mbid: "cccccccc-0000-4000-8000-000000000001".into(),
            recording_mbid: format!("aaaaaaaa-0000-4000-8000-{n:012}"),
            title: format!("Song {n}"),
            duration_ms: Some(1000),
            medium_no: Some(1),
            track_no: Some(1),
            release_title: "Album".into(),
            artist_mbid: Some(ARTIST.into()),
            artist_name: Some("Artist".into()),
        },
        features: features.clone(),
    };
    let all: Vec<Candidate> = (1..=100).map(song).collect();
    {
        let mut playable = h.store.browser_playable.borrow_mut();
        for c in &all {
            playable.push((
                c.track.recording_mbid.clone(),
                crate::catalogue::Audio {
                    release: None,
                    track_id: Some(format!("t-{}", c.track.title)),
                    position: None,
                },
            ));
        }
    }
    // 30 songs are cached and 70 are not; the mirror answers for the 60 asked.
    h.store.radio_ingested.replace(
        all.iter()
            .enumerate()
            .map(|(n, c)| (c.track.recording_mbid.clone(), (n < 30).then(|| c.clone())))
            .collect(),
    );
    h.store.radio_pool.replace(Some(Pool {
        seeds: vec![ResolvedSeed {
            seed: Seed {
                kind: Kind::Artist,
                mbid: ARTIST.into(),
            },
            title: "Artist".into(),
            artist: None,
            features,
        }],
        candidates: all[30..90].to_vec(),
    }));
    let path = format!("/v1/radio?seed=artist:{ARTIST}&limit=100");
    let ask = |h: &Harness| h.call_full("GET", &path, None, Some(cookie.clone()), Some(ORIGIN));
    let response = ask(&h);
    assert_eq!(response.status, 200, "{}", response.body);
    let body: serde_json::Value = serde_json::from_str(&response.body).unwrap();
    // The 30 cached songs and the 60 filled ones rank together; 10 are not known yet.
    assert_eq!(body["items"].as_array().unwrap().len(), 90);
    let asked = h.store.radio_asked.borrow()[0].1.clone();
    let first_missing: Vec<String> = all[30..90]
        .iter()
        .map(|c| c.track.recording_mbid.clone())
        .collect();
    assert_eq!(asked, first_missing);
    let stored = h.store.radio_stored.borrow()[0].clone();
    assert_eq!(stored, all[30..90]);

    // A cache write that fails still answers the same radio.
    h.store.radio_store_fails.set(true);
    let again = ask(&h);
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(again.body, response.body);
    assert_eq!(h.store.radio_stored.borrow().len(), 2);
}
