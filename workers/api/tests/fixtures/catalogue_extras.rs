// Handler-level cases for the artist, genre, release and credit reads:
// routing, auth, id and query checks, and the request each path asks the store.
#[test]
fn catalogue_extras_route_check_and_answer() {
    use crate::catalogue_extras::Extra;
    let id = |n: u32| format!("bbbbbbbb-0000-4000-8000-{n:012}");
    let (mut h, cookie, secret) = play_bearer_harness("library:read", false);
    h.config = h.config.with_headless_playback(true);
    let get = |h: &Harness, path: &str| {
        let req = Request {
            method: "GET".into(),
            path: path.into(),
            cookie: Some(cookie.clone()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: Vec::new(),
        };
        let response = block_on(handle(&h.ctx(), &req));
        let body = serde_json::from_str::<serde_json::Value>(&response.body).unwrap_or_default();
        (response.status, body)
    };
    let asked = |h: &Harness| h.store.extra_asked.borrow().last().cloned();
    let canned = serde_json::json!({"items": [{"mbid": id(9)}], "next_cursor": null});
    h.store.extra_answer.replace(Some(canned.clone()));

    // Each path asks the store for exactly its own request, with defaults applied.
    let cases = [
        (format!("/v1/artists/{}/about", id(1)), Extra::ArtistAbout(id(1))),
        (
            format!("/v1/artists/{}/about", id(1).to_ascii_uppercase()),
            Extra::ArtistAbout(id(1)),
        ),
        (
            format!("/v1/artists/{}/related", id(1)),
            Extra::ArtistRelated { mbid: id(1), limit: 12 },
        ),
        (
            format!("/v1/artists/{}/related?limit=30", id(1)),
            Extra::ArtistRelated { mbid: id(1), limit: 30 },
        ),
        ("/v1/genres".into(), Extra::Genres),
        (
            format!("/v1/genres/{}/artists", id(4)),
            Extra::GenreArtists { mbid: id(4), limit: 30, after: None },
        ),
        (format!("/v1/release-groups/{}/info", id(5)), Extra::ReleaseInfo(id(5))),
        (format!("/v1/tracks/{}/credits", id(6)), Extra::Credits(id(6))),
    ];
    for (path, want) in cases {
        let (status, body) = get(&h, &path);
        assert_eq!((status, &body), (200, &canned), "{path}");
        assert_eq!(asked(&h), Some(want), "{path}");
    }

    // A forwarded cursor decodes to the key it was cut from.
    let cursor = crate::b64::encode(format!("c1:{}:Radiohead", id(7)).as_bytes());
    get(&h, &format!("/v1/genres/{}/artists?limit=60&cursor={cursor}", id(4)));
    let Some(Extra::GenreArtists { limit, after, .. }) = asked(&h) else {
        panic!("genre artists request expected");
    };
    assert_eq!((limit, after.map(|c| c.encode())), (60, Some(cursor)));

    // An unknown or unloaded id is the plain 404, and so is a malformed one
    // (which never reaches the store).
    h.store.extra_answer.replace(None);
    for path in [
        format!("/v1/artists/{}/about", id(1)),
        format!("/v1/artists/{}/related", id(1)),
        format!("/v1/genres/{}/artists", id(4)),
        format!("/v1/release-groups/{}/info", id(5)),
        format!("/v1/tracks/{}/credits", id(6)),
    ] {
        assert_eq!(get(&h, &path).0, 404, "{path}");
    }
    let before = h.store.extra_asked.borrow().len();
    for path in [
        "/v1/artists/not-an-mbid/about",
        "/v1/genres/not-an-mbid/artists",
        "/v1/release-groups/not-an-mbid/info",
        "/v1/tracks/not-an-mbid/credits",
        "/v1/artists//about",
        "/v1/artists/x/about/more",
        "/v1/events",
    ] {
        assert_eq!(get(&h, path).0, 404, "{path}");
    }
    assert_eq!(h.store.extra_asked.borrow().len(), before, "malformed ids stop before the store");

    // An empty list is a 200, not a 404.
    let empty = serde_json::json!({"items": []});
    h.store.extra_answer.replace(Some(empty.clone()));
    assert_eq!(get(&h, "/v1/genres"), (200, empty));

    // Bad queries and cursors are 422 and never reach the store.
    let before = h.store.extra_asked.borrow().len();
    for path in [
        format!("/v1/artists/{}/related?limit=0", id(1)),
        format!("/v1/artists/{}/related?limit=31", id(1)),
        format!("/v1/artists/{}/related?limit=x", id(1)),
        format!("/v1/artists/{}/related?limit=1&limit=2", id(1)),
        format!("/v1/artists/{}/related?x=1", id(1)),
        format!("/v1/artists/{}/about?x=1", id(1)),
        "/v1/genres?limit=1".into(),
        format!("/v1/genres/{}/artists?limit=61", id(4)),
        format!("/v1/genres/{}/artists?limit=", id(4)),
        format!("/v1/genres/{}/artists?cursor=e30", id(4)),
        format!("/v1/genres/{}/artists?cursor=!!", id(4)),
        format!("/v1/release-groups/{}/info?x=1", id(5)),
    ] {
        let (status, body) = get(&h, &path);
        assert_eq!((status, body["code"].as_str()), (422, Some("validation_failed")), "{path} {body}");
    }
    assert_eq!(h.store.extra_asked.borrow().len(), before);

    // Signed out is 401; a `library:read` bearer reads like the session does.
    let anonymous = Request {
        method: "GET".into(),
        path: "/v1/genres".into(),
        cookie: None,
        origin: None,
        authorization: None,
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &anonymous)).status, 401);
    let bearer = Request {
        authorization: Some(format!("Bearer {secret}")),
        ..anonymous
    };
    assert_eq!(block_on(handle(&h.ctx(), &bearer)).status, 200);
}

// The worker runtime strips the query; only the list routes get it back.
#[test]
fn catalogue_extras_keep_their_query_through_the_worker_entry() {
    let id = "bbbbbbbb-0000-4000-8000-000000000001";
    let path = |path: &str| {
        crate::worker_entry::route_path(worker::Method::Get, path.into(), || {
            url::Url::parse(&format!("https://example.test{path}?limit=5")).ok()
        })
    };
    for kept in [format!("/v1/artists/{id}/related"), format!("/v1/genres/{id}/artists")] {
        assert_eq!(path(&kept), format!("{kept}?limit=5"));
    }
    for bare in [
        format!("/v1/artists/{id}/about"),
        "/v1/genres".into(),
        format!("/v1/release-groups/{id}/info"),
        format!("/v1/tracks/{id}/credits"),
    ] {
        assert_eq!(path(&bare), bare);
    }
}

#[test]
fn catalogue_extras_are_library_reads_and_nothing_else() {
    use crate::native_rest::{scope_for_operation, RouteDecision, Scope};
    let id = "bbbbbbbb-0000-4000-8000-000000000001";
    for path in [
        format!("/v1/artists/{id}/about"),
        format!("/v1/artists/{id}/related"),
        "/v1/genres".into(),
        format!("/v1/genres/{id}/artists"),
        format!("/v1/release-groups/{id}/info"),
        format!("/v1/tracks/{id}/credits"),
    ] {
        assert_eq!(scope_for_operation("GET", &path), RouteDecision::Bearer(Scope::LibraryRead), "{path}");
        assert_eq!(scope_for_operation("POST", &path), RouteDecision::Deny, "{path}");
    }
    for path in [format!("/v1/genres/{id}"), "/v1/genres/".into(), "/v1/events".into()] {
        assert_eq!(scope_for_operation("GET", &path), RouteDecision::Deny, "{path}");
    }
}
