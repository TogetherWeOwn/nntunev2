// Real handlers, store and SQL over synthetic rows; only `nntune_song_likes_ci` is accepted.

mod song_likes {
    use super::*;
    use serde_json::{json, Value};
    use tokio_postgres::{config::Host, Client, Config, NoTls};

    const DATABASE: &str = "nntune_song_likes_ci";
    const OWNER: &str = "zl-owner";
    const MEMBER: &str = "zl-member";
    const OTHER: &str = "zl-other";
    const INVITES: [i64; 2] = [9201, 9202];
    const BUCKET: &str = "zl-bucket";

    async fn connect() -> Result<Client, StoreError> {
        let url =
            std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable Actions database");
        let config: Config = url.parse().unwrap();
        assert_eq!(config.get_dbname(), Some(DATABASE));
        assert!(config.get_hostaddrs().is_empty());
        assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
            if matches!(host.as_str(), "127.0.0.1" | "::1" | "localhost")));
        let (client, connection) = config.connect(NoTls).await.map_err(|_| StoreError)?;
        tokio::spawn(async move { connection.await.unwrap() });
        Ok(client)
    }

    fn uid(kind: u32, n: u32) -> String {
        format!("{:08x}-0000-4000-8000-{n:012x}", 0x5ee1_0000 + kind)
    }

    const RELEASE: u32 = 3;
    const RECORDING: u32 = 4;
    const TRACK: u32 = 5;
    const OBJECT: u32 = 6;
    const SCOPE: u32 = 9;
    // Songs on the one album: two published, one held for its release, one in a member's
    // own library namespace and one never published.
    const SONG: u32 = 1;
    const SIBLING: u32 = 2;
    const HELD: u32 = 3;
    const PRIVATE: u32 = 4;
    const MISSING: u32 = 5;
    // The later edition, and its copies of SONG at 1.1 and 1.3.
    const LATER: u32 = 0;
    const LATER_FIRST: u32 = 11;
    const LATER_AGAIN: u32 = 13;

    fn scope(n: u32) -> [u8; 16] {
        crate::worker_entry::private_browser_worker::hex(&uid(SCOPE, n).replace('-', "")).unwrap()
    }

    /// The publication chain the playable lookup joins, in `library`, accepted at `seq`.
    fn published(n: u32, library: u32, seq: i64) -> Vec<String> {
        copy(n, n, 1, n, library, seq)
    }

    /// Copy `n` of song `song`, published at `release` 1.`at`.
    fn copy(n: u32, song: u32, release: u32, at: u32, library: u32, seq: i64) -> Vec<String> {
        let (track, object, generation, map) =
            (uid(TRACK, n), uid(OBJECT, n), uid(7, n), uid(8, n));
        let (environment, library, provider, root) = (
            uid(SCOPE, 1),
            uid(SCOPE, library),
            uid(SCOPE, 3),
            uid(SCOPE, 4),
        );
        vec![
            format!(
                "INSERT INTO tracks (id, mbid, release_id, title, medium_no, track_no, duration_ms)
                 VALUES ('{track}', '{}', '{}', 'Song {song}', 1, {at}, 180000)",
                uid(RECORDING, song),
                uid(RELEASE, release)
            ),
            format!(
                "INSERT INTO storage_object_intents (object_id, generation_id, environment_id, library_id,
                   provider_configuration_version_id, plaintext_bytes, envelope_bytes, header_tag)
                 VALUES ('{object}', '{generation}', '{environment}', '{library}', '{provider}', 1000, 1064,
                   decode(repeat('00', 48), 'hex'))"
            ),
            format!(
                "INSERT INTO storage_digest_map_intents (map_id, object_id, environment_id, library_id, plaintext_bytes)
                 VALUES ('{map}', '{object}', '{environment}', '{library}', 1000)"
            ),
            format!("INSERT INTO storage_digest_inventory_intents (map_id, media_version, page_versions) VALUES ('{map}', 'v1', ARRAY['p1'])"),
            format!(
                "INSERT INTO storage_validated_digest_winners (object_id, environment_id, library_id,
                   plaintext_bytes, plaintext_sha256, root_version_id, retain_until)
                 VALUES ('{object}', '{environment}', '{library}', 1000,
                   decode(lpad(to_hex({n}), 64, '0'), 'hex'), '{root}', now() + interval '1 day')"
            ),
            format!(
                "INSERT INTO storage_validated_digest_references (environment_id, library_id, reference_id, object_id)
                 VALUES ('{environment}', '{library}', '{track}', '{object}')"
            ),
            format!(
                "INSERT INTO storage_s3_locator_intents (object_id, root_version_id, s3_bucket, s3_key, s3_version_id)
                 VALUES ('{object}', '{root}', '{BUCKET}',
                   'media/' || encode(uuid_send('{object}'::uuid), 'hex') || '/' || encode(uuid_send('{generation}'::uuid), 'hex'), 'v1')"
            ),
            format!("INSERT INTO catalogue_s3_sources (track_id, accepted_seq, object_id) VALUES ('{track}', {seq}, '{object}')"),
        ]
    }

    const CLEAR: &str = "
        SET session_replication_role = replica;
        DELETE FROM account_taste WHERE user_id LIKE 'zl-%';
        DELETE FROM member_playlist_tracks WHERE playlist_id IN (SELECT id FROM member_playlists WHERE user_id LIKE 'zl-%');
        DELETE FROM member_playlists WHERE user_id LIKE 'zl-%';
        DELETE FROM catalogue_s3_sources WHERE track_id::text LIKE '5ee1%';
        DELETE FROM storage_s3_locator_intents WHERE object_id::text LIKE '5ee1%';
        DELETE FROM storage_validated_digest_references WHERE object_id::text LIKE '5ee1%';
        DELETE FROM storage_validated_digest_winners WHERE object_id::text LIKE '5ee1%';
        DELETE FROM storage_digest_inventory_intents WHERE map_id::text LIKE '5ee1%';
        DELETE FROM storage_digest_map_intents WHERE map_id::text LIKE '5ee1%';
        DELETE FROM storage_object_intents WHERE object_id::text LIKE '5ee1%';
        DELETE FROM storage_library_namespaces WHERE id::text LIKE '5ee1%';
        DELETE FROM tracks WHERE id::text LIKE '5ee1%';
        DELETE FROM mb_track WHERE release_mbid::text LIKE '5ee1%';
        DELETE FROM mb_recording WHERE mbid::text LIKE '5ee1%';
        DELETE FROM mb_release WHERE mbid::text LIKE '5ee1%';
        DELETE FROM mb_artist WHERE mbid::text LIKE '5ee1%';
        DELETE FROM invite_codes WHERE id IN (9201, 9202);
        DELETE FROM users WHERE id LIKE 'zl-%';
        SET session_replication_role = origin;";

    // The two production-only publication relations, as far as the playable lookup reads them.
    const PUBLICATION: &str = "
        CREATE TABLE IF NOT EXISTS public.storage_s3_locator_intents (
            object_id UUID PRIMARY KEY, root_version_id UUID NOT NULL,
            s3_bucket TEXT COLLATE \"C\" NOT NULL, s3_key TEXT COLLATE \"C\" NOT NULL,
            s3_version_id TEXT COLLATE \"C\", s3_etag TEXT COLLATE \"C\");
        CREATE TABLE IF NOT EXISTS public.catalogue_s3_sources (
            track_id UUID PRIMARY KEY, source_job_id TEXT, accepted_seq BIGINT NOT NULL, object_id UUID NOT NULL);";

    async fn seed(db: &Client) {
        db.batch_execute(PUBLICATION).await.unwrap();
        db.batch_execute(CLEAR).await.unwrap();
        let (artist, release) = (uid(1, 1), uid(RELEASE, 1));
        let mut all = vec![
            "SET session_replication_role = replica".to_owned(),
            format!(
                "INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
                   ('{OWNER}', 'zl-owner@example.test', 1, 'admin', NULL),
                   ('{MEMBER}', 'zl-member@example.test', 1, 'member', 'zl-member'),
                   ('{OTHER}', 'zl-other@example.test', 1, 'member', 'zl-other');
                 INSERT INTO invite_codes (id, code_hash, used, created_at, issued_by, kind, email,
                     expires_at, redeemed_by, redeemed_at) VALUES
                   ({}, 'zl-member', TRUE, 1, '{OWNER}', 'admin', 'zl-member@example.test', 4000000000, '{MEMBER}', 2),
                   ({}, 'zl-other', TRUE, 1, '{OWNER}', 'admin', 'zl-other@example.test', 4000000000, '{OTHER}', 2);
                 INSERT INTO storage_library_namespaces (id, environment_id, owner_id) VALUES
                   ('{}', '{}', NULL), ('{}', '{}', '{OTHER}');
                 INSERT INTO mb_artist (mbid, name) VALUES ('{artist}', 'Zl Band');
                 INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year)
                   VALUES ('{release}', '{artist}', 'Zl Album', 'Album', 2001)",
                INVITES[0],
                INVITES[1],
                uid(SCOPE, 2),
                uid(SCOPE, 1),
                uid(SCOPE, 5),
                uid(SCOPE, 1)
            ),
        ];
        for n in [SONG, SIBLING, HELD, PRIVATE, MISSING] {
            all.push(format!(
                "INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES ('{}', '{release}', 'Zl Song {n}', 180000)",
                uid(RECORDING, n)
            ));
            all.push(format!(
                "INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES ('{release}', '{}', 1, {n})",
                uid(RECORDING, n)
            ));
        }
        all.extend(published(SONG, 2, 1));
        all.extend(published(SIBLING, 2, 2));
        all.extend(published(HELD, 2, -3));
        all.extend(published(PRIVATE, 5, 4));
        // A later edition with a lower id, published after the album, that lists SONG twice.
        let later = uid(RELEASE, LATER);
        all.push(format!(
            "INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year)
               VALUES ('{later}', '{artist}', 'Zl Album (Deluxe)', 'Album', 2011);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
               VALUES ('{later}', '{0}', 1, 1), ('{later}', '{0}', 1, 3)",
            uid(RECORDING, SONG)
        ));
        all.extend(copy(LATER_FIRST, SONG, LATER, 1, 2, 5));
        all.extend(copy(LATER_AGAIN, SONG, LATER, 3, 2, 6));
        all.push("SET session_replication_role = origin".into());
        db.batch_execute(&all.join(";\n")).await.unwrap();
    }

    #[tokio::test]
    async fn a_member_saves_one_published_song_without_its_album_or_anything_private() {
        let db = connect().await.unwrap();
        seed(&db).await;

        let mut h = harness();
        h.config.private_listening = crate::private_listening::PrivateListening::parse(&format!(
            r#"{{"owner_user_id":"{OWNER}","invite_ids":{INVITES:?},"expires_at":4000000000}}"#
        ));
        let store = crate::worker_entry::search_store_for_postgres_test(
            connect,
            (scope(1), scope(2), scope(3), BUCKET, scope(4)),
        );
        let ctx = Ctx {
            cfg: &h.config,
            store: &store,
            mailer: &h.mailer,
            dialer: &h.dialer,
            dns: &h.dns,
            stripe: &h.stripe,
            now: 1000,
            source_ip: h.ctx().source_ip,
        };
        let member = cookie_of(&ctx.start_session(MEMBER).await.unwrap());
        let other = cookie_of(&ctx.start_session(OTHER).await.unwrap());
        let send = async |who: &str, method: &str, path: &str, binding: Option<&str>, body: Value| {
            let request = Request {
                method: method.into(),
                path: path.into(),
                cookie: Some(who.into()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: if body.is_null() { Vec::new() } else { body.to_string().into_bytes() },
            };
            handle_with_session_binding(&ctx, &request, binding).await
        };
        let call = async |who: &str, method: &str, path: &str, binding: Option<&str>| {
            send(who, method, path, binding, Value::Null).await
        };
        let likes = async |who: &str| -> (Vec<String>, String) {
            let response = call(who, "GET", "/v1/me/likes", None).await;
            assert_eq!(response.status, 200, "{}", response.body);
            let body: Value = serde_json::from_str(&response.body).unwrap();
            let items = body["items"].as_array().unwrap().iter();
            let targets = items.map(|item| {
                format!(
                    "{}:{}",
                    item["kind"].as_str().unwrap(),
                    item["target_id"].as_str().unwrap()
                )
            });
            (
                targets.collect(),
                body["session_binding"].as_str().unwrap().to_owned(),
            )
        };
        let (none, binding) = likes(&member).await;
        assert!(none.is_empty());
        let like = async |method: &str, n: u32| {
            call(
                &member,
                method,
                &format!("/v1/me/likes/track/{}", uid(RECORDING, n).to_uppercase()),
                Some(&binding),
            )
            .await
        };
        let song = |n: u32| format!("track:{}", uid(RECORDING, n));

        // One published song saves under its recording; its album and the song beside it do not.
        let saved = like("PUT", SONG).await;
        assert_eq!(saved.status, 200, "{}", saved.body);
        assert_eq!(
            serde_json::from_str::<Value>(&saved.body).unwrap(),
            json!({"target_id": uid(RECORDING, SONG), "liked_at": 1000})
        );
        assert_eq!(likes(&member).await.0, [song(SONG)]);

        // A held, private or never published song cannot be saved, and nothing else is.
        for n in [HELD, PRIVATE, MISSING] {
            assert_eq!(like("PUT", n).await.status, 404, "song {n}");
        }
        assert_eq!(likes(&member).await.0, [song(SONG)]);

        // A second song saves separately, and neither shows to another account.
        assert_eq!(like("PUT", SIBLING).await.status, 200);
        let mut both = likes(&member).await.0;
        both.sort();
        assert_eq!(both, [song(SONG), song(SIBLING)]);
        assert!(likes(&other).await.0.is_empty());

        // Remove and save again.
        let removed = like("DELETE", SONG).await;
        assert_eq!(
            serde_json::from_str::<Value>(&removed.body).unwrap(),
            json!({"target_id": uid(RECORDING, SONG), "liked": false})
        );
        assert_eq!(likes(&member).await.0, [song(SIBLING)]);
        assert_eq!(like("PUT", SONG).await.status, 200);
        assert_eq!(likes(&member).await.0.len(), 2);

        // Saving changes no availability: the saved song plays, the held one stays unavailable.
        for (n, available) in [(SONG, true), (HELD, false)] {
            let read = call(
                &member,
                "GET",
                &format!("/v1/tracks/{}", uid(RECORDING, n)),
                None,
            )
            .await;
            assert_eq!(read.status, 200, "{}", read.body);
            assert_eq!(
                serde_json::from_str::<Value>(&read.body).unwrap()["available"],
                available,
                "song {n}"
            );
        }

        // A song saved on the later edition keeps it, at the place chosen where that edition
        // lists the song twice. By its recording alone it still reads as the copy published
        // first, on that copy's own release, though the later edition has the lower id.
        let (album, later) = (uid(RELEASE, 1), uid(RELEASE, LATER));
        let read = async |query: String| -> Value {
            // As the Worker passes it: the query reaches the handler only for routes that read one.
            let path = format!("/v1/tracks/{}", uid(RECORDING, SONG));
            let url = format!("https://example.test{path}{query}");
            let path = crate::worker_entry::route_path(worker::Method::Get, path, || url::Url::parse(&url).ok());
            let read = call(&member, "GET", &path, None).await;
            assert_eq!(read.status, 200, "{query}: {}", read.body);
            serde_json::from_str(&read.body).unwrap()
        };
        let heard = |track: &Value| {
            let at = (&track["release_mbid"], &track["track_no"], &track["available"]);
            (track["track_id"].clone(), at.0.clone(), at.1.clone(), at.2.clone())
        };
        let alone = read(String::new()).await;
        assert_eq!(heard(&alone), (json!(uid(TRACK, SONG)), json!(album), json!(1), json!(true)));
        let again = read(format!("?release={later}&disc=1&track=3")).await;
        assert_eq!(heard(&again), (json!(uid(TRACK, LATER_AGAIN)), json!(later), json!(3), json!(true)));
        assert_eq!(again["release"], "Zl Album (Deluxe)");
        let unplaced = read(format!("?release={later}")).await;
        assert_eq!((unplaced["available"].clone(), unplaced.get("track_id")), (json!(false), None));
        let first = read(format!("?release={album}")).await;
        assert_eq!(heard(&first), heard(&alone));
        let path = format!("/v1/me/likes/track/{}", uid(RECORDING, SONG));
        let like_on = async |copy: &str| {
            let body = json!({ "track_id": copy });
            send(&member, "PUT", &path, Some(&binding), body).await.status
        };
        assert_eq!(call(&member, "DELETE", &path, Some(&binding)).await.status, 200);
        assert_eq!(like_on(&uid(TRACK, LATER_AGAIN)).await, 200);
        assert_eq!(like_on(&uid(TRACK, SIBLING)).await, 404);
        assert_eq!(call(&member, "PUT", &path, Some(&binding)).await.status, 200);
        let listed = call(&member, "GET", "/v1/me/likes", None).await;
        let listed: Value = serde_json::from_str(&listed.body).unwrap();
        let song = (listed["items"].as_array().unwrap().iter())
            .find(|item| item["target_id"] == uid(RECORDING, SONG))
            .unwrap();
        assert_eq!(song["release_mbid"], later);
        assert_eq!(song["place"], json!({"medium_no": 1, "track_no": 3}));

        // A playlist keeps each song's edition the same way: the copy the page played, else the
        // edition it showed. A recording alone names none.
        let made = send(&member, "POST", "/v1/me/playlists", None, json!({ "tracks": [
            { "track_mbid": uid(RECORDING, SONG), "track_id": uid(TRACK, LATER_AGAIN), "release_mbid": album },
            { "track_mbid": uid(RECORDING, MISSING), "release_mbid": album },
            { "track_mbid": uid(RECORDING, SIBLING) },
        ] }))
        .await;
        assert_eq!(made.status, 201, "{}", made.body);
        let id = serde_json::from_str::<Value>(&made.body).unwrap()["id"].as_str().unwrap().to_owned();
        let opened = call(&member, "GET", &format!("/v1/me/playlists/{id}"), None).await;
        let opened: Value = serde_json::from_str(&opened.body).unwrap();
        let entries: Vec<_> = (opened["entries"].as_array().unwrap().iter())
            .map(|e| (e["track_mbid"].clone(), e["release_mbid"].clone(), e["place"].clone()))
            .collect();
        let place = json!({"medium_no": 1, "track_no": 3});
        assert_eq!(entries, [
            (json!(uid(RECORDING, SONG)), json!(later), place),
            (json!(uid(RECORDING, MISSING)), json!(album), Value::Null),
            (json!(uid(RECORDING, SIBLING)), Value::Null, Value::Null),
        ]);
        let other_read = call(&other, "GET", &format!("/v1/me/playlists/{id}"), None).await;
        assert_eq!(other_read.status, 404);
    }
}
