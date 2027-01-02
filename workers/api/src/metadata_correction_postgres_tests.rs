// scripts/metadata_correction.py over synthetic rows, read back through the real handlers.
// It has its own `nntune_metadata_ci`, because the script reads every published track.

mod metadata_correction {
    use super::*;
    use crate::{
        private_catalogue_read::{lookup, PublicationPins, ResolvedMusic},
        private_playback::PrivatePlayback,
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    const LIST: &str = "zqplaylistzqplaylist01";
    const BOTH: &str = "zqplaylistzqplaylist02";
    const LEGACY: &str = "00000000-0000-0000-0000-000000000001";
    const LEGACY_BOTH: &str = "00000000-0000-0000-0000-000000000002";
    const LEGACY_LATE: &str = "00000000-0000-0000-0000-000000000003";
    const STATE: [&str; 9] = [
        "member_playlists",
        "member_playlist_tracks",
        "account_taste",
        "taste_exclusions",
        "member_hidden",
        "stream_play_ledger",
        "listen_events",
        "library",
        "member_library_items",
    ];
    const AUDIO: [&str; 5] = [
        "catalogue_s3_sources",
        "storage_validated_digest_winners",
        "storage_validated_digest_references",
        "storage_s3_locator_intents",
        "storage_object_intents",
    ];

    fn url() -> String {
        let search = std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable Actions database");
        let server = search.strip_suffix(DATABASE).expect("the disposable search database");
        format!("{server}nntune_metadata_ci")
    }

    async fn connect_metadata() -> Result<Client, StoreError> {
        let config: Config = url().parse().unwrap();
        assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
            if matches!(host.as_str(), "127.0.0.1" | "::1" | "localhost")));
        let (client, connection) = config.connect(NoTls).await.map_err(|_| StoreError)?;
        tokio::spawn(async move { connection.await.unwrap() });
        Ok(client)
    }

    fn song(n: u32) -> String {
        uid(RECORDING, n)
    }

    /// Six published songs. Recordings 40 and 41 are the ones that MusicBrainz merges 10 and 11 into.
    fn before_the_correction() -> Vec<String> {
        let mut c = Catalogue(Vec::new());
        c.artist(1, "Paper Boats");
        for (group, release) in [(1, 10), (2, 11), (3, 12), (3, 13)] {
            if release != 13 {
                c.group(group, &format!("Album {group}"), 1);
            }
            c.release(release, 1, Some(group), 1990 + release);
        }
        for (recording, title, track) in [(10, "Harbour", 1), (11, "Tides", 2), (12, "Lanterns", 3), (13, "Drift", 4), (14, "Anchor", 5)] {
            c.recording(recording, title, 10);
            c.on(10, recording, track);
            c.published(track, recording, 10);
        }
        for (recording, title, track) in [(40, "Harbour", 1), (41, "Tides (album version)", 2), (43, "Drift", 3), (44, "Undertow", 4)] {
            c.recording(recording, title, 11);
            c.on(11, recording, track);
        }
        // The same recording at the same place on two editions of one album.
        c.recording(15, "Moorings", 12);
        c.on(12, 15, 6);
        c.on(13, 15, 6);
        c.published(6, 15, 12);
        c.0.push("UPDATE tracks SET medium_no = medium_no + 1000".into());
        c.0.push(
            "UPDATE tracks t SET title = r.title, medium_no = m.medium_no, track_no = m.track_no
             FROM mb_recording r, mb_track m
             WHERE r.mbid = t.mbid AND m.release_mbid = t.release_id
               AND m.recording_mbid = t.mbid"
                .into(),
        );
        c.0
    }

    fn saved_by_the_member() -> Vec<String> {
        let mut sql = vec![format!(
            "INSERT INTO member_playlists (id, user_id, name, created_at, updated_at) VALUES
               ('{LIST}', '{MEMBER}', 'Evening', 5, 5), ('{BOTH}', '{MEMBER}', 'Both', 6, 6)"
        )];
        for (list, songs) in [(LIST, &[12, 10, 14, 11, 13, 15][..]), (BOTH, &[40, 12, 10][..])] {
            for (position, n) in songs.iter().enumerate() {
                sql.push(format!(
                    "INSERT INTO member_playlist_tracks VALUES ('{list}', '{}', {position}, {})",
                    song(*n),
                    100 + position
                ));
            }
        }
        for (n, at) in [(10, 20), (11, 21), (13, 22)] {
            sql.push(format!(
                "INSERT INTO account_taste (user_id, kind, target_id, signal, created_at, updated_at)
                 VALUES ('{MEMBER}', 'track', '{}', 'love', {at}, {at})",
                song(n)
            ));
        }
        sql.push(format!(
            "INSERT INTO taste_exclusions VALUES ('{MEMBER}', 'track', '{}', 30);
             INSERT INTO member_hidden (user_id, kind, mbid, title, artist, created_at)
               VALUES ('{OWNER}', 'track', '{}', 'Tides', 'Paper Boats', 31)",
            song(10),
            song(11)
        ));
        for (job, [a, b, c]) in [("zq-job-1", [12, 10, 11]), ("zq-job-2", [40, 12, 10])] {
            sql.push(format!(
                "INSERT INTO library (idempotency_key, job_id, user_id, release_mbid, recording_mbids)
                 VALUES ('{job}', '{job}', '{MEMBER}', '{}', ARRAY['{}', '{}', '{}'])",
                uid(RELEASE, 10),
                song(a),
                song(b),
                song(c)
            ));
        }
        sql.push(format!(
            "INSERT INTO member_library_items (user_id, kind, item_id, title, subtitle, track_ids, saved_at, pinned_at)
             VALUES ('{MEMBER}', 'playlist', '{LEGACY}', 'Old playlist', '', ARRAY['{0}', upper('{1}'), '{2}', '{0}', '{3}'], 10, 11),
                    ('{MEMBER}', 'playlist', '{LEGACY_BOTH}', 'Both recordings', '', ARRAY[upper('{4}'), '{0}', '{1}'], 12, NULL),
                    ('{MEMBER}', 'album', '{LEGACY}', 'Old album', '', NULL, 13, NULL),
                    ('{OWNER}', 'playlist', '{LEGACY}', 'Unchanged playlist', '', ARRAY['{4}', '{0}', '{0}'], 14, NULL)",
            song(12), song(10), song(14), song(11), song(40)
        ));
        for n in 1..=3 {
            let track = uid(TRACK, n);
            sql.push(format!(
                "INSERT INTO stream_play_ledger (idempotency_key, user_id, track_id, period_month, stream_seconds, bytes_served, recorded_at)
                   VALUES ('play:{MEMBER}:{track}:zqplay{n}', '{MEMBER}', '{track}', '2026-01', 60, 2880000, {n}000);
                 INSERT INTO listen_events (user_id, playback_id, track_id, event, phase, recorded_at)
                   VALUES ('{MEMBER}', '40c325c0-2cee-489d-a8b6-fbe93715560{n}', '{track}', 'start', 0, {n}000)"
            ));
        }
        sql
    }

    /// What a mirror refresh leaves: 10 and 11 are merged away, and only 11 has a recorded redirect.
    /// 13 moved to another album, 14 became a different song, and release 12 is gone.
    fn upstream_correction() -> String {
        let mut sql = String::new();
        for (new, track) in [(40, 1), (41, 2), (43, 4), (44, 5)] {
            sql += &format!(
                "UPDATE mb_track SET recording_mbid = '{}' WHERE release_mbid = '{}' AND track_no = {track};",
                song(new),
                uid(RELEASE, 10)
            );
        }
        sql += &format!(
            "INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES ('{0}', '{1}', 1, 9);
             INSERT INTO mb_recording_redirect (old_mbid, recording_mbid) VALUES ('{2}', '{3}');
             UPDATE mb_recording SET release_mbid = '{0}' WHERE mbid IN ('{1}', '{4}');
             DELETE FROM mb_track WHERE release_mbid = '{5}';
             DELETE FROM mb_release WHERE mbid = '{5}';",
            uid(RELEASE, 13),
            song(13),
            song(11),
            song(41),
            song(15),
            uid(RELEASE, 12)
        );
        for gone in [10, 11, 14] {
            sql += &format!("DELETE FROM mb_recording WHERE mbid = '{}';", song(gone));
        }
        sql
    }

    async fn rows(db: &Client, tables: &[&str]) -> Vec<Value> {
        let mut all = Vec::new();
        for table in tables {
            let sql = format!("SELECT COALESCE(jsonb_agg(to_jsonb(t) ORDER BY to_jsonb(t)::text), '[]')::text FROM public.{table} t");
            let text: String = db.query_one(&sql, &[]).await.unwrap().get(0);
            all.push(serde_json::from_str(&text).unwrap());
        }
        all
    }

    async fn legacy_songs(db: &Client, item: &str) -> Vec<String> {
        db.query_one(
            "SELECT track_ids FROM member_library_items WHERE user_id = $1 AND kind = 'playlist' AND item_id = $2",
            &[&MEMBER, &item],
        )
        .await
        .unwrap()
        .get(0)
    }

    fn legacy_match(item: &str, old: u32, new: u32) -> Value {
        serde_json::json!({
            "table": "member_library_items",
            "old_recording": song(old),
            "new_recording": song(new),
            "entry": {"user_id": MEMBER, "item_id": item},
        })
    }

    fn script(args: &[&str]) -> Result<Value, String> {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../scripts/metadata_correction.py");
        let run = std::process::Command::new("python3")
            .args(["-B", path])
            .args(args)
            .env("NNTUNE_APP_DATABASE_URL", url())
            .env("NNTUNE_MIRROR_DATABASE_URL", url())
            .output()
            .unwrap();
        match run.status.success() {
            true => Ok(serde_json::from_slice(&run.stdout).unwrap()),
            false => Err(String::from_utf8(run.stderr).unwrap()),
        }
    }

    fn listed<'a>(plan: &'a Value, key: &str, field: &str) -> Vec<(u32, &'a str)> {
        let tracks = (1..=6).map(|n| (n, uid(TRACK, n)));
        tracks
            .filter_map(|(n, id)| {
                let mut rows = plan[key].as_array().unwrap().iter();
                let row = rows.find(|row| row["track_id"] == id)?;
                Some((n, row[field].as_str().unwrap()))
            })
            .collect()
    }

    async fn refuses_a_refresh_during_the_lock_wait(
        db: &mut Client,
        digest: &str,
        receipt: String,
    ) {
        let tx = db.transaction().await.unwrap();
        tx.batch_execute("LOCK TABLE tracks IN ROW EXCLUSIVE MODE")
            .await
            .unwrap();
        let wanted = digest.to_owned();
        let path = receipt.clone();
        let apply =
            tokio::task::spawn_blocking(move || script(&["--apply", &wanted, "--receipt", &path]));
        let blocked = "SELECT 1 FROM pg_locks WHERE relation = 'tracks'::regclass AND NOT granted";
        while tx.query(blocked, &[]).await.unwrap().is_empty() {
            assert!(
                !apply.is_finished(),
                "apply exited before waiting for tracks"
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        tx.batch_execute(&format!(
            "UPDATE mb_recording SET title = 'Other' WHERE mbid = '{}'",
            song(40)
        ))
        .await
        .unwrap();
        tx.commit().await.unwrap();
        let error = apply.await.unwrap().expect_err("applied a stale plan");
        assert!(error.contains("not the current plan"), "{error}");
        assert!(!std::path::Path::new(&receipt).exists());
        db.batch_execute(&format!(
            "UPDATE mb_recording SET title = 'Harbour' WHERE mbid = '{}'",
            song(40)
        ))
        .await
        .unwrap();
    }

    async fn replace_harbour_in_the_mirror(db: &Client, old: u32, new: u32) {
        let mut mirror = Catalogue(Vec::new());
        mirror.recording(new, "Harbour", 11);
        for release in [10, 11] {
            mirror.0.push(format!(
                "UPDATE mb_track SET recording_mbid = '{}' WHERE release_mbid = '{}' AND recording_mbid = '{}'",
                song(new), uid(RELEASE, release), song(old)
            ));
        }
        mirror.0.push(format!(
            "DELETE FROM mb_recording WHERE mbid = '{}'",
            song(old)
        ));
        db.batch_execute(&mirror.0.join(";")).await.unwrap();
    }

    fn apply_current_plan(receipt: &str) {
        let plan = script(&[]).unwrap();
        script(&[
            "--apply",
            plan["plan"].as_str().unwrap(),
            "--receipt",
            receipt,
        ])
        .unwrap();
    }

    async fn assert_refused_without_writes(db: &Client, receipts: &[&str], reason: &str) {
        async fn snapshot(db: &Client) -> Vec<String> {
            let mut state = Vec::new();
            for table in STATE.into_iter().chain(["tracks"]) {
                let sql = format!(
                    "SELECT COALESCE(jsonb_agg(jsonb_build_array(t.xmin, t) ORDER BY t.ctid), '[]')::text FROM public.{table} t"
                );
                state.push(db.query_one(&sql, &[]).await.unwrap().get(0));
            }
            state
        }

        let before = snapshot(db).await;
        let error = script(receipts).unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert_eq!(snapshot(db).await, before);
    }

    async fn chained_rollback(db: &Client, folder: &std::path::Path) {
        let receipt = |name: &str| folder.join(name).to_str().unwrap().to_owned();
        let original = rows(db, &STATE).await;
        let tracks = rows(db, &["tracks"]).await;

        // Rollback must recover both kinds of duplicate: the intermediate entry that was
        // deleted and the one whose recording was updated.
        db.batch_execute(&format!(
            "INSERT INTO member_playlist_tracks VALUES ('{LIST}', '{0}', 0, 201), ('{BOTH}', '{0}', 5, 202)",
            song(50)
        ))
        .await
        .unwrap();
        let saved = rows(db, &STATE).await;
        let (older, newer) = (receipt("chain-older"), receipt("chain-newer"));
        apply_current_plan(&older);

        // A receipt left by an aborted apply can describe the same track IDs as a later apply.
        db.batch_execute("BEGIN").await.unwrap();
        let aborted: String = db
            .query_one("SELECT pg_current_xact_id()::text", &[])
            .await
            .unwrap()
            .get(0);
        db.batch_execute("ROLLBACK").await.unwrap();
        let aborted_receipt = receipt("aborted-apply");
        let mut bad: Value = serde_json::from_slice(&std::fs::read(&older).unwrap()).unwrap();
        bad["transaction"] = aborted.into();
        std::fs::write(&aborted_receipt, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(script(&["--rollback", &aborted_receipt])
            .unwrap_err()
            .contains("an apply that did not commit"));

        replace_harbour_in_the_mirror(db, 40, 50).await;
        apply_current_plan(&newer);
        assert_eq!(legacy_songs(db, LEGACY).await, [12, 50, 14, 12, 41].map(song));
        assert_eq!(legacy_songs(db, LEGACY_BOTH).await, [50, 12].map(song));
        let corrected = rows(db, &STATE).await;
        let corrected_tracks = rows(db, &["tracks"]).await;
        assert!(script(&["--rollback", &older]).is_err());
        assert!(script(&["--rollback", &older, &newer]).is_err());

        let incomplete = receipt("chain-incomplete");
        let mut bad: Value = serde_json::from_slice(&std::fs::read(&newer).unwrap()).unwrap();
        bad["saved"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["table"] == "account_taste" && row.get("moved").is_some())
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("prior_version")
            .unwrap();
        std::fs::write(&incomplete, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert_refused_without_writes(db, &["--rollback", &incomplete, &older], "prior_version")
            .await;

        // Force a failure in the older step after the newer step has run its SQL.
        let interrupted = receipt("chain-interrupted");
        let mut bad: Value = serde_json::from_slice(&std::fs::read(&older).unwrap()).unwrap();
        let changed = bad["saved"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|row| row["table"] == "member_playlist_tracks" && row.get("removed").is_some())
            .unwrap();
        changed["removed"]["position"] = "invalid-position".into();
        std::fs::write(&interrupted, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert!(script(&["--rollback", &newer, &interrupted])
            .unwrap_err()
            .contains("22P02"));
        assert_eq!(rows(db, &STATE).await, corrected);
        assert_eq!(rows(db, &["tracks"]).await, corrected_tracks);

        assert_eq!(
            script(&["--rollback", &newer, &older]).unwrap()["tracks"],
            3
        );
        assert_eq!(rows(db, &STATE).await, saved);
        assert_eq!(rows(db, &["tracks"]).await, tracks);
        assert_eq!(
            script(&["--rollback", &newer, &older]).unwrap()["tracks"],
            0
        );
        assert_eq!(rows(db, &STATE).await, saved);

        // The same A -> B -> C plans now have fresh track and save versions.
        replace_harbour_in_the_mirror(db, 50, 40).await;
        let (first, second) = (receipt("reapply-older"), receipt("reapply-newer"));
        apply_current_plan(&first);
        replace_harbour_in_the_mirror(db, 40, 50).await;
        apply_current_plan(&second);
        assert_eq!(rows(db, &STATE).await, corrected);
        assert_eq!(rows(db, &["tracks"]).await, corrected_tracks);
        assert_refused_without_writes(db, &["--rollback", &newer, &older], "changed since").await;

        // A receipt with only legacy playlist saves must still check the apply's transaction.
        let missing_transaction = receipt("stale-missing-transaction");
        let mut bad: Value = serde_json::from_slice(&std::fs::read(&newer).unwrap()).unwrap();
        bad.as_object_mut().unwrap().remove("transaction").unwrap();
        let saved_entries = bad["saved"].as_array_mut().unwrap();
        saved_entries.retain(|row| row["table"] == "member_library_items");
        assert!(!saved_entries.is_empty());
        std::fs::write(&missing_transaction, serde_json::to_vec(&bad).unwrap()).unwrap();
        assert_refused_without_writes(
            db,
            &["--rollback", &missing_transaction],
            "requires a transaction ID",
        )
        .await;

        assert_eq!(
            script(&["--rollback", &second, &first]).unwrap()["tracks"],
            3
        );
        assert_eq!(rows(db, &STATE).await, saved);
        assert_eq!(rows(db, &["tracks"]).await, tracks);

        db.execute(
            "DELETE FROM member_playlist_tracks WHERE track_mbid = $1",
            &[&song(50)],
        )
        .await
        .unwrap();
        replace_harbour_in_the_mirror(db, 50, 40).await;

        let (older, newer) = (receipt("edited-older"), receipt("edited-newer"));
        apply_current_plan(&older);
        // A byte-identical delete/re-add between applies must remain a new save.
        db.batch_execute(&format!(
            "CREATE TEMP TABLE readded_like AS SELECT * FROM account_taste WHERE target_id = '{0}';
             DELETE FROM account_taste WHERE target_id = '{0}';
             INSERT INTO account_taste SELECT * FROM readded_like;
             DROP TABLE readded_like;
             CREATE TEMP TABLE readded_playlist AS SELECT * FROM member_library_items
               WHERE user_id = '{MEMBER}' AND kind = 'playlist' AND item_id = '{LEGACY}';
             DELETE FROM member_library_items WHERE user_id = '{MEMBER}' AND kind = 'playlist' AND item_id = '{LEGACY}';
             INSERT INTO member_library_items SELECT * FROM readded_playlist;
             DROP TABLE readded_playlist",
            song(40)
        ))
        .await
        .unwrap();
        replace_harbour_in_the_mirror(db, 40, 50).await;
        apply_current_plan(&newer);
        db.execute(
            "UPDATE member_playlist_tracks SET position = 7 WHERE playlist_id = $1 AND track_mbid = $2",
            &[&LIST, &song(50)],
        )
        .await
        .unwrap();
        db.execute(
            "UPDATE member_library_items SET track_ids = ARRAY[track_ids[2], track_ids[1]]
             WHERE user_id = $1 AND kind = 'playlist' AND item_id = $2",
            &[&MEMBER, &LEGACY_BOTH],
        )
        .await
        .unwrap();
        assert_eq!(
            script(&["--rollback", &newer, &older]).unwrap()["tracks"],
            3
        );
        assert_eq!(legacy_songs(db, LEGACY).await, [12, 40, 14, 12, 41].map(song));
        assert_eq!(legacy_songs(db, LEGACY_BOTH).await, [12, 50].map(song));
        let like: String = db
            .query_one(
                "SELECT target_id FROM account_taste WHERE created_at = 20",
                &[],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(like, song(40));
        let ordered: Vec<String> = db.query_one(
            "SELECT array_agg(track_mbid ORDER BY position) FROM member_playlist_tracks WHERE playlist_id = $1",
            &[&LIST],
        ).await.unwrap().get(0);
        assert_eq!(ordered, [12, 14, 11, 13, 15, 50].map(song));
        assert_eq!(rows(db, &["tracks"]).await, tracks);

        // Reset the deliberate member edits for the single-receipt scenarios below.
        db.batch_execute(&format!(
            "UPDATE member_playlist_tracks SET position = 1, track_mbid = '{0}'
              WHERE playlist_id = '{LIST}' AND track_mbid = '{1}';
             UPDATE account_taste SET target_id = '{0}' WHERE target_id = '{2}';
             UPDATE member_library_items SET track_ids = CASE item_id
               WHEN '{LEGACY}' THEN ARRAY['{3}', upper('{0}'), '{4}', '{3}', '{5}']
               ELSE ARRAY[upper('{2}'), '{3}', '{0}']
             END WHERE user_id = '{MEMBER}' AND kind = 'playlist'",
            song(10),
            song(50),
            song(40),
            song(12),
            song(14),
            song(11)
        ))
        .await
        .unwrap();
        assert_eq!(rows(db, &STATE).await, original);
        replace_harbour_in_the_mirror(db, 50, 40).await;
    }

    #[tokio::test]
    async fn a_correction_keeps_audio_playlists_favorites_and_history() {
        let mut db = connect_metadata().await.unwrap();
        let mut sql = vec![PUBLICATION.to_owned(), "SET session_replication_role = replica".into()];
        sql.push(format!(
            "INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
               ('{OWNER}', 'zq-owner@example.test', 1, 'admin', NULL),
               ('{MEMBER}', 'zq-member@example.test', 1, 'member', 'zq-hash');
             INSERT INTO invite_codes (id, code_hash, used, created_at, issued_by, kind, email, expires_at, redeemed_by, redeemed_at)
               VALUES ({INVITE}, 'zq-hash', TRUE, 1, '{OWNER}', 'admin', 'zq-member@example.test', 4000000000, '{MEMBER}', 2);
             INSERT INTO storage_library_namespaces (id, environment_id, owner_id) VALUES ('{}', '{}', NULL)",
            uid(SCOPE, 2),
            uid(SCOPE, 1)
        ));
        sql.extend(before_the_correction());
        sql.extend(saved_by_the_member());
        sql.push("SET session_replication_role = origin".into());
        db.batch_execute(&sql.join(";\n")).await.unwrap();

        let mut h = harness();
        h.config.private_listening = crate::private_listening::PrivateListening::parse(&format!(
            r#"{{"owner_user_id":"{OWNER}","invite_ids":[{INVITE}],"expires_at":4000000000}}"#
        ));
        let store = crate::worker_entry::search_store_for_postgres_test(
            connect_metadata,
            (scope(1), scope(2), scope(3), BUCKET, scope(4)),
        );
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs();
        let ctx = Ctx {
            cfg: &h.config,
            store: &store,
            mailer: &h.mailer,
            dialer: &h.dialer,
            dns: &h.dns,
            stripe: &h.stripe,
            now,
            source_ip: h.ctx().source_ip,
        };
        let cookie = cookie_of(&ctx.start_session(MEMBER).await.unwrap());
        let request = |method: &str, path: &str, body| Request {
            method: method.into(),
            path: path.into(),
            cookie: Some(cookie.clone()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body,
        };
        let get = async |path: &str| -> (u16, Value) {
            let response = handle(&ctx, &request("GET", path, Vec::new())).await;
            (response.status, serde_json::from_str(&response.body).unwrap())
        };
        let playlist = async |id: &str| get(&format!("/v1/me/playlists/{id}")).await.1["track_mbids"].clone();
        // What a song in a playlist or in Liked Songs opens: its page and the track that plays it.
        let opens = async |n: u32| {
            let (status, body) = get(&format!("/v1/tracks/{}", song(n))).await;
            (status, body["track_id"].as_str().map(String::from))
        };
        let liked = async || -> Vec<String> {
            let (_, body) = get("/v1/me/likes").await;
            let items = body["items"].as_array().unwrap().iter();
            items.map(|item| item["target_id"].as_str().unwrap().to_owned()).collect()
        };
        let songs = |list: &[u32]| Value::from(list.iter().map(|n| song(*n)).collect::<Vec<_>>());
        let pins = PublicationPins {
            environment: scope(1),
            library: scope(2),
            provider_configuration: scope(3),
            accepted_seq: 1,
            bucket: BUCKET,
            version: "v1",
        };
        let token = cookie.split_once('=').unwrap().1;
        let plays = async |db: &mut Client, n: u32| -> (String, ResolvedMusic) {
            let track = uid(TRACK, n);
            let service = PrivatePlayback {
                policy: h.config.private_listening.as_ref(),
                grant_secret: &[7; 32],
            };
            let keys = h.config.session_keys();
            let started = service.issue(db, &keys, Some(token), &track, "zq-tab", &pins, SystemTime::now);
            let started = started.await.unwrap().expect("the track plays");
            let (music, _) = lookup(&*db, &track, &pins, None).await.unwrap().unwrap();
            (started.relay().artifact_sha256.clone(), music)
        };

        let history = get("/v1/me/history").await;
        let named: Vec<_> = history.1["items"].as_array().unwrap().iter().map(|play| play["recording_mbid"].clone()).collect();
        assert_eq!(named, [song(12), song(11), song(10)]);
        let mut heard = Vec::new();
        for n in 1..=6 {
            heard.push(plays(&mut db, n).await);
        }
        let audio = rows(&db, &AUDIO).await;
        assert_eq!(opens(10).await, (200, Some(uid(TRACK, 1))));
        let before = script(&[]).unwrap();
        assert_eq!(
            (&before["corrections"], &before["review"], &before["unchanged"]),
            (&serde_json::json!([]), &serde_json::json!([]), &serde_json::json!(6))
        );

        // The gap: after the mirror's correction the saved songs open nothing, and the album lists
        // the new recording without its audio.
        db.batch_execute(&upstream_correction()).await.unwrap();
        assert_eq!(playlist(LIST).await, songs(&[12, 10, 14, 11, 13, 15]));
        assert_eq!((opens(10).await, opens(11).await), ((404, None), (404, None)));
        assert_eq!((opens(40).await, opens(41).await), ((200, None), (200, None)));

        // The dry run changes nothing and lists what it will not decide on its own.
        let saved = rows(&db, &STATE).await;
        let tracks = rows(&db, &["tracks"]).await;
        let plan = script(&[]).unwrap();
        assert_eq!(listed(&plan, "corrections", "reason"), [(1, "same_position"), (2, "merged")]);
        assert_eq!(listed(&plan, "corrections", "new_recording"), [(1, song(40).as_str()), (2, song(41).as_str())]);
        assert_eq!(
            listed(&plan, "review", "reason"),
            [(4, "recording_still_listed"), (5, "different_song"), (6, "release_missing")]
        );
        assert_eq!(
            plan["legacy_playlist_saves"],
            serde_json::json!([legacy_match(LEGACY, 10, 40), legacy_match(LEGACY_BOTH, 10, 40), legacy_match(LEGACY, 11, 41)])
        );
        let missing = plan["review"].as_array().unwrap().iter().find(|row| row["reason"] == "release_missing");
        assert_eq!(missing.unwrap()["editions"], serde_json::json!([uid(RELEASE, 13)]));
        assert_eq!(plan["unchanged"], 1);
        assert_eq!(script(&[]).unwrap(), plan);

        let folder = std::env::temp_dir().join(format!("zq-metadata-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let receipt = |name: &str| folder.join(name).to_str().unwrap().to_owned();
        let digest = plan["plan"].as_str().unwrap();
        let refused = script(&["--apply", &"0".repeat(64), "--receipt", &receipt("stale")]);
        assert!(refused.unwrap_err().contains("not the current plan"));
        refuses_a_refresh_during_the_lock_wait(&mut db, digest, receipt("waiting")).await;
        std::fs::write(receipt("taken"), "").unwrap();
        let unwritten = script(&["--apply", digest, "--receipt", &receipt("taken")]);
        assert!(unwritten.unwrap_err().contains("cannot write the receipt"));
        assert_eq!((rows(&db, &STATE).await, rows(&db, &["tracks"]).await), (saved.clone(), tracks.clone()));

        let undo = receipt("undo");
        assert_eq!(script(&["--apply", digest, "--receipt", &undo]).unwrap()["tracks"], 2);
        assert_eq!(rows(&db, &AUDIO).await, audio);
        for n in 1..=6 {
            assert!(plays(&mut db, n).await == heard[n as usize - 1], "track {n} plays the same file");
        }
        assert_eq!(playlist(LIST).await, songs(&[12, 40, 14, 41, 13, 15]));
        assert_eq!(playlist(BOTH).await, songs(&[40, 12]));
        assert_eq!(liked().await, [song(13), song(41), song(40)]);
        assert_eq!(opens(40).await, (200, Some(uid(TRACK, 1))));
        assert_eq!(opens(41).await, (200, Some(uid(TRACK, 2))));
        // The same plays at the same times, and the two corrected songs name their new recording.
        let mut renamed = history.clone();
        for (play, n) in renamed.1["items"].as_array_mut().unwrap().iter_mut().zip([12, 41, 40]) {
            play["recording_mbid"] = song(n).into();
        }
        assert_eq!(get("/v1/me/history").await, renamed);
        assert_eq!(legacy_songs(&db, LEGACY).await, [12, 40, 14, 12, 41].map(song));
        assert_eq!(legacy_songs(&db, LEGACY_BOTH).await, [40, 12].map(song));
        let mut expected = saved[8].clone();
        for row in expected.as_array_mut().unwrap() {
            if row["user_id"] == MEMBER && row["kind"] == "playlist" {
                row["track_ids"] = if row["item_id"] == LEGACY {
                    songs(&[12, 40, 14, 12, 41])
                } else {
                    songs(&[40, 12])
                };
            }
        }
        let kept = rows(&db, &STATE).await;
        assert_eq!(kept[8], expected);
        assert_eq!((&kept[0], &kept[5], &kept[6]), (&saved[0], &saved[5], &saved[6]));
        assert_eq!(kept[3][0]["target_id"], song(40));
        assert_eq!(kept[4][0]["mbid"], song(41));
        // Library entries keep their order, and one that held both recordings keeps the song once.
        let entries: Vec<_> = kept[7].as_array().unwrap().iter().map(|row| row["recording_mbids"].clone()).collect();
        assert_eq!(entries, [songs(&[12, 40, 41]), songs(&[40, 12])]);

        // A second run finds nothing to correct and keeps the same songs for review.
        let again = script(&["--receipt", &undo]).unwrap();
        assert_eq!(again["legacy_playlist_saves"], serde_json::json!([]));
        assert_eq!(again["late_saves"], serde_json::json!([]));
        assert_eq!((&again["corrections"], &again["review"]), (&serde_json::json!([]), &plan["review"]));
        assert!(script(&["--apply", digest, "--receipt", &receipt("again")]).is_err());
        assert_eq!(rows(&db, &STATE).await, kept);

        assert_eq!(script(&["--rollback", &undo]).unwrap()["tracks"], 2);
        assert_eq!((rows(&db, &STATE).await, rows(&db, &["tracks"]).await), (saved.clone(), tracks.clone()));
        assert_eq!(script(&["--rollback", &undo]).unwrap()["tracks"], 0);
        assert_eq!((rows(&db, &STATE).await, rows(&db, &["tracks"]).await), (saved, tracks));
        assert_eq!(rows(&db, &AUDIO).await, audio);
        assert_eq!(script(&[]).unwrap(), plan);

        chained_rollback(&db, &folder).await;

        // A rollback keeps what the member did after the correction.
        let undo = receipt("later");
        db.batch_execute("UPDATE library SET recording_mbids[3] = upper(recording_mbids[3])")
            .await
            .unwrap();
        script(&["--apply", digest, "--receipt", &undo]).unwrap();
        // The member can still unlike a recording that ingest stored in uppercase.
        let session = get("/v1/me/likes/session").await.1;
        let unlike = request(
            "DELETE",
            &format!("/v1/me/likes/track/{}", song(41)),
            Vec::new(),
        );
        let response =
            handle_with_session_binding(&ctx, &unlike, session["session_binding"].as_str()).await;
        assert_eq!(response.status, 200);
        assert_eq!(liked().await, [song(13), song(40)]);
        db.batch_execute(&format!(
            "DELETE FROM member_playlist_tracks WHERE playlist_id = '{BOTH}' AND track_mbid = '{}'",
            song(40)
        ))
        .await
        .unwrap();
        script(&["--rollback", &undo]).unwrap();
        assert_eq!(liked().await, [song(13), song(10)]);
        assert_eq!(playlist(BOTH).await, songs(&[12]));
        assert_eq!(playlist(LIST).await, songs(&[12, 10, 14, 11, 13, 15]));

        // Even a re-add in the same second is a fresh save of the separately playable copy.
        let mut copy = Catalogue(vec!["SET session_replication_role = replica".into()]);
        copy.published(7, 40, 11);
        copy.0.push(format!(
            "SET session_replication_role = origin;
             UPDATE member_playlist_tracks SET added_at = {now} WHERE playlist_id = '{LIST}' AND track_mbid = '{}';
             INSERT INTO member_playlist_tracks VALUES ('{BOTH}', '{}', 0, {now}), ('{BOTH}', '{}', 2, 102)",
            song(10), song(40), song(10)
        ));
        db.batch_execute(&copy.0.join(";")).await.unwrap();
        let undo = receipt("fresh");
        script(&["--apply", digest, "--receipt", &undo]).unwrap();
        for id in [LIST, BOTH] {
            let path = format!("/v1/me/playlists/{id}/tracks");
            let remove = request("DELETE", &format!("{path}/{}", song(40)), Vec::new());
            assert_eq!(handle(&ctx, &remove).await.status, 204);
            let body = serde_json::json!({"track_mbids": [song(40)]}).to_string();
            let add = request("POST", &path, body.into_bytes());
            assert_eq!(handle(&ctx, &add).await.status, 200);
        }
        script(&["--rollback", &undo]).unwrap();
        assert_eq!(playlist(LIST).await, songs(&[12, 14, 11, 13, 15, 40]));
        assert_eq!(playlist(BOTH).await, songs(&[12, 40]));
        assert_eq!(opens(40).await, (200, Some(uid(TRACK, 7))));
        let undo = receipt("reorder");
        script(&["--apply", digest, "--receipt", &undo]).unwrap();
        let body = serde_json::json!({"track_mbids": [song(10)]}).to_string();
        let add = request(
            "POST",
            &format!("/v1/me/playlists/{BOTH}/tracks"),
            body.into_bytes(),
        );
        assert_eq!(handle(&ctx, &add).await.status, 200);
        db.execute(
            "INSERT INTO member_library_items (user_id, kind, item_id, title, subtitle, track_ids, saved_at)
             VALUES ($1, 'playlist', $2, 'Late playlist', '', $3, 15)",
            &[&MEMBER, &LEGACY_LATE, &vec![song(12), song(10).to_uppercase(), song(10)]],
        )
        .await
        .unwrap();
        let before_report = rows(&db, &STATE).await;
        let report = script(&["--receipt", &undo]).unwrap();
        assert_eq!(report["corrections"], serde_json::json!([]));
        assert_eq!(
            report["late_saves"],
            serde_json::json!([legacy_match(LEGACY_LATE, 10, 40), {
                "table": "member_playlist_tracks",
                "old_recording": song(10),
                "new_recording": song(40),
                "entry": {"playlist_id": BOTH},
            }])
        );
        assert_eq!(rows(&db, &STATE).await, before_report);

        let reordered = songs(&[40, 15, 13, 41, 14, 12]);
        let body = serde_json::json!({"track_mbids": reordered}).to_string();
        let reorder = request(
            "PUT",
            &format!("/v1/me/playlists/{LIST}/tracks/order"),
            body.into_bytes(),
        );
        assert_eq!(handle(&ctx, &reorder).await.status, 204);
        assert_eq!(playlist(LIST).await, reordered);
        script(&["--rollback", &undo]).unwrap();
        assert_eq!(playlist(LIST).await, reordered);
        assert_eq!(playlist(BOTH).await, songs(&[12, 40, 10]));
        assert_eq!(opens(41).await, (200, None));
        assert_eq!(legacy_songs(&db, LEGACY_LATE).await, [song(12), song(10).to_uppercase(), song(10)]);

        let plan = script(&[]).unwrap();
        let realign = receipt("realign");
        script(&["--apply", plan["plan"].as_str().unwrap(), "--receipt", &realign]).unwrap();
        assert_eq!(legacy_songs(&db, LEGACY_LATE).await, [12, 40].map(song));
        assert_eq!(script(&["--receipt", &realign]).unwrap()["late_saves"], serde_json::json!([]));
        assert_eq!(playlist(LIST).await, reordered);
        assert_eq!(playlist(BOTH).await, songs(&[12, 40]));
        assert_eq!(opens(41).await, (200, Some(uid(TRACK, 2))));
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
