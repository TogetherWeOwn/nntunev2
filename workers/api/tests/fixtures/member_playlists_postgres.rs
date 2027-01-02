use super::super::*;
use crate::listen_history::postgres_tests::{connect, seed_owner};
use crate::worker_entry::playback_store_for_postgres_test;
use serde_json::{json, Value};
use tokio_postgres::Client;

const SLOT: &str = "2026-12-22-night";
const OLD_SONGS: [usize; 4] = [4, 1, 3, 2];
const DAY_SONGS: [usize; 3] = [7, 9, 8];

fn mbids(songs: &[usize]) -> Vec<String> {
    let mbid = |n| format!("{n:08x}-0000-4000-8000-000000000000");
    songs.iter().map(mbid).collect()
}

/// A signed-in member whose requests go through the real handler to the real store.
struct Listener<S> {
    h: Harness,
    store: S,
    user: String,
    cookie: String,
}

async fn listener(db: &Client) -> Listener<impl Store + SingleUseStore> {
    let user = format!("pl-import-{:x}", rand::random::<u64>());
    seed_owner(db, &user).await;
    let mut listener = Listener {
        h: harness(),
        store: playback_store_for_postgres_test(|| async { Ok(connect().await) }),
        user,
        cookie: String::new(),
    };
    let session = listener.ctx().start_session(&listener.user).await.unwrap();
    listener.cookie = cookie_of(&session);
    listener
}

impl<S: Store + SingleUseStore> Listener<S> {
    fn ctx(&self) -> Ctx<'_, S, FakeMailer, FakeDialer, FakeDns> {
        let fakes = self.h.ctx();
        Ctx {
            cfg: fakes.cfg,
            store: &self.store,
            mailer: fakes.mailer,
            dialer: fakes.dialer,
            dns: fakes.dns,
            stripe: fakes.stripe,
            now: fakes.now,
            source_ip: fakes.source_ip,
        }
    }

    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let req = Request {
            method: method.into(),
            path: path.into(),
            cookie: Some(self.cookie.clone()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: body.to_string().into_bytes(),
        };
        let resp = handle(&self.ctx(), &req).await;
        (
            resp.status,
            serde_json::from_str(&resp.body).unwrap_or_default(),
        )
    }

    /// Names this sign-in, as the browser does before it sends an import.
    async fn binding(&self) -> Value {
        let (_, session) = self.call("GET", "/v1/me/likes/session", Value::Null).await;
        session["session_binding"].clone()
    }

    async fn send_import(&self, local_id: &str, songs: &[usize]) -> (u16, Value) {
        self.send_import_of(self.binding().await, local_id, songs)
            .await
    }

    async fn send_import_of(
        &self,
        binding: Value,
        local_id: &str,
        songs: &[usize],
    ) -> (u16, Value) {
        let list = json!({"local_id": local_id, "name": "Old player", "track_mbids": mbids(songs)});
        self.call(
            "POST",
            "/v1/me/playlists/import",
            json!({"session_binding": binding, "playlists": [list]}),
        )
        .await
    }

    async fn import(&self, local_id: &str, songs: &[usize]) -> String {
        let (status, body) = self.send_import(local_id, songs).await;
        assert_eq!(status, 200, "{body}");
        body["playlists"][0]["id"].as_str().unwrap().to_owned()
    }

    async fn save(&self, songs: &[usize]) -> String {
        let path = format!("/v1/me/playlists?daylist={SLOT}");
        let list = json!({"name": "Night", "track_mbids": mbids(songs)});
        let (status, body) = self.call("POST", &path, list).await;
        assert_eq!((status, &body["daylist"]), (201, &SLOT.into()), "{body}");
        body["id"].as_str().unwrap().to_owned()
    }

    /// Checks everything in the member's library, as the list and each opened playlist show it.
    async fn holds(&self, expected: &[(&String, &str, Option<&str>, &[usize])]) {
        let (_, library) = self.call("GET", "/v1/me/playlists", Value::Null).await;
        let mut shown = Vec::new();
        for listed in library["playlists"].as_array().unwrap() {
            let path = format!("/v1/me/playlists/{}", listed["id"].as_str().unwrap());
            let (_, read) = self.call("GET", &path, Value::Null).await;
            assert_eq!(listed["daylist"], read["daylist"]);
            shown.push(json!([
                read["id"],
                read["name"],
                read["daylist"],
                read["track_mbids"]
            ]));
        }
        let row = |(id, name, slot, songs): &(&String, &str, Option<&str>, &[usize])| {
            json!([id, name, slot, mbids(songs)])
        };
        let mut wanted: Vec<_> = expected.iter().map(row).collect();
        shown.sort_by_key(Value::to_string);
        wanted.sort_by_key(Value::to_string);
        assert_eq!(shown, wanted);
    }
}

#[tokio::test]
async fn retry_reports_the_stored_count_without_replaying_an_older_import() {
    let db = connect().await;
    let alice = listener(&db).await;
    let id = alice.import("old", &[1, 2]).await;
    let (status, body) = alice.send_import("old", &[1, 2, 1]).await;
    assert_eq!(status, 200);
    assert_eq!(body["playlists"][0]["id"], id);
    assert_eq!(body["playlists"][0]["track_count"], 2);
    alice.holds(&[(&id, "Old player", None, &[1, 2])]).await;
}

#[tokio::test]
async fn oversized_legacy_import_rejects_the_whole_playlist() {
    let db = connect().await;
    let alice = listener(&db).await;
    let mut songs = vec![1; 5000];
    songs.push(2);
    let (status, _) = alice.send_import("large", &songs).await;
    assert_eq!(status, 422);
    alice.holds(&[]).await;
}

#[tokio::test]
async fn an_import_and_a_saved_daylist_stay_apart_whatever_the_import_is_called() {
    let db = connect().await;
    let ids = [
        format!("daylist:{SLOT}"),
        format!(" daylist:{SLOT}"),
        format!("\u{2003}\n daylist:{SLOT}\t"),
        format!(
            "daylist:{SLOT}{}",
            "x".repeat(128 - "daylist:".len() - SLOT.len())
        ),
        SLOT.to_owned(),
    ];
    for local_id in &ids {
        for first in ["an import", "a save", "an import from an earlier release"] {
            let alice = listener(&db).await;
            let (imported, saved);
            if first == "a save" {
                saved = alice.save(&DAY_SONGS).await;
                imported = alice.import(local_id, &OLD_SONGS).await;
            } else if first == "an import" {
                imported = alice.import(local_id, &OLD_SONGS).await;
                alice
                    .holds(&[(&imported, "Old player", None, &OLD_SONGS)])
                    .await;
                saved = alice.save(&DAY_SONGS).await;
            } else {
                imported = format!("{:022x}", rand::random::<u64>());
                let sql = "WITH made AS (INSERT INTO member_playlists (id, user_id, name, import_key, created_at, updated_at) \
                    VALUES ($1, $2, 'Old player', $3, 1, 1) RETURNING id) INSERT INTO member_playlist_tracks (playlist_id, track_mbid, position, added_at) \
                    SELECT id, mbid, ord - 1, 1 FROM made, unnest($4::text[]) WITH ORDINALITY AS songs (mbid, ord)";
                let stored = local_id.trim();
                db.execute(sql, &[&imported, &alice.user, &stored, &mbids(&OLD_SONGS)])
                    .await
                    .unwrap();
                alice
                    .holds(&[(&imported, "Old player", None, &OLD_SONGS)])
                    .await;
                saved = alice.save(&DAY_SONGS).await;
            }
            assert_ne!(
                imported, saved,
                "{first} came first, import ID {local_id:?}"
            );
            alice
                .holds(&[
                    (&imported, "Old player", None, &OLD_SONGS),
                    (&saved, "Night", Some(SLOT), &DAY_SONGS),
                ])
                .await;

            // Each is edited, and sending either again finds it and changes nothing.
            let (old, day) = (
                format!("/v1/me/playlists/{imported}"),
                format!("/v1/me/playlists/{saved}"),
            );
            assert_eq!(
                alice.call("PATCH", &old, json!({"name": "Mine"})).await.0,
                200
            );
            let order = json!({"track_mbids": mbids(&[2, 3, 1, 4])});
            assert_eq!(
                alice
                    .call("PUT", &format!("{old}/tracks/order"), order)
                    .await
                    .0,
                204
            );
            let gone = format!("{day}/tracks/{}", mbids(&[9])[0]);
            assert_eq!(alice.call("DELETE", &gone, Value::Null).await.0, 204);
            assert_eq!(alice.import(local_id, &DAY_SONGS).await, imported);
            assert_eq!(alice.save(&OLD_SONGS).await, saved);
            alice
                .holds(&[
                    (&imported, "Mine", None, &[2, 3, 1, 4]),
                    (&saved, "Night", Some(SLOT), &[7, 8]),
                ])
                .await;

            // Deleting the import does not offer the Daylist again, and the other way round.
            assert_eq!(alice.call("DELETE", &old, Value::Null).await.0, 204);
            assert_eq!(alice.save(&OLD_SONGS).await, saved);
            assert_eq!(
                alice.send_import(local_id, &OLD_SONGS).await,
                (
                    200,
                    json!({"playlists": [{"local_id": local_id.trim(), "deleted": true}]})
                )
            );
            let imported = alice.import("fresh", &OLD_SONGS).await;
            assert_eq!(alice.call("DELETE", &day, Value::Null).await.0, 204);
            alice
                .holds(&[(&imported, "Old player", None, &OLD_SONGS)])
                .await;
        }
    }
}

#[tokio::test]
async fn imports_and_daylist_saves_at_once_find_their_own_playlist_and_listener() {
    let db = connect().await;
    let (alice, bob) = (listener(&db).await, listener(&db).await);
    let repeated = [4, 1, 4, 3, 2];
    let local_id = format!("daylist:{SLOT}");
    let (imported, saved, imported_too, saved_too, theirs) = tokio::join!(
        alice.import(&local_id, &repeated),
        alice.save(&DAY_SONGS),
        alice.import(&local_id, &repeated),
        alice.save(&DAY_SONGS),
        bob.import(&local_id, &DAY_SONGS),
    );
    assert_eq!((&imported, &saved), (&imported_too, &saved_too));
    let path = format!("/v1/me/playlists/{imported}?positions=0");
    let (status, reopened) = alice.call("GET", &path, Value::Null).await;
    assert_eq!(status, 200);
    let entries = reopened["entries"].as_array().unwrap();
    let songs: Vec<_> = entries.iter().map(|entry| &entry["track_mbid"]).collect();
    assert_eq!(json!(songs), json!(mbids(&repeated)));
    bob.holds(&[(&theirs, "Old player", None, &DAY_SONGS)])
        .await;
    let own = bob.save(&OLD_SONGS).await;
    bob.holds(&[
        (&theirs, "Old player", None, &DAY_SONGS),
        (&own, "Night", Some(SLOT), &OLD_SONGS),
    ])
    .await;
    alice
        .holds(&[
            (&imported, "Old player", None, &OLD_SONGS),
            (&saved, "Night", Some(SLOT), &DAY_SONGS),
        ])
        .await;
}

#[tokio::test]
async fn a_refused_import_is_rolled_back_and_leaves_the_saved_daylist() {
    let db = connect().await;
    let alice = listener(&db).await;
    let local_id = format!("daylist:{SLOT}");
    let saved = alice.save(&DAY_SONGS).await;
    let fill = "INSERT INTO member_playlists (id, user_id, name, created_at, updated_at) \
        SELECT left(md5($1 || n), 22), $1, 'Filler', 1, 1 FROM generate_series(2, $2::bigint) AS n";
    db.execute(
        fill,
        &[&alice.user, &crate::member_playlists::MAX_PLAYLISTS],
    )
    .await
    .unwrap();
    assert_eq!(alice.send_import(&local_id, &OLD_SONGS).await.0, 422);
    let empty = "DELETE FROM member_playlists WHERE user_id = $1 AND name = 'Filler'";
    db.execute(empty, &[&alice.user]).await.unwrap();
    alice
        .holds(&[(&saved, "Night", Some(SLOT), &DAY_SONGS)])
        .await;
    let imported = alice.import(&local_id, &OLD_SONGS).await;
    alice
        .holds(&[
            (&imported, "Old player", None, &OLD_SONGS),
            (&saved, "Night", Some(SLOT), &DAY_SONGS),
        ])
        .await;
}

#[tokio::test]
async fn a_daylist_slot_and_an_import_each_stay_with_the_sign_in_they_are_of() {
    let db = connect().await;
    let (alice, bob) = (listener(&db).await, listener(&db).await);
    let local_id = format!("daylist:{SLOT}");
    let (hers, his) = (alice.save(&DAY_SONGS).await, bob.save(&OLD_SONGS).await);
    let earlier = alice.binding().await;
    let mut again = listener(&db).await;
    again.user.clone_from(&alice.user);
    again.cookie = cookie_of(&again.ctx().start_session(&alice.user).await.unwrap());

    // An import of Alice that leaves with the cookie of Bob, or of her own next sign-in, stores nothing.
    for (sender, binding) in [
        (&bob, earlier.clone()),
        (&again, earlier),
        (&bob, Value::Null),
    ] {
        let sent = sender.send_import_of(binding, &local_id, &OLD_SONGS).await;
        assert_eq!(sent.0, 412, "{}", sent.1);
    }
    let (her_day, his_day) = (
        (&hers, "Night", Some(SLOT), &DAY_SONGS[..]),
        (&his, "Night", Some(SLOT), &OLD_SONGS[..]),
    );
    alice.holds(&[her_day]).await;
    bob.holds(&[his_day]).await;

    // The slot finds the playlist of the member, whichever sign-in asks, and an import that names its own is stored beside it.
    assert_eq!(again.save(&OLD_SONGS).await, hers);
    assert_eq!(bob.save(&DAY_SONGS).await, his);
    let imported = again.import(&local_id, &OLD_SONGS).await;
    alice
        .holds(&[her_day, (&imported, "Old player", None, &OLD_SONGS)])
        .await;
    bob.holds(&[his_day]).await;

    // A slot that is not one is refused before anything is stored.
    let list = json!({"name": "Night", "track_mbids": mbids(&DAY_SONGS)});
    let path = "/v1/me/playlists?daylist=not-a-slot";
    assert_eq!(bob.call("POST", path, list).await.0, 422);
    bob.holds(&[his_day]).await;
}

#[tokio::test]
async fn undo_enhance_returns_the_full_playlist() {
    let db = connect().await;
    let member = listener(&db).await;
    let id = member.save(&DAY_SONGS).await;
    let path = format!("/v1/me/playlists/{id}");
    let tracks = format!("{path}/tracks");
    let key = "00000000-0000-4000-8000-000000000001";
    let batch = json!({"request_key": key, "track_mbids": mbids(&OLD_SONGS)});
    let (status, enhanced) = member.call("POST", &tracks, batch).await;
    assert_eq!(status, 200, "{enhanced}");
    assert_eq!(
        enhanced["added_mbids"].as_array().unwrap().len(),
        OLD_SONGS.len()
    );
    let (status, undone) = member
        .call("DELETE", &tracks, json!({"request_key": key}))
        .await;
    assert_eq!(status, 200, "{undone}");
    assert_eq!(undone["track_mbids"], json!(mbids(&DAY_SONGS)));
    assert_eq!(member.call("GET", &path, Value::Null).await, (200, undone));
}
