// Real handlers, store and SQL over synthetic rows; only `nntune_search_ci` is accepted.

mod search_playable {
    use super::*;
    use serde_json::Value;
    use std::time::{Duration, Instant};
    use tokio_postgres::{config::Host, Client, Config, NoTls};

    const DATABASE: &str = "nntune_search_ci";
    const OWNER: &str = "zq-owner";
    const MEMBER: &str = "zq-member";
    const OUTSIDER: &str = "zq-outsider";
    const INVITE: i64 = 9101;
    const BUCKET: &str = "zq-bucket";

    async fn connect_search() -> Result<Client, StoreError> {
        let url = std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable Actions database");
        let config: Config = url.parse().unwrap();
        assert_eq!(config.get_dbname(), Some(DATABASE));
        assert!(config.get_hostaddrs().is_empty());
        assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
            if matches!(host.as_str(), "127.0.0.1" | "::1" | "localhost")));
        let (client, connection) = config.connect(NoTls).await.map_err(|_| StoreError)?;
        tokio::spawn(async move { connection.await.unwrap() });
        Ok(client)
    }

    /// The listening policy that admits `MEMBER` by invite.
    fn policy() -> Option<crate::private_listening::PrivateListening> {
        crate::private_listening::PrivateListening::parse(&format!(
            r#"{{"owner_user_id":"{OWNER}","invite_ids":[{INVITE}],"expires_at":4000000000}}"#
        ))
    }

    /// A stable synthetic identifier: `kind` says what it names, `n` which one.
    fn uid(kind: u32, n: u32) -> String {
        format!("{:08x}-0000-4000-8000-{n:012x}", 0x5eed_0000 + kind)
    }

    const ARTIST: u32 = 1;
    const GROUP: u32 = 2;
    const RELEASE: u32 = 3;
    const RECORDING: u32 = 4;
    const TRACK: u32 = 5;
    const OBJECT: u32 = 6;
    const GENERATION: u32 = 7;
    const MAP: u32 = 8;
    const SCOPE: u32 = 9;

    fn scope(n: u32) -> [u8; 16] {
        let text = uid(SCOPE, n).replace('-', "");
        crate::worker_entry::private_browser_worker::hex(&text).unwrap()
    }

    struct Catalogue(Vec<String>);

    impl Catalogue {
        fn artist(&mut self, n: u32, name: &str) {
            self.0.push(format!(
                "INSERT INTO mb_artist (mbid, name) VALUES ('{}', '{name}')",
                uid(ARTIST, n)
            ));
        }

        fn group(&mut self, n: u32, name: &str, artist: u32) {
            self.0.push(format!(
                "INSERT INTO mb_release_group (mbid, name, artist_mbid, type) VALUES ('{}', '{name}', '{}', 'Album')",
                uid(GROUP, n),
                uid(ARTIST, artist)
            ));
        }

        fn release(&mut self, n: u32, artist: u32, group: Option<u32>, year: u32) {
            let group = group.map_or("NULL".into(), |g| format!("'{}'", uid(GROUP, g)));
            self.0.push(format!(
                "INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year, release_group_mbid)
                 VALUES ('{}', '{}', 'Release {n}', 'Album', {year}, {group})",
                uid(RELEASE, n),
                uid(ARTIST, artist)
            ));
        }

        /// A recording first released on `release`.
        fn recording(&mut self, n: u32, title: &str, release: u32) {
            self.0.push(format!(
                "INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) VALUES ('{}', '{}', '{title}', 180000)",
                uid(RECORDING, n),
                uid(RELEASE, release)
            ));
        }

        fn on(&mut self, release: u32, recording: u32, track_no: u32) {
            self.0.push(format!(
                "INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) VALUES ('{}', '{}', 1, {track_no})",
                uid(RELEASE, release),
                uid(RECORDING, recording)
            ));
        }

        /// A published private copy of `recording` on `release`: the full publication chain the
        /// playable lookup joins.
        fn published(&mut self, n: u32, recording: u32, release: u32) {
            let (track, object, generation, map) = (
                uid(TRACK, n),
                uid(OBJECT, n),
                uid(GENERATION, n),
                uid(MAP, n),
            );
            let (environment, library, provider, root) = (
                uid(SCOPE, 1),
                uid(SCOPE, 2),
                uid(SCOPE, 3),
                uid(SCOPE, 4),
            );
            self.0.extend([
                format!(
                    "INSERT INTO tracks (id, mbid, release_id, title, medium_no, track_no, duration_ms)
                     VALUES ('{track}', '{}', '{}', 'Published {n}', 1, {n}, 180000)",
                    uid(RECORDING, recording),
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
                format!(
                    "INSERT INTO storage_digest_inventory_intents (map_id, media_version, page_versions)
                     VALUES ('{map}', 'v1', ARRAY['p1'])"
                ),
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
                format!(
                    "INSERT INTO catalogue_s3_sources (track_id, accepted_seq, object_id) VALUES ('{track}', 1, '{object}')"
                ),
            ]);
        }
    }

    /// `zqmix`: one playable and one silent artist and album. `zqed`: two editions, the song
    /// on the later. `zqlow`: five silent artists outrank the two playable ones.
    fn catalogue() -> Catalogue {
        let mut c = Catalogue(Vec::new());
        // Playable and silent artist, each with one album of five identical releases.
        for (artist, group, base, name) in [(1, 1, 10, "Zqmix Playable"), (2, 2, 20, "Zqmix Silent")] {
            c.artist(artist, name);
            c.group(group, &format!("{name} Album"), artist);
            for n in 0..5 {
                c.release(base + n, artist, Some(group), 2000);
            }
            c.recording(base, &format!("{name} Song"), base);
            for n in 0..5 {
                c.on(base + n, base, 1);
            }
        }
        c.published(1, 10, 10);

        // One album, two editions: the original, and a later one with a bonus song.
        c.artist(3, "Zqed Band");
        c.group(3, "Zqed Album", 3);
        for n in 0..4 {
            c.release(30 + n, 3, Some(3), 2001);
        }
        c.release(34, 3, Some(3), 2005);
        c.recording(30, "Zqed First", 30);
        c.recording(31, "Zqed Second", 30);
        c.recording(32, "Zqed Bonus", 34);
        for n in 0..4 {
            c.on(30 + n, 30, 1);
            c.on(30 + n, 31, 2);
        }
        for (track, recording) in [(1, 30), (2, 31), (3, 32)] {
            c.on(34, recording, track);
        }
        c.published(2, 32, 34);

        // Five silent artists with a long discography outrank two with a single playable song each.
        for n in 1..=5u32 {
            c.artist(100 + n, &format!("Zqlow S{n}"));
            for r in 0..12u32 {
                let release = 1000 + n * 100 + r;
                c.release(release, 100 + n, None, 1990 + r);
                c.recording(release, &format!("Zqlow Silent {n} {r}"), release);
                c.on(release, release, 1);
            }
        }
        for n in 1..=2u32 {
            c.artist(200 + n, &format!("Zqlow P{n}"));
            for r in 0..3u32 {
                let release = 2000 + n * 100 + r;
                c.release(release, 200 + n, None, 2010 + r);
                c.recording(release, &format!("Zqlow Played {n} {r}"), release);
                c.on(release, release, 1);
            }
            c.published(10 + n, 2000 + n * 100, 2000 + n * 100);
        }
        c
    }

    const CLEAR: &str = "
        SET session_replication_role = replica;
        DELETE FROM catalogue_s3_sources WHERE track_id::text LIKE '5eed%';
        DELETE FROM storage_s3_locator_intents WHERE object_id::text LIKE '5eed%';
        DELETE FROM storage_validated_digest_references WHERE object_id::text LIKE '5eed%';
        DELETE FROM storage_validated_digest_winners WHERE object_id::text LIKE '5eed%';
        DELETE FROM storage_digest_inventory_intents WHERE map_id::text LIKE '5eed%';
        DELETE FROM storage_digest_map_intents WHERE map_id::text LIKE '5eed%';
        DELETE FROM storage_object_intents WHERE object_id::text LIKE '5eed%';
        DELETE FROM storage_library_namespaces WHERE id::text LIKE '5eed%';
        DELETE FROM tracks WHERE id::text LIKE '5eed%';
        DELETE FROM mb_track WHERE release_mbid::text LIKE '5eed%';
        DELETE FROM mb_recording WHERE mbid::text LIKE '5eed%';
        DELETE FROM mb_release WHERE mbid::text LIKE '5eed%';
        DELETE FROM mb_release_group WHERE mbid::text LIKE '5eed%';
        DELETE FROM mb_artist WHERE mbid::text LIKE '5eed%';
        DELETE FROM invite_codes WHERE id = 9101;
        DELETE FROM users WHERE id LIKE 'zq-%';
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
        let members = format!(
            "INSERT INTO users (id, email, created_at, role, invite_code_hash) VALUES
               ('{OWNER}', 'zq-owner@example.test', 1, 'admin', NULL),
               ('{MEMBER}', 'zq-member@example.test', 1, 'member', 'zq-hash'),
               ('{OUTSIDER}', 'zq-outsider@example.test', 1, 'member', NULL);
             INSERT INTO invite_codes (id, code_hash, used, created_at, issued_by, kind, email,
                 expires_at, redeemed_by, redeemed_at)
               VALUES ({INVITE}, 'zq-hash', TRUE, 1, '{OWNER}', 'admin', 'zq-member@example.test', 4000000000,
                 '{MEMBER}', 2);
             INSERT INTO storage_library_namespaces (id, environment_id, owner_id)
               VALUES ('{}', '{}', NULL)"
        , uid(SCOPE, 2), uid(SCOPE, 1));
        let mut all = vec!["SET session_replication_role = replica".to_owned(), members];
        all.extend(catalogue().0);
        all.push("SET session_replication_role = origin".into());
        db.batch_execute(&all.join(";\n")).await.unwrap();
        db.batch_execute("SELECT public.mb_refresh_search(); ANALYZE")
            .await
            .unwrap();
    }

    #[derive(Default)]
    struct Log(Vec<(String, Duration)>);

    fn sorted(mut ids: Vec<String>) -> Vec<String> {
        ids.sort();
        ids
    }

    fn names(body: &Value, key: &str) -> Vec<String> {
        body[key]
            .as_array()
            .unwrap_or_else(|| panic!("{key} in {body}"))
            .iter()
            .map(|item| item["mbid"].as_str().unwrap().to_owned())
            .collect()
    }

    fn typed(body: &Value, kind: &str) -> Vec<String> {
        let items = body["items"].as_array().unwrap().iter();
        items
            .filter(|item| item["kind"] == kind)
            .map(|item| item["mbid"].as_str().unwrap().to_owned())
            .collect()
    }

    #[tokio::test]
    async fn playable_search_and_typeahead_use_real_sql_for_an_eligible_member() {
        let db = connect_search().await.unwrap();
        seed(&db).await;

        let mut h = harness();
        h.config.private_listening = policy();
        let store = crate::worker_entry::search_store_for_postgres_test(
            connect_search,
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
        let outsider = cookie_of(&ctx.start_session(OUTSIDER).await.unwrap());
        let mut log = Log::default();
        let mut get = async |who: &str, path: &str| -> Value {
            let request = Request {
                method: "GET".into(),
                path: path.into(),
                cookie: Some(who.into()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: Vec::new(),
            };
            let started = Instant::now();
            let response = handle(&ctx, &request).await;
            log.0.push((path.into(), started.elapsed()));
            assert_eq!(response.status, 200, "{path}: {}", response.body);
            serde_json::from_str(&response.body).unwrap()
        };
        let group = |n: u32| uid(GROUP, n);
        let artist = |n: u32| uid(ARTIST, n);

        // A mixed catalogue: the artist and album with nothing to play go, the ones with a song stay.
        let all = get(&member, "/v1/search?q=zqmix").await;
        assert_eq!(sorted(names(&all, "artists")), [artist(1), artist(2)]);
        assert_eq!(sorted(names(&all, "albums")), [group(1), group(2)]);
        let playable = get(&member, "/v1/search?q=zqmix&playable=1").await;
        assert_eq!(names(&playable, "artists"), [artist(1)]);
        assert_eq!(names(&playable, "albums"), [group(1)]);
        assert_eq!(names(&playable, "tracks"), [uid(RECORDING, 10)]);
        let all = get(&member, "/v1/search/suggest?q=zqmix").await;
        assert_eq!((sorted(typed(&all, "artist")), sorted(typed(&all, "album"))), (vec![artist(1), artist(2)], vec![group(1), group(2)]));
        let playable = get(&member, "/v1/search/suggest?q=zqmix&playable=1").await;
        assert_eq!((typed(&playable, "artist"), typed(&playable, "album")), (vec![artist(1)], vec![group(1)]));
        assert_eq!(typed(&playable, "track"), [uid(RECORDING, 10)]);

        // A member the listening policy does not admit is refused outright, flag or not.
        for path in ["/v1/search?q=zqmix", "/v1/search?q=zqmix&playable=1", "/v1/search/suggest?q=zqmix&playable=1"] {
            let refused = Request {
                method: "GET".into(),
                path: path.into(),
                cookie: Some(outsider.clone()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: Vec::new(),
            };
            assert_eq!(handle(&ctx, &refused).await.status, 403, "{path}");
        }

        // Two editions: the album is one row, shown by the edition that holds the playable song.
        let one = get(&member, "/v1/search?q=zqed&playable=1").await;
        assert_eq!((names(&one, "artists"), names(&one, "albums")), (vec![artist(3)], vec![group(3)]));
        let cover = one["albums"][0]["art_url"].as_str().unwrap();
        assert_eq!(cover, format!("/v1/releases/{}/art", uid(RELEASE, 34)));
        assert_eq!(names(&get(&member, "/v1/search?q=zqed").await, "albums"), [group(3)]);

        // Five artists rank above the two that can be played; the filter still finds both.
        let wide = format!("{},{}", artist(201), artist(202));
        let top = [artist(101), artist(102), artist(103)];
        let ranked = get(&member, "/v1/search?q=zqlow&type=artist&limit=3").await;
        assert_eq!(names(&ranked, "artists"), top);
        let found = get(&member, "/v1/search?q=zqlow&type=artist&limit=3&playable=1").await;
        assert_eq!(names(&found, "artists").join(","), wide);
        let typed_all = get(&member, "/v1/search/suggest?q=zqlow").await;
        assert_eq!(typed(&typed_all, "artist"), top);
        let typed_found = get(&member, "/v1/search/suggest?q=zqlow&playable=1").await;
        assert_eq!(typed(&typed_found, "artist").join(","), wide);

        // A native start asks where a track is held by any id a client may send.
        db.execute(
            "UPDATE catalogue_s3_sources SET source_job_id = 'zq-job' WHERE track_id = $1::text::uuid",
            &[&uid(TRACK, 1)],
        )
        .await
        .unwrap();
        let recording = uid(RECORDING, 10).to_uppercase();
        for held in ["zq-job", &uid(TRACK, 1), &recording] {
            assert!(store.has_private_source(held).await.unwrap(), "{held}");
        }
        for other in ["zq-other", &uid(TRACK, 99), &uid(RECORDING, 20)] {
            assert!(!store.has_private_source(other).await.unwrap(), "{other}");
        }

        for (path, took) in &log.0 {
            eprintln!("{:>6.1} ms  {path}", took.as_secs_f64() * 1000.0);
            assert!(*took < Duration::from_secs(2), "{path} took {took:?}");
        }
    }

    /// The app and the mirror share one database session, as when requests hold all the others.
    /// A request that reads on a second one waits for itself until it times out.
    #[tokio::test]
    async fn a_music_request_answers_on_the_only_free_session_and_waits_for_a_publication() {
        let mut db = connect_search().await.unwrap();
        seed(&db).await;
        let clear = "DELETE FROM track_requests WHERE target_mbid LIKE '5eed%'";
        db.batch_execute(clear).await.unwrap();

        let mut h = harness();
        h.config.private_listening = policy();
        h.config.track_requests = true;
        let session = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let store = crate::worker_entry::search_store_for_postgres_test(
            move || {
                let session = session.clone();
                async move {
                    let held = session.acquire_owned().await.map_err(|_| StoreError)?;
                    let url = std::env::var("NNTUNE_TEST_DATABASE_URL").unwrap();
                    let (client, connection) =
                        tokio_postgres::connect(&url, NoTls).await.map_err(|_| StoreError)?;
                    tokio::spawn(async move {
                        let _ = connection.await;
                        drop(held);
                    });
                    Ok(client)
                }
            },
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
        let owner = cookie_of(&ctx.start_session(OWNER).await.unwrap());
        let send = async |method: &str, path: &str, body: String, binding: Option<&str>| {
            let request = Request {
                method: method.into(),
                path: path.into(),
                cookie: Some(owner.clone()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: body.into_bytes(),
            };
            handle_with_session_binding(&ctx, &request, binding).await
        };
        let session = send("GET", "/v1/me/likes/session", String::new(), None).await;
        let session: Value = serde_json::from_str(&session.body).unwrap();
        let binding = session["session_binding"].as_str();
        let ask = async |kind: &str, mbid: String| {
            let body = serde_json::json!({"kind": kind, "mbid": mbid}).to_string();
            send("POST", "/v1/track-requests", body, binding).await.status
        };

        // Release 10 plays. Release 11 holds the same song, but nothing is published under it.
        assert_eq!(ask("recording", uid(RECORDING, 20)).await, 201);
        assert_eq!(ask("release", uid(RELEASE, 20)).await, 201);
        assert_eq!(ask("release", uid(RELEASE, 11)).await, 201);
        assert_eq!(ask("recording", uid(RECORDING, 10)).await, 409);
        assert_eq!(ask("release", uid(RELEASE, 10)).await, 409);

        // What plays is read under the target's lock, so a request that waited for a publication
        // sees it.
        let mut published = Catalogue(vec!["SET LOCAL session_replication_role = replica".into()]);
        published.published(90, 20, 21);
        let publication = db.transaction().await.unwrap();
        let waiting = "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND NOT granted";
        publication
            .execute(crate::track_requests::TARGET_LOCK_SQL, &[&"release", &uid(RELEASE, 21)])
            .await
            .unwrap();
        let publish = async {
            while publication.query_one(waiting, &[]).await.unwrap().get::<_, i64>(0) == 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            publication.batch_execute(&published.0.join(";\n")).await.unwrap();
            publication.commit().await.unwrap();
        };
        let (status, ()) = tokio::join!(ask("release", uid(RELEASE, 21)), publish);
        assert_eq!(status, 409);
        db.batch_execute(clear).await.unwrap();
    }
}
