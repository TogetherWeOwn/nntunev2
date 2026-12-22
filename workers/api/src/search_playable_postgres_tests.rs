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
        DELETE FROM mb_release_barcode WHERE release_mbid::text LIKE '5eed%';
        DELETE FROM mb_release_info WHERE release_mbid::text LIKE '5eed%';
        DELETE FROM mb_release_group_info WHERE release_group_mbid::text LIKE '5eed%';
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
        h.config.private_listening = crate::private_listening::PrivateListening::parse(&format!(
            r#"{{"owner_user_id":"{OWNER}","invite_ids":[{INVITE}],"expires_at":4000000000}}"#
        ));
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

        for (path, took) in &log.0 {
            eprintln!("{:>6.1} ms  {path}", took.as_secs_f64() * 1000.0);
            assert!(*took < Duration::from_secs(2), "{path} took {took:?}");
        }
    }

    /// `uid` for a number PostgreSQL works out.
    fn uid_sql(kind: u32, n: &str) -> String {
        format!("('{:08x}-0000-4000-8000-' || lpad(to_hex({n}), 12, '0'))::uuid", 0x5eed_0000 + kind)
    }

    const NINE: u32 = 400;
    const BUSY: u32 = 500;
    const STUDIO: u32 = 500;
    const CONCERTS: u32 = 510;
    const DEMOS: [u32; 5] = [501, 502, 503, 504, 505];
    /// Never published, so no page may offer it as playable.
    const UNHELD: u32 = DEMOS[2];

    /// `NINE` has one release of each kind the archive screen drops or splits. `BUSY` has 51,000
    /// rows of worldwide concerts, a studio album from 1991, and demos added before and after them.
    fn artists() -> Catalogue {
        const DEMO: u32 = 512;
        const LIVE: u32 = 32;
        let mut c = Catalogue(Vec::new());
        let mut release = |c: &mut Catalogue, artist, group, n, title: &str, year, worldwide: bool, songs: &[u32]| {
            c.release(n, artist, Some(group), year);
            c.0.push(format!("UPDATE mb_release SET title = '{title}' WHERE mbid = '{}'", uid(RELEASE, n)));
            if worldwide {
                c.0.push(format!("INSERT INTO mb_release_barcode VALUES ('{}', '00000000000000')", uid(RELEASE, n)));
                c.0.push(format!("INSERT INTO mb_release_info (release_mbid, country) VALUES ('{}', 'XW')", uid(RELEASE, n)));
            }
            for (at, song) in (1..).zip(songs) {
                c.on(n, *song, at);
            }
        };
        let group = |c: &mut Catalogue, artist, n, name: &str, kind: &str, secondary| {
            c.group(n, name, artist);
            c.0.push(format!("UPDATE mb_release_group SET type = '{kind}' WHERE mbid = '{}'", uid(GROUP, n)));
            c.0.push(format!("INSERT INTO mb_release_group_info VALUES ('{}', NULL, NULL, {secondary})", uid(GROUP, n)));
        };
        c.artist(NINE, "Nine Cases");
        for (n, name, kind, secondary) in [
            (401, "Studio", "Album", 0), (402, "Demo Tape", "Album", DEMO), (403, "Live Night", "Album", LIVE),
            (404, "Odd Release", "Other", 0), (405, "Worldwide", "Single", 0), (406, "Self Released", "Album", 0),
        ] {
            group(&mut c, NINE, n, name, kind, secondary);
        }
        for song in [401, 402, 403, 404, 421, 431, 441, 451, 461] {
            c.recording(song, &format!("Song {song}"), 411);
        }
        for (g, n, title, year, worldwide, songs) in [
            (401, 411, "Studio", 1991, true, &[401, 402][..]), (401, 412, "Studio", 1991, true, &[401, 402]),
            (401, 413, "Studio", 2009, true, &[401, 402]), (401, 414, "Studio (Deluxe Edition)", 2011, true, &[401, 402, 403]),
            (401, 415, "Studio (Tour Edition)", 2012, false, &[401, 402, 404]), (402, 421, "Demo Tape", 1990, false, &[421]),
            (403, 431, "Live Night", 2001, false, &[431]), (404, 441, "Odd Release", 2005, true, &[441]),
            (405, 451, "Worldwide", 2015, true, &[451]), (406, 461, "Self Released", 2003, false, &[461]),
        ] {
            release(&mut c, NINE, g, n, title, year, worldwide, songs);
        }
        c.artist(BUSY, "Busy Artist");
        let demo = |c: &mut Catalogue, n: u32| {
            let title = format!("Demo {n}");
            group(c, BUSY, n, &title, "Album", DEMO);
            c.recording(n, &title, n);
            c.release(n, BUSY, Some(n), 2024);
            c.on(n, n, 1);
        };
        demo(&mut c, DEMOS[0]);
        demo(&mut c, DEMOS[1]);
        group(&mut c, BUSY, STUDIO, "Studio 1991", "Album", 0);
        c.recording(STUDIO, "Studio Song", STUDIO);
        release(&mut c, BUSY, STUDIO, STUDIO, "Studio 1991", 1991, true, &[STUDIO]);
        let (artist, g, r) = (uid(ARTIST, BUSY), uid_sql(GROUP, "10000 + n"), uid_sql(RELEASE, "10000 + n"));
        let song = uid_sql(RECORDING, "100000 + n * 100 + t");
        let concerts = format!("FROM generate_series(1, {CONCERTS}) n");
        c.0.extend([
            format!("INSERT INTO mb_release_group (mbid, name, artist_mbid, type) SELECT {g}, 'Concert ' || n, '{artist}', 'Album' {concerts}"),
            format!("INSERT INTO mb_release_group_info SELECT {g}, NULL, NULL, {LIVE} {concerts}"),
            format!("INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year, release_group_mbid)
                     SELECT {r}, '{artist}', 'Concert ' || n, 'Album', 2021, {g} {concerts}"),
            format!("INSERT INTO mb_release_info (release_mbid, country) SELECT {r}, 'XW' {concerts}"),
            format!("INSERT INTO mb_release_barcode SELECT {r}, '00000000000000' {concerts}"),
            format!("INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) SELECT {song}, {r}, 'Live', 1 {concerts}, generate_series(0, 99) t"),
            format!("INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) SELECT {r}, {song}, 1, t + 1 {concerts}, generate_series(0, 99) t"),
        ]);
        for n in &DEMOS[2..] {
            demo(&mut c, *n);
        }
        c
    }

    #[tokio::test]
    async fn an_artist_page_keeps_every_release_a_member_can_play_past_the_song_list_limit() {
        // Song, the release it was published under.
        const CASES: [(&str, u32, u32); 9] = [
            ("only on the deluxe", 403, 414), ("shared, held on the deluxe", 401, 414), ("shared, held on the original", 401, 411),
            ("shared, held on the remaster", 401, 413), ("unlabelled tour edition", 404, 415), ("demo", 421, 421),
            ("live without a barcode", 431, 431), ("type Other", 441, 441), ("no barcode or country", 461, 461),
        ];
        let db = connect_search().await.unwrap();
        seed(&db).await;
        let mut c = artists();
        c.0.insert(0, "SET session_replication_role = replica".into());
        for (n, (_, song, release)) in (1000..).zip(CASES) {
            c.published(n, song, release);
        }
        let held = [STUDIO, DEMOS[0], DEMOS[1], DEMOS[3], DEMOS[4]];
        for n in held {
            c.published(n, n, n);
        }
        c.0.push("SET session_replication_role = origin".into());
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
        db.batch_execute("ANALYZE").await.unwrap();

        // Two demos lie past the song list's limit and off the page's own songs, and two inside it.
        let busy = uid(ARTIST, BUSY);
        let listed = crate::catalogue_detail::artist_recordings(&db, &busy).await.unwrap();
        assert_eq!(listed.len(), 50_000);
        assert_eq!(held.map(|n| listed.contains(&uid(RECORDING, n))), [true, true, true, false, false]);
        let page = crate::catalogue_detail::read(&db, crate::catalogue_detail::Kind::Artist, &busy, None);
        let page = page.await.unwrap().unwrap();
        assert!(DEMOS.iter().all(|n| !page.recordings().contains(&uid(RECORDING, *n).as_str())));

        let mut h = harness();
        h.config.private_listening = crate::private_listening::PrivateListening::parse(&format!(
            r#"{{"owner_user_id":"{OWNER}","invite_ids":[{INVITE}],"expires_at":4000000000}}"#
        ));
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
        let get = async |path: &str| -> Value {
            let request = Request {
                method: "GET".into(),
                path: path.into(),
                cookie: Some(member.clone()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: Vec::new(),
            };
            let started = Instant::now();
            let response = handle(&ctx, &request).await;
            eprintln!("{:>6.1} ms  {path}", started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(response.status, 200, "{path}: {}", response.body);
            serde_json::from_str(&response.body).unwrap()
        };
        let cards = async |artist: u32, query: &str| -> Vec<String> {
            let body = get(&format!("/v1/artists/{}{query}", uid(ARTIST, artist))).await;
            let cards = body["albums"].as_array().unwrap().iter();
            cards.map(|card| card["release_mbid"].as_str().unwrap().to_owned()).collect()
        };
        let mut wrong = Vec::new();

        let kept = sorted(held.map(|n| uid(RELEASE, n)).into());
        let hidden = sorted(cards(BUSY, "?playable=1").await);
        if hidden != kept {
            wrong.push(format!("busy, hidden: {hidden:?}"));
        }
        let shown = cards(BUSY, "").await;
        let lost: Vec<_> = kept.iter().filter(|release| !shown.contains(release)).collect();
        if !lost.is_empty() || shown.contains(&uid(RELEASE, UNHELD)) || shown.len() != 504 {
            wrong.push(format!("busy, shown: {} cards, lost {lost:?}", shown.len()));
        }
        let top = get(&format!("/v1/artists/{busy}?playable=1")).await;
        let songs = top["top_tracks"].as_array().unwrap().iter();
        let songs = songs.filter(|t| t["track_id"].is_string()).map(|t| t["mbid"].as_str().unwrap().to_owned());
        let songs = sorted(songs.collect());
        if songs != sorted(held.map(|n| uid(RECORDING, n)).into()) {
            wrong.push(format!("busy, top songs: {songs:?}"));
        }

        // More playable releases than the shared page has room for.
        let mut c = Catalogue(vec!["SET session_replication_role = replica".into()]);
        for n in 1..=CONCERTS {
            c.published(2000 + n, 100_000 + n * 100, 10_000 + n);
        }
        c.0.push("SET session_replication_role = origin".into());
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
        let concerts = (1..=CONCERTS).map(|n| uid(RELEASE, 10_000 + n));
        let every = sorted(kept.iter().cloned().chain(concerts).collect());
        for query in ["?playable=1", ""] {
            let shown = sorted(cards(BUSY, query).await);
            if shown != every {
                wrong.push(format!("busy, {} playable{query}: {} cards", every.len(), shown.len()));
            }
        }

        let publish = async |only: Option<u32>| {
            let only = only.map_or("NULL".into(), |n| format!("'{}'", uid(TRACK, n)));
            db.batch_execute(&format!(
                "UPDATE catalogue_s3_sources SET accepted_seq = CASE WHEN track_id = {only}::uuid THEN 1 ELSE 0 END"
            ))
            .await
            .unwrap();
        };
        publish(None).await;
        assert_eq!(cards(NINE, "?playable=1").await, Vec::<String>::new());
        let screened = cards(NINE, "").await;
        for (n, (case, _, release)) in (1000..).zip(CASES) {
            publish(Some(n)).await;
            let release = uid(RELEASE, release);
            let hidden = cards(NINE, "?playable=1").await;
            if hidden != [release.clone()] {
                wrong.push(format!("{case}, hidden: {hidden:?}"));
            }
            let shown = cards(NINE, "").await;
            let added: Vec<_> = shown.iter().filter(|card| !screened.contains(card) && **card != release).collect();
            if !shown.contains(&release) || !added.is_empty() {
                wrong.push(format!("{case}, shown: {shown:?}"));
            }
            for query in ["?playable=1", ""] {
                let album = get(&format!("/v1/release-groups/{release}{query}")).await;
                let plays = album["tracks"].as_array().unwrap().iter().filter(|t| t["track_id"] == uid(TRACK, n)).count();
                if album["album"]["release_mbid"] != release || plays != 1 {
                    wrong.push(format!("{case}, opened{query}: {album}"));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }
}
