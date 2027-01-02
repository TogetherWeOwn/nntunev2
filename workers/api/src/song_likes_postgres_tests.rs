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
    // Songs of other known releases. LOST plays only from UNKNOWN, a release the catalogue has no
    // row for, where one more is held and one is a member's own. CLEANED is on two editions and
    // plays from the clean one.
    const LOST: u32 = 20;
    const LOST_HELD: u32 = 21;
    const LOST_PRIVATE: u32 = 22;
    const CLEANED: u32 = 23;
    const LIVE: u32 = 20;
    const EXPLICIT: u32 = 31;
    const CLEAN: u32 = 32;
    const UNKNOWN: u32 = 99;
    // Songs that play from SAMPLER, a Various Artists compilation. SOLE and CREDITED are also on one
    // band's album, SHARED is on an album by each of two artists, and MIXED is on a DJ mix.
    const SAMPLER: u32 = 80;
    const SOLE: u32 = 80;
    const CREDITED: u32 = 81;
    const SHARED: u32 = 82;
    const MIXED: u32 = 83;
    const UNNAMED: u32 = 84;
    // Songs by three other artists, since a Daylist needs eight songs and takes two an artist.
    // COMPILED plays only from HITS, a Various Artists release. STALE plays from its own release,
    // at a place where the catalogue does not list it.
    const OTHERS: std::ops::Range<u32> = 40..47;
    const COMPILED: u32 = 45;
    const STALE: u32 = 46;
    const HITS: u32 = 50;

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
        DELETE FROM mb_recording_credit WHERE recording_mbid::text LIKE '5ee1%';
        DELETE FROM mb_recording WHERE mbid::text LIKE '5ee1%';
        DELETE FROM mb_release WHERE mbid::text LIKE '5ee1%';
        DELETE FROM mb_release_group WHERE mbid::text LIKE '5ee1%';
        DELETE FROM mb_release_group_info WHERE release_group_mbid::text LIKE '5ee1%';
        DELETE FROM stream_play_ledger WHERE idempotency_key LIKE 'zl-%';
        DELETE FROM mb_artist WHERE mbid::text LIKE '5ee1%';
        DELETE FROM track_lyrics_index WHERE track_id::text LIKE '5ee1%';
        DELETE FROM radio_track_features WHERE recording_mbid::text LIKE '5ee1%';
        DELETE FROM mb_cc0_refresh_state;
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
        // Every test here seeds the same rows, so one holds them until its connection closes.
        db.batch_execute("SELECT pg_advisory_lock(3248)").await.unwrap();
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

    async fn seed_unknown_release(db: &Client) {
        let artist = uid(1, 1);
        let mut all = vec!["SET session_replication_role = replica".to_owned()];
        for (release, title) in [(LIVE, "Zl Live"), (EXPLICIT, "Zl Loud"), (CLEAN, "Zl Loud (Clean)")] {
            all.push(format!(
                "INSERT INTO mb_release_group (mbid, name, artist_mbid, type) VALUES ('{0}', '{title}', '{artist}', 'Album');
                 INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year, release_group_mbid)
                   VALUES ('{1}', '{artist}', '{title}', 'Album', 2005, '{0}')",
                uid(2, release),
                uid(RELEASE, release)
            ));
        }
        for (song, releases) in [
            (LOST, &[LIVE][..]),
            (LOST_HELD, &[LIVE]),
            (LOST_PRIVATE, &[LIVE]),
            (CLEANED, &[EXPLICIT, CLEAN]),
        ] {
            all.push(format!(
                "INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES ('{}', '{}', 'Zl Song {song}', 180000)",
                uid(RECORDING, song),
                uid(RELEASE, releases[0])
            ));
            for release in releases {
                all.push(format!(
                    "INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES ('{}', '{}', 1, {song})",
                    uid(RELEASE, *release),
                    uid(RECORDING, song)
                ));
            }
        }
        all.extend(copy(LOST, LOST, UNKNOWN, 7, 2, 20));
        all.extend(copy(LOST_HELD, LOST_HELD, UNKNOWN, 8, 2, -21));
        all.extend(copy(LOST_PRIVATE, LOST_PRIVATE, UNKNOWN, 9, 5, 22));
        all.extend(copy(CLEANED, CLEANED, CLEAN, CLEANED, 2, 23));
        for n in OTHERS {
            all.push(format!(
                "INSERT INTO mb_artist (mbid, name) VALUES ('{0}', 'Zl Act') ON CONFLICT DO NOTHING;
                 INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year) VALUES ('{1}', '{0}', 'Zl Other', 'Album', 2005);
                 INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES ('{2}', '{1}', 'Zl Song {n}', 180000);
                 INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES ('{1}', '{2}', 1, 1)",
                uid(1, 2 + n % 3),
                uid(RELEASE, n),
                uid(RECORDING, n)
            ));
            let (release, at) = match n {
                COMPILED => (HITS, 5),
                STALE => (n, 2),
                _ => (n, 1),
            };
            all.extend(copy(n, n, release, at, 2, n.into()));
        }
        all.push(format!(
            "INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year)
               VALUES ('{0}', '{1}', 'Zl Hits', 'Compilation', 2007);
             INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES ('{0}', '{2}', 1, 5)",
            uid(RELEASE, HITS),
            crate::catalogue::VARIOUS_ARTISTS_MBID,
            uid(RECORDING, COMPILED)
        ));
        let heard = [CLEANED, LOST_HELD, LOST_PRIVATE].into_iter().chain(OTHERS);
        let plays = [OWNER, MEMBER, OTHER].map(|user| (user, LOST)).into_iter();
        for (user, song) in plays.chain(heard.map(|song| (MEMBER, song))) {
            all.push(format!(
                "INSERT INTO stream_play_ledger (idempotency_key, user_id, track_id, period_month, stream_seconds, bytes_served, recorded_at)
                 VALUES ('{user}-{song}', '{user}', '{}', to_char(now(), 'YYYY-MM'), 60, 2880000, extract(epoch FROM now())::bigint - 172800)",
                uid(TRACK, song)
            ));
        }
        all.push("SET session_replication_role = origin".into());
        db.batch_execute(&all.join(";\n")).await.unwrap();
    }

    async fn seed_compilation(db: &Client) {
        const DJ_MIX: i16 = 1 << 7;
        let various = crate::catalogue::VARIOUS_ARTISTS_MBID;
        let mut all = vec![
            "SET session_replication_role = replica".to_owned(),
            format!("INSERT INTO mb_artist (mbid, name) VALUES ('{various}', 'Various Artists') ON CONFLICT DO NOTHING"),
        ];
        for (release, artist, kinds, songs) in [
            (SAMPLER, various.to_owned(), 1, &[SOLE, CREDITED, SHARED, MIXED, UNNAMED][..]),
            (81, uid(1, 1), 0, &[SOLE, CREDITED, SHARED]),
            (82, uid(1, 2), 0, &[SHARED]),
            (83, uid(1, 2), DJ_MIX, &[MIXED]),
        ] {
            all.push(format!(
                "INSERT INTO mb_release_group (mbid, name, artist_mbid, type) VALUES ('{0}', 'Zl Set {release}', '{artist}', 'Album');
                 INSERT INTO mb_release_group_info (release_group_mbid, secondary_types) VALUES ('{0}', {kinds});
                 INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year, release_group_mbid)
                   VALUES ('{1}', '{artist}', 'Zl Set {release}', 'Album', 2005, '{0}')",
                uid(2, release),
                uid(RELEASE, release)
            ));
            for song in songs {
                all.push(format!(
                    "INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES ('{0}', '{1}', 'Zl Song {song}', 180000) ON CONFLICT DO NOTHING;
                     INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES ('{1}', '{0}', 1, {song})",
                    uid(RECORDING, *song),
                    uid(RELEASE, release)
                ));
            }
        }
        for song in [SOLE, CREDITED, SHARED, MIXED, UNNAMED] {
            all.extend(copy(song, song, SAMPLER, song, 2, song.into()));
        }
        all.push(format!(
            "INSERT INTO mb_recording_credit (recording_mbid, position, artist_mbid, credited_name) VALUES ('{}', 0, '{}', 'Zl Guest')",
            uid(RECORDING, CREDITED),
            uid(1, 3)
        ));
        all.push("SET session_replication_role = origin".into());
        db.batch_execute(&all.join(";\n")).await.unwrap();
    }

    /// Puts the songs of `seed_unknown_release` where search, lyrics search and the charts find them.
    /// The explicit edition prints its own title for CLEANED, and has no copy of it.
    async fn seed_found(db: &Client) {
        let mut all = vec!["SET session_replication_role = replica".to_owned()];
        // Search reads the songs of an album with five releases or more.
        for (group, pressings) in [(LIVE, 60..64), (EXPLICIT, 70..74)] {
            for n in pressings {
                all.push(format!(
                    "INSERT INTO mb_release (mbid, artist_mbid, title, year, release_group_mbid)
                     VALUES ('{}', '{}', 'Zl Pressing', 2006, '{}')",
                    uid(RELEASE, n),
                    uid(1, 1),
                    uid(2, group)
                ));
            }
        }
        for song in [LOST, LOST_HELD, LOST_PRIVATE, CLEANED] {
            all.push(format!(
                "INSERT INTO track_lyrics_index (track_id, lrclib_id, body) VALUES ('{}', {song}, 'Zl words here')",
                uid(RECORDING, song)
            ));
        }
        all.push(format!(
            "INSERT INTO stream_play_ledger (idempotency_key, user_id, track_id, period_month, stream_seconds, bytes_served, recorded_at)
             SELECT 'zl-found-' || u || l.track_id, u, l.track_id, l.period_month, 60, 2880000, l.recorded_at
             FROM stream_play_ledger l, unnest(ARRAY['{OWNER}', '{OTHER}']) u
             WHERE l.user_id = '{MEMBER}' AND l.track_id IN ('{}', '{}', '{}');
             UPDATE mb_track SET title = 'Zl Nightfall' WHERE release_mbid = '{}' AND recording_mbid = '{}';
             INSERT INTO mb_cc0_refresh_state (singleton, sequence, schema_sequence, published_at, snapshot_sha256, titles_sequence)
             VALUES (true, 1, 1, now(), repeat('0', 64), 1)",
            uid(TRACK, LOST_HELD),
            uid(TRACK, LOST_PRIVATE),
            uid(TRACK, CLEANED),
            uid(RELEASE, EXPLICIT),
            uid(RECORDING, CLEANED)
        ));
        all.push("SET session_replication_role = origin; SELECT public.mb_refresh_search()".into());
        db.batch_execute(&all.join(";\n")).await.unwrap();
    }

    #[tokio::test]
    async fn a_song_playing_from_a_release_the_catalogue_does_not_know_shows_saves_and_reopens() {
        let db = connect().await.unwrap();
        seed(&db).await;
        seed_unknown_release(&db).await;

        let mut h = harness();
        h.config.private_listening = crate::private_listening::PrivateListening::parse(&format!(
            r#"{{"owner_user_id":"{OWNER}","invite_ids":{INVITES:?},"expires_at":4000000000}}"#
        ));
        let store = crate::worker_entry::search_store_for_postgres_test(
            connect,
            (scope(1), scope(2), scope(3), BUCKET, scope(4)),
        );
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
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
        let member = cookie_of(&ctx.start_session(MEMBER).await.unwrap());
        let send = async |method: &str, target: &str, binding: Option<&str>, body: Value| -> (u16, Value) {
            let mut path = target.to_owned();
            if method == "GET" {
                let url = format!("https://example.test{target}");
                let bare = target.split('?').next().unwrap().to_owned();
                path = crate::worker_entry::route_path(worker::Method::Get, bare, || url::Url::parse(&url).ok());
            }
            let request = Request {
                method: method.into(),
                path,
                cookie: Some(member.clone()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: if body.is_null() { Vec::new() } else { body.to_string().into_bytes() },
            };
            let response = handle_with_session_binding(&ctx, &request, binding).await;
            (response.status, serde_json::from_str(&response.body).unwrap_or_default())
        };
        let get = async |target: String| send("GET", &target, None, Value::Null).await;
        let read = async |n: u32, on: Option<(u32, u32)>| {
            let on = on.map(|(release, at)| format!("?release={}&disc=1&track={at}", uid(RELEASE, release)));
            get(format!("/v1/tracks/{}{}", uid(RECORDING, n), on.unwrap_or_default())).await
        };
        let playing = |song: &Value| {
            let shown = ["title", "available", "track_id", "release", "release_mbid", "art_url"];
            json!(shown.map(|key| song[key].clone()))
        };
        // The song plays under its own title and claims no album, cover or place on one.
        let lost = json!(["Zl Song 20", true, uid(TRACK, LOST), null, null, null]);

        for (query, cards) in [("", vec!["Zl Live", "Zl Loud", "Zl Loud (Clean)"]), ("?playable=1", vec!["Zl Loud (Clean)"])] {
            let (status, page) = get(format!("/v1/artists/{}{query}", uid(1, 1))).await;
            assert_eq!(status, 200, "{page}");
            let top = |n: u32| {
                let songs = page["top_tracks"].as_array().unwrap();
                songs.iter().find(|t| t["mbid"] == uid(RECORDING, n)).cloned().unwrap_or_default()
            };
            assert_eq!(playing(&top(LOST)), lost, "{query}: {page}");
            assert_eq!((&top(LOST)["position"], &top(LOST)["plays"]), (&Value::Null, &json!(5)));
            assert_eq!(page["artist"]["monthly_listeners"], 5);
            let titles: Vec<_> = page["albums"].as_array().unwrap().iter().map(|a| a["title"].clone()).collect();
            assert_eq!(titles, cards, "{query}");
            // A known release still names the edition and place that play.
            for (n, release, at) in [(SONG, 1, SONG), (CLEANED, CLEAN, CLEANED)] {
                let song = top(n);
                assert_eq!((&song["release_mbid"], &song["position"]), (&json!(uid(RELEASE, release)), &json!([1, at])));
            }
            for n in [LOST_HELD, LOST_PRIVATE] {
                assert_ne!(top(n)["available"], true, "{query}: song {n}");
                assert_eq!(top(n)["track_id"], Value::Null);
            }
        }

        let clean = uid(RELEASE, CLEAN);
        let cleaned = json!(["Zl Song 23", true, uid(TRACK, CLEANED), "Zl Loud (Clean)", clean, format!("/v1/releases/{clean}/art")]);
        // A Daylist and a playlist's recommended songs describe the copy that plays too.
        let seeded = json!({ "tracks": [{ "track_mbid": uid(RECORDING, SIBLING) }] });
        let (_, made) = send("POST", "/v1/me/playlists", None, seeded).await;
        let recommended = format!("/v1/me/playlists/{}/recommendations", made["id"].as_str().unwrap());
        for list in ["/v1/me/daylist?utc_offset=0", &recommended] {
            let (status, body) = get(list.into()).await;
            assert_eq!(status, 200, "{list}: {body}");
            let song = |n: u32| {
                let songs = body["tracks"].as_array().unwrap();
                songs.iter().find(|t| t["mbid"] == uid(RECORDING, n)).cloned().unwrap_or_default()
            };
            assert_eq!(playing(&song(LOST)), lost, "{list}");
            let places = ["position", "medium_no", "track_no"].map(|key| song(LOST)[key].clone());
            assert_eq!(places, [Value::Null, Value::Null, Value::Null], "{list}");
            assert_eq!(playing(&song(CLEANED)), cleaned, "{list}");
            for n in [LOST_HELD, LOST_PRIVATE] {
                assert_ne!(song(n)["available"], true, "{list}: song {n}");
            }
        }

        // So do search, lyrics search, the charts and song radio.
        seed_found(&db).await;
        let radio = format!("/v1/radio?seed=artist:{}", uid(1, 1));
        for (list, rows) in [
            ("/v1/search?q=zl+song&type=track&limit=25", "tracks"),
            ("/v1/search?q=zl+song&type=track&limit=25&playable=1", "tracks"),
            ("/v1/search/lyrics?q=zl+words+here", "items"),
            ("/v1/charts/tracks/week", "items"),
            (&radio, "items"),
        ] {
            let (status, body) = get(list.into()).await;
            assert_eq!(status, 200, "{list}: {body}");
            let song = |n: u32| {
                let mut songs = body[rows].as_array().unwrap().iter().map(|row| row.get("track").unwrap_or(row));
                songs.find(|t| t["mbid"] == uid(RECORDING, n)).cloned().unwrap_or_default()
            };
            assert_eq!(playing(&song(LOST)), lost, "{list}");
            assert_eq!(playing(&song(CLEANED)), cleaned, "{list}");
            for n in [LOST_HELD, LOST_PRIVATE] {
                assert_ne!(song(n)["available"], true, "{list}: song {n}");
            }
        }

        // A search for a release shows that release, and a song with no copy to play keeps the one to request.
        let live = uid(RELEASE, LIVE);
        let explicit = uid(RELEASE, EXPLICIT);
        for (query, n, copy, title, release) in [
            ("album%3A%22zl+live%22+zl+song", LOST, json!(uid(TRACK, LOST)), "Zl Live", &live),
            ("zl+song", LOST_HELD, Value::Null, "Zl Live", &live),
            ("zl+song", LOST_PRIVATE, Value::Null, "Zl Live", &live),
            ("zl+nightfall", CLEANED, Value::Null, "Zl Loud", &explicit),
        ] {
            let (_, body) = get(format!("/v1/search?q={query}&type=track&limit=25")).await;
            let songs = body["tracks"].as_array().unwrap();
            let song = songs.iter().find(|t| t["mbid"] == uid(RECORDING, n)).unwrap();
            assert_eq!((&song["track_id"], &song["release"], &song["release_mbid"]), (&copy, &json!(title), &json!(release)), "{query}: song {n}");
        }

        // Saved as the page plays it or by its recording alone, it reopens as the same copy.
        let recording = uid(RECORDING, LOST);
        let like = format!("/v1/me/likes/track/{recording}");
        for (copy, on) in [(json!({ "track_id": uid(TRACK, LOST) }), Some((UNKNOWN, 7))), (json!({}), None)] {
            let release = on.map(|(release, _)| uid(RELEASE, release));
            let place = on.map(|(_, at)| json!({ "medium_no": 1, "track_no": at }));
            let mut song = copy.clone();
            song["track_mbid"] = json!(recording);
            let (status, made) = send("POST", "/v1/me/playlists", None, json!({ "tracks": [song] })).await;
            assert_eq!(status, 201, "{made}");
            let (_, opened) = get(format!("/v1/me/playlists/{}", made["id"].as_str().unwrap())).await;
            let entry = &opened["entries"][0];
            assert_eq!((&entry["release_mbid"], &entry["place"]), (&json!(release), &json!(place)));

            let (_, likes) = get("/v1/me/likes".into()).await;
            let binding = likes["session_binding"].as_str();
            send("DELETE", &like, binding, Value::Null).await;
            assert_eq!(send("PUT", &like, binding, copy).await.0, 200);
            let (_, likes) = get("/v1/me/likes".into()).await;
            let saved = &likes["items"][0];
            assert_eq!((&saved["release_mbid"], &saved["place"]), (&json!(release), &json!(place)));

            let (status, song) = read(LOST, on).await;
            assert_eq!((status, playing(&song)), (200, lost.clone()), "{on:?}");
            assert_eq!((&song["medium_no"], &song["track_no"]), (&Value::Null, &Value::Null));
        }

        // A mix shows each song as the copy that plays and leaves out STALE, whose place would not
        // open again. The eight others are just enough for On Repeat.
        let (status, body) = get("/v1/me/mixes".into()).await;
        assert_eq!(status, 200, "{body}");
        let mut mixes = body["mixes"].as_array().unwrap().iter();
        let repeat = mixes.find(|mix| mix["id"] == "on-repeat").expect("eight songs for On Repeat");
        let songs = repeat["tracks"].as_array().unwrap();
        let mut ids: Vec<_> = songs.iter().map(|song| song["mbid"].clone()).collect();
        ids.sort_by_key(Value::to_string);
        let expected = [LOST, CLEANED].into_iter().chain(OTHERS.filter(|n| *n != STALE));
        assert_eq!(json!(ids), json!(expected.map(|n| uid(RECORDING, n)).collect::<Vec<_>>()));
        let song = |n: u32| songs.iter().find(|song| song["mbid"] == uid(RECORDING, n)).unwrap();
        assert_eq!(playing(song(LOST)), lost);
        assert_eq!(playing(song(CLEANED)), cleaned);
        assert_eq!(song(COMPILED)["artist_mbid"], uid(1, 2 + COMPILED % 3));
        assert_eq!((&song(COMPILED)["release"], &song(COMPILED)["track_no"]), (&json!("Zl Hits"), &json!(5)));

        // Saved from the mix, each reopens as the copy it played.
        for song in songs {
            let recording = song["mbid"].as_str().unwrap();
            let (_, likes) = get("/v1/me/likes".into()).await;
            let saved = json!({ "track_id": song["track_id"] });
            let path = format!("/v1/me/likes/track/{recording}");
            assert_eq!(send("PUT", &path, likes["session_binding"].as_str(), saved).await.0, 200);
            let (_, likes) = get("/v1/me/likes".into()).await;
            let mut likes = likes["items"].as_array().unwrap().iter();
            let like = likes.find(|like| like["target_id"] == recording).unwrap();
            let (release, place) = (like["release_mbid"].as_str().unwrap(), &like["place"]);
            let on = format!("?release={release}&disc={}&track={}", place["medium_no"], place["track_no"]);
            let (status, opened) = get(format!("/v1/tracks/{recording}{on}")).await;
            assert_eq!((status, playing(&opened)), (200, playing(song)), "{recording}{on}");
        }

        // Only the copy itself answers there: not another place, a known release that does not
        // list the song, a held copy or another member's.
        for (n, on) in [(LOST, (UNKNOWN, 8)), (LOST, (1, 7)), (LOST_HELD, (UNKNOWN, 8)), (LOST_PRIVATE, (UNKNOWN, 9))] {
            assert_eq!(read(n, Some(on)).await.0, 404, "song {n} on {on:?}");
        }
        for n in [LOST_HELD, LOST_PRIVATE] {
            let (status, song) = read(n, None).await;
            assert_eq!((status, &song["available"], &song["track_id"]), (200, &json!(false), &Value::Null));
        }
        // A song saved on a compilation names its performer where the catalogue has only one answer.
        // The credit it stores comes first. Two artists or a lone DJ mix give no answer.
        seed_compilation(&db).await;
        // The state row above vouches for no credits.
        db.batch_execute("DELETE FROM mb_cc0_refresh_state").await.unwrap();
        let (band, various) = (uid(1, 1), crate::catalogue::VARIOUS_ARTISTS_MBID.to_owned());
        let by = async |n: u32| {
            let (status, song) = read(n, Some((SAMPLER, n))).await;
            assert_eq!((status, &song["release"], &song["track_no"]), (200, &json!("Zl Set 80"), &json!(n)));
            let credit = &song["artists"][0];
            assert_eq!(song["artist_credit"], credit["name"]);
            json!([credit["name"], credit["mbid"], song["track_id"]])
        };
        for (n, name, artist) in [
            (SOLE, "Zl Band", &band),
            (CREDITED, "Zl Guest", &uid(1, 3)),
            (SHARED, "Various Artists", &various),
            (MIXED, "Various Artists", &various),
            (UNNAMED, "Various Artists", &various),
        ] {
            assert_eq!(by(n).await, json!([name, artist, uid(TRACK, n)]), "song {n}");
        }
        db.batch_execute("DELETE FROM mb_recording_credit WHERE recording_mbid::text LIKE '5ee1%'").await.unwrap();
        assert_eq!(by(CREDITED).await, json!(["Zl Band", band, uid(TRACK, CREDITED)]), "no stored credit");
        let held = format!("UPDATE catalogue_s3_sources SET accepted_seq = -accepted_seq WHERE track_id = '{}'", uid(TRACK, SOLE));
        db.batch_execute(&held).await.unwrap();
        assert_eq!(by(SOLE).await, json!(["Zl Band", band, null]), "the copy is gone");

        // The clean edition plays its own copy, and the explicit one does not borrow it.
        for (release, title, copy) in [(CLEAN, "Zl Loud (Clean)", json!(uid(TRACK, CLEANED))), (EXPLICIT, "Zl Loud", Value::Null)] {
            let (status, song) = read(CLEANED, Some((release, CLEANED))).await;
            assert_eq!((status, &song["release"], &song["track_id"]), (200, &json!(title), &copy));
        }
    }

    /// MusicBrainz can renumber a release after it was published here, before or after a member
    /// saves a song from it. The number only tells apart the listings of a song listed twice.
    #[tokio::test]
    async fn a_saved_song_still_plays_after_musicbrainz_renumbers_its_release() {
        let db = connect().await.unwrap();
        seed(&db).await;
        seed_unknown_release(&db).await;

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
        let send = async |method: &str, target: &str, binding: Option<&str>, body: Value| -> (u16, Value) {
            let mut path = target.to_owned();
            if method == "GET" {
                let url = format!("https://example.test{target}");
                let bare = target.split('?').next().unwrap().to_owned();
                path = crate::worker_entry::route_path(worker::Method::Get, bare, || url::Url::parse(&url).ok());
            }
            let request = Request {
                method: method.into(),
                path,
                cookie: Some(member.clone()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: if body.is_null() { Vec::new() } else { body.to_string().into_bytes() },
            };
            let response = handle_with_session_binding(&ctx, &request, binding).await;
            (response.status, serde_json::from_str(&response.body).unwrap_or_default())
        };
        let get = async |target: String| send("GET", &target, None, Value::Null).await;
        let read = async |n: u32, release: &str, at: &Value| {
            let edition = format!("release={release}&disc={}&track={}", at["medium_no"], at["track_no"]);
            let (status, song) = get(format!("/v1/tracks/{}?{edition}", uid(RECORDING, n))).await;
            let shown = ["title", "available", "track_id", "release_mbid", "track_no"];
            (status, json!(shown.map(|key| song[key].clone())))
        };
        let at = |track: u32| json!({ "medium_no": 1, "track_no": track });
        let renumber = async |release: u32, song: u32, from: u32, to: u32| {
            let sql = format!(
                "UPDATE mb_track SET track_no = {to} WHERE release_mbid = '{}' AND recording_mbid = '{}' AND track_no = {from}",
                uid(RELEASE, release),
                uid(RECORDING, song)
            );
            assert_eq!(db.execute(sql.as_str(), &[]).await.unwrap(), 1);
        };
        // Saves SONG in a new playlist and in Liked Songs, as the page plays it, and reads both saves.
        let save = async || -> [Value; 2] {
            let (recording, copy) = (uid(RECORDING, SONG), uid(TRACK, SONG));
            let song = json!({ "track_mbid": recording, "track_id": copy });
            let (status, made) = send("POST", "/v1/me/playlists", None, json!({ "tracks": [song] })).await;
            assert_eq!(status, 201, "{made}");
            let (_, opened) = get(format!("/v1/me/playlists/{}", made["id"].as_str().unwrap())).await;
            let (_, likes) = get("/v1/me/likes".into()).await;
            let like = format!("/v1/me/likes/track/{recording}");
            let liked = send("PUT", &like, likes["session_binding"].as_str(), json!({ "track_id": copy })).await;
            assert_eq!(liked.0, 200, "{}", liked.1);
            let (_, likes) = get("/v1/me/likes".into()).await;
            [opened["entries"][0].clone(), likes["items"][0].clone()]
        };

        // Both saves name the number that the copy was published at.
        let album = uid(RELEASE, 1);
        let before = save().await;
        renumber(1, SONG, SONG, 9).await;
        let after = save().await;
        let plays = json!(["Zl Song 1", true, uid(TRACK, SONG), album, 9]);
        for (saved, when) in before.iter().map(|s| (s, "before")).chain(after.iter().map(|s| (s, "after"))) {
            assert_eq!((&saved["release_mbid"], &saved["place"]), (&json!(album), &at(SONG)), "{when}");
            let opened = read(SONG, &album, &saved["place"]).await;
            assert_eq!(opened, (200, plays.clone()), "saved {when} the renumbering: {saved}");
        }

        // A missing song keeps its title, and says where the release lists it now.
        renumber(1, MISSING, MISSING, 8).await;
        let missing = json!(["Zl Song 5", false, null, album, 8]);
        assert_eq!(read(MISSING, &album, &at(MISSING)).await, (200, missing));

        // Where the release lists the song twice, the number says which one was saved.
        let later = uid(RELEASE, LATER);
        renumber(LATER, SONG, 3, 7).await;
        assert_eq!(read(SONG, &later, &at(3)).await.0, 404);
        let first = json!(["Zl Song 1", true, uid(TRACK, LATER_FIRST), later, 1]);
        assert_eq!(read(SONG, &later, &at(1)).await, (200, first));
        let unpublished = json!(["Zl Song 1", false, null, later, 7]);
        assert_eq!(read(SONG, &later, &at(7)).await, (200, unpublished));

        // A release that the catalogue does not know plays only the exact copy, and a known one
        // without a copy never borrows another release's.
        let (unknown, explicit) = (uid(RELEASE, UNKNOWN), uid(RELEASE, EXPLICIT));
        let lost = json!(["Zl Song 20", true, uid(TRACK, LOST), null, null]);
        assert_eq!(read(LOST, &unknown, &at(7)).await, (200, lost));
        assert_eq!(read(LOST, &unknown, &at(8)).await.0, 404);
        renumber(EXPLICIT, CLEANED, CLEANED, 9).await;
        let unplayable = json!(["Zl Song 23", false, null, explicit, 9]);
        assert_eq!(read(CLEANED, &explicit, &at(CLEANED)).await, (200, unplayable));
    }
}
