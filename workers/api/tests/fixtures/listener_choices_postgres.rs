const HIDDEN_SONG: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const OTHER_SONG: &str = "aaaaaaaa-0000-4000-8000-000000000002";
const HIDDEN_ARTIST: &str = "bbbbbbbb-0000-4000-8000-000000000001";
const OTHER_ARTIST: &str = "bbbbbbbb-0000-4000-8000-000000000002";

impl<S: Store + SingleUseStore> Listener<S> {
    /// One request of a page, with this listener's cookie and the sign-in that the page names.
    async fn send(&self, named: Option<&str>, method: &str, path: &str, body: &Value) -> (u16, Value) {
        let request = Request {
            method: method.into(),
            path: path.into(),
            cookie: Some(self.cookie.clone()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: if body.is_null() { Vec::new() } else { body.to_string().into_bytes() },
        };
        let mut headers = HashMap::from([(PAGE_HEADER.to_owned(), "1".to_owned())]);
        headers.extend(named.map(|name| (SESSION_BINDING_HEADER.to_owned(), name.to_owned())));
        let ctx = self.ctx();
        let resp = crate::worker_entry::handle_with_transport_headers(&ctx, request, &headers).await;
        (resp.status, serde_json::from_str(&resp.body).unwrap_or_default())
    }

    async fn named(&self) -> String {
        self.binding().await.as_str().unwrap().to_owned()
    }
}

/// What the tables hold of a member's own choices, read past the API.
async fn choices(db: &Client, user: &str) -> Value {
    let sql = "SELECT jsonb_build_object(
        'hidden', (SELECT coalesce(jsonb_agg(jsonb_build_array(kind, mbid, title, artist) ORDER BY kind, mbid), '[]') FROM member_hidden WHERE user_id = $1),
        'settings', (SELECT jsonb_build_array(mono_audio, country) FROM member_settings WHERE user_id = $1),
        'taste', (SELECT coalesce(jsonb_agg(jsonb_build_array(kind, target_id) ORDER BY kind, target_id), '[]') FROM taste_exclusions WHERE user_id = $1))::text";
    let row = db.query_one(sql, &[&user]).await.unwrap();
    serde_json::from_str(row.get(0)).unwrap()
}

/// Every write of a member's own choices: hide, unhide, settings, and what stays out of the taste profile.
fn choice_writes() -> Vec<(&'static str, String, Value)> {
    let song = |id: &str| format!("/v1/me/hidden/tracks/{id}");
    let artist = |id: &str| format!("/v1/me/hidden/artists/{id}");
    let taste = "/v1/me/taste-exclusions".to_owned();
    vec![
        ("PUT", song(OTHER_SONG), json!({"title": "New", "artist": "Band"})),
        ("DELETE", song(HIDDEN_SONG), Value::Null),
        ("PUT", artist(OTHER_ARTIST), json!({"name": "New band"})),
        ("DELETE", artist(HIDDEN_ARTIST), Value::Null),
        ("PUT", "/v1/me/settings".into(), json!({"mono_audio": true, "country": "NO"})),
        ("PUT", taste.clone(), json!({"kind": "track", "target_id": "new"})),
        ("DELETE", taste, json!({"kind": "track", "target_id": "kept"})),
    ]
}

#[tokio::test]
async fn hide_settings_and_taste_change_only_for_the_sign_in_that_the_page_names() {
    let db = connect().await;
    let (alice, bob) = (listener(&db).await, listener(&db).await);
    let mut again = listener(&db).await;
    again.user.clone_from(&alice.user);
    again.cookie = cookie_of(&again.ctx().start_session(&alice.user).await.unwrap());
    let (hers, his, her_next) = (alice.named().await, bob.named().await, again.named().await);

    // Both have the same things already, so that a write for the wrong one could add, change and remove.
    let begin = [
        ("PUT", format!("/v1/me/hidden/tracks/{HIDDEN_SONG}"), json!({"title": "Old", "artist": "Band"})),
        ("PUT", format!("/v1/me/hidden/artists/{HIDDEN_ARTIST}"), json!({"name": "Old band"})),
        ("PUT", "/v1/me/settings".into(), json!({"mono_audio": false, "country": "SE"})),
        ("PUT", "/v1/me/taste-exclusions".into(), json!({"kind": "track", "target_id": "kept"})),
    ];
    for (who, name) in [(&alice, &hers), (&bob, &his)] {
        for (method, path, body) in &begin {
            let (status, answer) = who.send(Some(name), method, path, body).await;
            assert_eq!(status, 200, "{method} {path}: {answer}");
        }
    }
    let before = json!({
        "hidden": [["artist", HIDDEN_ARTIST, "Old band", ""], ["track", HIDDEN_SONG, "Old", "Band"]],
        "settings": [false, "SE"],
        "taste": [["track", "kept"]],
    });
    assert_eq!((choices(&db, &alice.user).await, choices(&db, &bob.user).await), (before.clone(), before.clone()));

    // A press of Alice that leaves with the cookie of Bob, or of her own next sign-in, and one of a page that names nobody.
    let mut wrong = Vec::new();
    for (sender, sent_by) in [(&bob, "the next listener"), (&again, "her own next sign-in")] {
        for name in [Some(hers.as_str()), Some("not-a-sign-in"), None] {
            for (method, path, body) in choice_writes() {
                let (status, answer) = sender.send(name, method, &path, &body).await;
                let why = match name {
                    Some(_) => "session binding mismatch",
                    None => "this page is from an older web app, reload it",
                };
                if (status, &answer["error"]) != (412, &why.into()) {
                    wrong.push(format!("{method} {path} with the cookie of {sent_by}: {status} {answer}"));
                }
            }
        }
    }
    let (after_alice, after_bob) = (choices(&db, &alice.user).await, choices(&db, &bob.user).await);
    assert!(
        wrong.is_empty() && (&after_alice, &after_bob) == (&before, &before),
        "stored for someone else:\n{}\nAlice: {after_alice}\nBob: {after_bob}",
        wrong.join("\n"),
    );

    // The answer to a read says whose it is, so that the page can name that one.
    for path in ["/v1/me/hidden", "/v1/me/settings", "/v1/me/taste-exclusions"] {
        for (who, name) in [(&alice, &hers), (&bob, &his), (&again, &her_next)] {
            assert_eq!(who.send(None, "GET", path, &Value::Null).await.1["session_binding"], json!(name), "{path}");
        }
    }

    // His own page changes his, and only his.
    for (method, path, body) in choice_writes() {
        let (status, answer) = bob.send(Some(&his), method, &path, &body).await;
        assert_eq!(status, 200, "{method} {path}: {answer}");
    }
    let after = json!({
        "hidden": [["artist", OTHER_ARTIST, "New band", ""], ["track", OTHER_SONG, "New", "Band"]],
        "settings": [true, "NO"],
        "taste": [["track", "new"]],
    });
    assert_eq!((choices(&db, &alice.user).await, choices(&db, &bob.user).await), (before, after));
}
