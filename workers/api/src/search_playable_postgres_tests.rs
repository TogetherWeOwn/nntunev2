// Real handlers, store and SQL over synthetic rows; only `nntune_search_ci` is accepted.

mod search_playable {
    use super::*;
    use serde_json::Value;
    use std::time::{Duration, Instant};
    use tokio_postgres::{config::Host, Client, Config, NoTls};

    const DATABASE: &str = "nntune_search_ci";
    pub(super) const OWNER: &str = "zq-owner";
    pub(super) const MEMBER: &str = "zq-member";
    const OUTSIDER: &str = "zq-outsider";
    pub(super) const INVITE: i64 = 9101;
    pub(super) const BUCKET: &str = "zq-bucket";

    pub(super) async fn connect_search() -> Result<Client, StoreError> {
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
    pub(super) fn uid(kind: u32, n: u32) -> String {
        format!("{:08x}-0000-4000-8000-{n:012x}", 0x5eed_0000 + kind)
    }

    /// `uid` for a number PostgreSQL works out.
    fn uid_sql(kind: u32, n: &str) -> String {
        format!("('{:08x}-0000-4000-8000-' || lpad(to_hex({n}), 12, '0'))::uuid", 0x5eed_0000 + kind)
    }

    const ARTIST: u32 = 1;
    const GROUP: u32 = 2;
    const RELEASE: u32 = 3;
    pub(super) const RECORDING: u32 = 4;
    pub(super) const TRACK: u32 = 5;
    pub(super) const OBJECT: u32 = 6;
    const GENERATION: u32 = 7;
    const MAP: u32 = 8;
    pub(super) const SCOPE: u32 = 9;

    pub(super) fn scope(n: u32) -> [u8; 16] {
        let text = uid(SCOPE, n).replace('-', "");
        crate::worker_entry::private_browser_worker::hex(&text).unwrap()
    }

    include!("metadata_correction_postgres_tests.rs");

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

        /// A published private copy of `recording` on `release`.
        fn published(&mut self, n: u32, recording: u32, release: u32) {
            let (recording, release) = (uid(RECORDING, recording), uid(RELEASE, release));
            self.copies(n, n, &format!("'{recording}'"), &format!("'{release}'"));
        }

        /// Copies `from` to `to`, with the full publication chain the playable lookup joins. `recording`
        /// and `release` are SQL over the copy's number `n`. Use the fixture's listed place where
        /// known. Copies on unknown releases still need distinct positions.
        fn copies(&mut self, from: u32, to: u32, recording: &str, release: &str) {
            let [track, object, generation, map] = [TRACK, OBJECT, GENERATION, MAP].map(|kind| uid_sql(kind, "n"));
            let [environment, library, provider, root] = [1, 2, 3, 4].map(|n| format!("'{}'::uuid", uid(SCOPE, n)));
            let each = format!("FROM generate_series({from}, {to}) n");
            self.0.extend([
                format!(
                    "INSERT INTO tracks (id, mbid, release_id, title, medium_no, track_no, duration_ms)
                     SELECT {track}, {recording}, {release}, 'Published ' || n,
                            COALESCE(t.medium_no, n / 30000 + 1), COALESCE(t.track_no, n % 30000 + 1), 180000
                     {each} LEFT JOIN mb_track t ON t.release_mbid = {release} AND t.recording_mbid = {recording}"
                ),
                format!(
                    "INSERT INTO storage_object_intents (object_id, generation_id, environment_id, library_id,
                       provider_configuration_version_id, plaintext_bytes, envelope_bytes, header_tag)
                     SELECT {object}, {generation}, {environment}, {library}, {provider}, 1000, 1064,
                       decode(repeat('00', 48), 'hex') {each}"
                ),
                format!(
                    "INSERT INTO storage_digest_map_intents (map_id, object_id, environment_id, library_id, plaintext_bytes)
                     SELECT {map}, {object}, {environment}, {library}, 1000 {each}"
                ),
                format!(
                    "INSERT INTO storage_digest_inventory_intents (map_id, media_version, page_versions)
                     SELECT {map}, 'v1', ARRAY['p1'] {each}"
                ),
                format!(
                    "INSERT INTO storage_validated_digest_winners (object_id, environment_id, library_id,
                       plaintext_bytes, plaintext_sha256, root_version_id, retain_until)
                     SELECT {object}, {environment}, {library}, 1000, decode(lpad(to_hex(n), 64, '0'), 'hex'), {root},
                       now() + interval '1 day' {each}"
                ),
                format!(
                    "INSERT INTO storage_validated_digest_references (environment_id, library_id, reference_id, object_id)
                     SELECT {environment}, {library}, {track}, {object} {each}"
                ),
                format!(
                    "INSERT INTO storage_s3_locator_intents (object_id, root_version_id, s3_bucket, s3_key, s3_version_id)
                     SELECT {object}, {root}, '{BUCKET}', 'media/' || encode(uuid_send({object}), 'hex') || '/' ||
                       encode(uuid_send({generation}), 'hex'), 'v1' {each}"
                ),
                format!(
                    "INSERT INTO catalogue_s3_sources (track_id, accepted_seq, object_id) SELECT {track}, 1, {object} {each}"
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
        DELETE FROM stream_play_ledger WHERE track_id LIKE '5eed%';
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

    pub(super) async fn seed(db: &Client) {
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

    // Only the song on the 50-release group plays. Each silent namesake
    // belongs to its own five-release group. Add the last three matches one at a time.
    async fn seed_suggestion_boundary(db: &Client) {
        let mut c = Catalogue(vec!["SET session_replication_role = replica".into()]);
        c.artist(95, "Ranking Artist");
        for n in 0..=301 {
            let group = 5000 + n;
            let first = group * 100;
            c.group(group, &format!("Ranking Group {n}"), 95);
            let releases = if n == 0 { 50 } else { 5 };
            for r in first..first + releases {
                c.release(r, 95, Some(group), 2020);
            }
            let title = match n {
                0 => "Zzwhole Story",
                1..=298 => "Zzwhole",
                _ => "Other Name",
            };
            c.recording(group, title, first);
            c.on(first, group, 1);
        }
        c.published(95, 5000, 500000);
        c.0.push(format!("UPDATE tracks SET track_no = 1 WHERE id = '{}'", uid(TRACK, 95)));
        c.0.push("SET session_replication_role = origin".into());
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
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

        // Confirmed edition titles: /v1/search and /v1/search/suggest agree on availability.
        let mut sig = Catalogue(vec![
            "INSERT INTO public.mb_cc0_refresh_state (singleton, sequence, schema_sequence, published_at, snapshot_sha256, revision, titles_sequence)
             VALUES (true, 7, 1, now(), repeat('0', 64), 1, 7)
             ON CONFLICT (singleton) DO UPDATE SET sequence = 7, titles_sequence = 7, revision = 1".into(),
        ]);
        sig.artist(90, "Zqsig Artist");
        sig.group(90, "Zqsig Group", 90);
        for n in 901..=905u32 {
            sig.release(n, 90, Some(90), 2020);
        }
        sig.recording(90, "#Zzsignal", 905);
        for n in 901..=905u32 {
            sig.on(n, 90, 1);
        }
        let mut sig_sql = vec!["SET session_replication_role = replica".to_owned()];
        sig_sql.extend(sig.0);
        sig_sql.push("SET session_replication_role = origin".into());
        db.batch_execute(&sig_sql.join(";\n")).await.unwrap();
        db.batch_execute("SELECT public.mb_refresh_search()")
            .await
            .unwrap();
        let rec90 = uid(RECORDING, 90);
        let r1: String = db
            .query_one(
                "SELECT release_mbid::text FROM public.mb_search_track WHERE mbid = $1::text::uuid",
                &[&rec90],
            )
            .await
            .unwrap()
            .get(0);
        let r2: String = db
            .query_one(
                "SELECT mbid::text FROM public.mb_release
                 WHERE release_group_mbid = $1::text::uuid AND mbid <> $2::text::uuid
                 ORDER BY mbid LIMIT 1",
                &[&uid(GROUP, 90), &r1],
            )
            .await
            .unwrap()
            .get(0);
        let set_prints = async |canon: Option<&str>, alt: &str| {
            db.execute(
                "UPDATE public.mb_track SET title = CASE release_mbid
                   WHEN $1::text::uuid THEN $3::text
                   WHEN $2::text::uuid THEN $4::text
                   ELSE 'Other Name' END
                 WHERE recording_mbid = $5::text::uuid",
                &[&r1, &r2, &canon, &alt, &rec90],
            )
            .await
            .unwrap();
        };
        let add_copy = async |n: u32, release: &str, medium: i16, track: i16| {
            let mut c = Catalogue(Vec::new());
            c.copies(n, n, &format!("'{rec90}'"), &format!("'{release}'"));
            let mut sql = vec!["SET session_replication_role = replica".to_owned()];
            sql.extend(c.0);
            sql.push(format!(
                "UPDATE tracks SET medium_no = {medium}, track_no = {track} WHERE id = '{}'::uuid",
                uid(TRACK, n)
            ));
            sql.push("SET session_replication_role = origin".into());
            db.batch_execute(&sql.join(";\n")).await.unwrap();
        };
        let drop_copy = async |n: u32| {
            let sql = format!(
                "SET session_replication_role = replica;
                 DELETE FROM catalogue_s3_sources WHERE track_id = '{t}'::uuid;
                 DELETE FROM storage_s3_locator_intents WHERE object_id = '{o}'::uuid;
                 DELETE FROM storage_validated_digest_references WHERE object_id = '{o}'::uuid;
                 DELETE FROM storage_validated_digest_winners WHERE object_id = '{o}'::uuid;
                 DELETE FROM storage_digest_inventory_intents WHERE map_id = '{m}'::uuid;
                 DELETE FROM storage_digest_map_intents WHERE map_id = '{m}'::uuid;
                 DELETE FROM storage_object_intents WHERE object_id = '{o}'::uuid;
                 DELETE FROM tracks WHERE id = '{t}'::uuid;
                 SET session_replication_role = origin;",
                t = uid(TRACK, n),
                o = uid(OBJECT, n),
                m = uid(MAP, n),
            );
            db.batch_execute(&sql).await.unwrap();
        };
        let art_of = |rel: &str| format!("/v1/releases/{rel}/art");
        let sig_tracks = |body: &Value| {
            body["tracks"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["mbid"] == rec90)
                .cloned()
                .collect::<Vec<_>>()
        };
        let sig_suggest = |body: &Value| {
            body["items"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|i| i["kind"] == "track" && i["mbid"] == rec90)
                .cloned()
                .collect::<Vec<_>>()
        };
        set_prints(Some("#Zzsignal (Acoustic)"), "Other Name").await;
        add_copy(91, &r2, 1, 1).await;
        for q in ["%23Zzsignal", "Zzsignal"] {
            let sp = get(&member, &format!("/v1/search?q={q}&playable=1")).await;
            let gp = get(&member, &format!("/v1/search/suggest?q={q}&playable=1")).await;
            assert!(sig_tracks(&sp).is_empty(), "only r2 search playable [{q}]");
            assert!(sig_suggest(&gp).is_empty(), "only r2 suggest playable [{q}]");
            let s = sig_tracks(&get(&member, &format!("/v1/search?q={q}")).await);
            let g = sig_suggest(&get(&member, &format!("/v1/search/suggest?q={q}")).await);
            assert_eq!(s.len(), 1);
            assert_eq!(g.len(), 1);
            assert_eq!(s[0]["title"], "#Zzsignal (Acoustic)");
            assert_eq!(g[0]["title"], "#Zzsignal (Acoustic)");
            assert_eq!(s[0]["art_url"], art_of(&r1));
            assert_eq!(g[0]["art_url"], art_of(&r1));
            assert_eq!(s[0]["position"], serde_json::json!([1, 1]));
            assert_eq!(g[0]["position"], serde_json::json!([1, 1]));
            assert_eq!(s[0]["available"], false);
            assert_eq!(g[0]["available"], false);
            assert!(s[0]["track_id"].is_null());
        }
        // Wrong position on canonical release stays unavailable on both endpoints.
        add_copy(92, &r1, 2, 1).await;
        for q in ["%23Zzsignal", "Zzsignal"] {
            let sp = get(&member, &format!("/v1/search?q={q}&playable=1")).await;
            let gp = get(&member, &format!("/v1/search/suggest?q={q}&playable=1")).await;
            assert!(sig_tracks(&sp).is_empty(), "wrong pos search [{q}]");
            assert!(sig_suggest(&gp).is_empty(), "wrong pos suggest [{q}]");
            let s = sig_tracks(&get(&member, &format!("/v1/search?q={q}")).await);
            let g = sig_suggest(&get(&member, &format!("/v1/search/suggest?q={q}")).await);
            assert_eq!(s[0]["available"], false);
            assert_eq!(g[0]["available"], false);
        }
        // Matching copy at canonical 1-1 makes both endpoints agree and mark available.
        db.execute(
            "UPDATE tracks SET medium_no = 1, track_no = 1 WHERE id = $1::text::uuid",
            &[&uid(TRACK, 92)],
        )
        .await
        .unwrap();
        for q in ["%23Zzsignal", "Zzsignal"] {
            let sp = sig_tracks(&get(&member, &format!("/v1/search?q={q}&playable=1")).await);
            let gp = sig_suggest(&get(&member, &format!("/v1/search/suggest?q={q}&playable=1")).await);
            assert_eq!(sp.len(), 1);
            assert_eq!(gp.len(), 1);
            assert_eq!(sp[0]["title"], "#Zzsignal (Acoustic)");
            assert_eq!(gp[0]["title"], "#Zzsignal (Acoustic)");
            assert_eq!(sp[0]["art_url"], art_of(&r1));
            assert_eq!(gp[0]["art_url"], art_of(&r1));
            assert_eq!(sp[0]["available"], true);
            assert_eq!(gp[0]["available"], true);
            assert_eq!(sp[0]["track_id"], uid(TRACK, 92));
        }
        // Control: NULL canonical print falls back to recording-level availability.
        drop_copy(92).await;
        set_prints(None, "Other Name").await;
        for q in ["%23Zzsignal", "Zzsignal"] {
            let sp = sig_tracks(&get(&member, &format!("/v1/search?q={q}&playable=1")).await);
            let gp = sig_suggest(&get(&member, &format!("/v1/search/suggest?q={q}&playable=1")).await);
            assert_eq!(sp.len(), 1);
            assert_eq!(gp.len(), 1);
            assert_eq!(sp[0]["title"], "#Zzsignal");
            assert_eq!(gp[0]["title"], "#Zzsignal");
            assert_eq!(sp[0]["track_id"], uid(TRACK, 91));
            assert_eq!(sp[0]["release_mbid"], r2);
            assert_eq!(sp[0]["art_url"], art_of(&r2));
            assert!(sp[0]["position"].is_null());
            assert!(gp[0]["position"].is_null());
            assert_eq!(sp[0]["available"], true);
            assert_eq!(gp[0]["available"], true);
        }
        // Control: noncanonical edition requires its own copy at 1-1.
        drop_copy(91).await;
        add_copy(92, &r1, 1, 1).await;
        set_prints(Some("Other Name"), "Zzsignal (Radio Edit)").await;
        let sp = get(&member, "/v1/search?q=Zzsignal&playable=1").await;
        let gp = get(&member, "/v1/search/suggest?q=Zzsignal&playable=1").await;
        assert!(sig_tracks(&sp).is_empty());
        assert!(sig_suggest(&gp).is_empty());
        let s = sig_tracks(&get(&member, "/v1/search?q=Zzsignal").await);
        let g = sig_suggest(&get(&member, "/v1/search/suggest?q=Zzsignal").await);
        assert_eq!(s[0]["title"], "Zzsignal (Radio Edit)");
        assert_eq!(g[0]["title"], "Zzsignal (Radio Edit)");
        assert_eq!(s[0]["art_url"], art_of(&r2));
        assert_eq!(g[0]["art_url"], art_of(&r2));
        assert_eq!(s[0]["position"], serde_json::json!([1, 1]));
        assert_eq!(g[0]["position"], serde_json::json!([1, 1]));
        assert_eq!(s[0]["available"], false);
        assert_eq!(g[0]["available"], false);

        drop_copy(92).await;

        // The ranked print is 901, the canonical one 905. Either can be the
        // listener's only copy, even though both print exactly the same title.
        assert_eq!(r1, uid(RELEASE, 905));
        assert_eq!(r2, uid(RELEASE, 901));
        for (recording, title) in [("#Zzsignal", "Zzsignal"), ("!!! Studio", "!!!")] {
            db.execute(
                "UPDATE mb_recording SET title = $1 WHERE mbid = $2::text::uuid",
                &[&recording, &rec90],
            )
            .await
            .unwrap();
            set_prints(Some(title), title).await;
            db.batch_execute("SELECT public.mb_refresh_search()").await.unwrap();
            for (release, number, copy) in [(&r2, 901, 91), (&r1, 905, 92)] {
                add_copy(copy, release, 1, 1).await;
                for filter in ["", "&playable=1"] {
                    let query = format!("?q={title}{filter}");
                    let songs = sig_tracks(&get(&member, &format!("/v1/search{query}")).await);
                    let items = sig_suggest(&get(&member, &format!("/v1/search/suggest{query}")).await);
                    for rows in [&songs, &items] {
                        assert_eq!(rows.len(), 1, "{query} with only {number}");
                        let hit = &rows[0];
                        assert_eq!(hit["title"], title);
                        assert_eq!(hit["release_mbid"], release.as_str());
                        assert_eq!(hit["art_url"], art_of(release));
                        assert_eq!(hit["position"], serde_json::json!([1, 1]));
                        assert_eq!(hit["available"], true);
                        assert!(hit.get("other_prints").is_none());
                    }
                    assert_eq!(songs[0]["release"], format!("Release {number}"));
                    assert_eq!(songs[0]["track_id"], uid(TRACK, copy));
                    assert_eq!(items[0]["album_mbid"], group(90));
                }
                drop_copy(copy).await;
            }
            add_copy(92, &r1, 2, 1).await;
            let query = format!("?q={title}&playable=1");
            assert!(sig_tracks(&get(&member, &format!("/v1/search{query}")).await).is_empty());
            assert!(sig_suggest(&get(&member, &format!("/v1/search/suggest{query}")).await).is_empty());
            drop_copy(92).await;
        }
        db.batch_execute(&format!(
            "SET session_replication_role = replica;
             DELETE FROM public.mb_cc0_refresh_state;
             DELETE FROM mb_track WHERE recording_mbid = '{rec90}'::uuid;
             DELETE FROM mb_recording WHERE mbid = '{rec90}'::uuid;
             DELETE FROM mb_release WHERE release_group_mbid = '{grp}'::uuid;
             DELETE FROM mb_release_group WHERE mbid = '{grp}'::uuid;
             DELETE FROM mb_artist WHERE mbid = '{art}'::uuid;
             SET session_replication_role = origin;
             SELECT public.mb_refresh_search();",
            grp = uid(GROUP, 90),
            art = uid(ARTIST, 90),
        ))
        .await
        .unwrap();

        // Check the actual suggestion windows on both sides of full search's 300-row cut.
        seed_suggestion_boundary(&db).await;
        let winner = uid(RECORDING, 5000);
        for n in 299..=301 {
            db.execute(
                "UPDATE mb_recording SET title = 'Zzwhole' WHERE mbid = $1::text::uuid",
                &[&uid(RECORDING, 5000 + n)],
            ).await.unwrap();
            if n == 301 {
                db.execute(
                    "UPDATE mb_recording SET title = '#' || title
                     WHERE mbid BETWEEN $1::text::uuid AND $2::text::uuid",
                    &[&winner, &uid(RECORDING, 5301)],
                ).await.unwrap();
            }
            db.batch_execute("SELECT public.mb_refresh_search()").await.unwrap();
            let query = if n == 301 { "%23Zzwhole" } else { "Zzwhole" };
            let path = format!("/v1/search/suggest?q={query}");
            let all = typed(&get(&member, &path).await, "track");
            assert_eq!(all.first(), Some(&winner), "{n} competitors");
            let filtered = get(&member, &format!("{path}&playable=1")).await;
            assert_eq!(typed(&filtered, "track"), std::slice::from_ref(&winner), "{n} competitors");
            assert_eq!(filtered["items"][0]["available"], true);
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
        let release = |c: &mut Catalogue, artist, group, n, title: &str, year, worldwide: bool, songs: &[u32]| {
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
        let listed = crate::catalogue_detail::artist_list(&db, crate::catalogue_detail::ArtistList::Songs, &busy).await.unwrap();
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
        let get_as = async |cookie: &str, path: &str| {
            let request = Request {
                method: "GET".into(),
                path: path.into(),
                cookie: Some(cookie.into()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: Vec::new(),
            };
            let started = Instant::now();
            let response = handle(&ctx, &request).await;
            eprintln!("{:>6.1} ms  {path}", started.elapsed().as_secs_f64() * 1000.0);
            response
        };
        let get = async |path: &str| -> Value {
            let response = get_as(&member, path).await;
            assert_eq!(response.status, 200, "{path}: {}", response.body);
            serde_json::from_str(&response.body).unwrap()
        };
        let releases = |body: &Value| -> Vec<String> {
            let cards = body["albums"].as_array().unwrap().iter();
            cards.map(|card| card["release_mbid"].as_str().unwrap().to_owned()).collect()
        };
        let playing = |body: &Value| -> Vec<String> {
            let songs = body["top_tracks"].as_array().unwrap().iter();
            let songs = songs.filter(|t| t["track_id"].is_string()).map(|t| t["mbid"].as_str().unwrap().to_owned());
            sorted(songs.collect())
        };
        let cards = async |artist: u32, query: &str| {
            releases(&get(&format!("/v1/artists/{}{query}", uid(ARTIST, artist))).await)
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
        let songs = playing(&top);
        let kept_songs = sorted(held.map(|n| uid(RECORDING, n)).into());
        if songs != kept_songs {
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

        // Unrelated copies around the most that one read returns. The unheld demo has a
        // copy too, in someone else's library, and one more demo is held only on another artist's release.
        const UNRELATED: u32 = 900_000;
        const GUEST: u32 = 506;
        const COMPILATION: u32 = 520;
        let mut c = Catalogue(vec!["SET session_replication_role = replica".into(), "UPDATE catalogue_s3_sources SET accepted_seq = 0".into()]);
        c.artist(COMPILATION, "Other Artist");
        for (n, artist) in [(COMPILATION, COMPILATION), (GUEST, BUSY)] {
            c.group(n, &format!("Release {n}"), artist);
            c.release(n, artist, Some(n), 2024);
            c.on(n, GUEST, 1);
        }
        c.recording(GUEST, "Guest Song", GUEST);
        c.published(GUEST, GUEST, COMPILATION);
        c.published(UNHELD, UNHELD, UNHELD);
        c.0.push(format!("INSERT INTO storage_library_namespaces (id, environment_id, owner_id) VALUES ('{}', '{}', '{OUTSIDER}')", uid(SCOPE, 9), uid(SCOPE, 1)));
        c.0.push(format!("UPDATE storage_validated_digest_winners SET library_id = '{}' WHERE object_id = '{}'", uid(SCOPE, 9), uid(OBJECT, UNHELD)));
        c.0.push(format!("UPDATE storage_validated_digest_references SET library_id = '{}' WHERE object_id = '{}'", uid(SCOPE, 9), uid(OBJECT, UNHELD)));
        c.0.push(format!("UPDATE catalogue_s3_sources SET accepted_seq = 1 WHERE track_id IN ('{}')", held.map(|n| uid(TRACK, n)).join("', '")));
        // That song plays, but the artist's own release of it has no copy, so it gets no card.
        let mut kept_songs = kept_songs;
        kept_songs.push(uid(RECORDING, GUEST));
        let kept_songs = sorted(kept_songs);
        c.copies(UNRELATED, UNRELATED + 39_992, &uid_sql(RECORDING, "n"), &uid_sql(RELEASE, "n"));
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
        db.batch_execute("ANALYZE").await.unwrap();
        let outsider = cookie_of(&ctx.start_session(OUTSIDER).await.unwrap());
        for size in 39_999..=40_001 {
            if size > 39_999 {
                let mut c = Catalogue(Vec::new());
                c.copies(UNRELATED + size, UNRELATED + size, &uid_sql(RECORDING, "n"), &uid_sql(RELEASE, "n"));
                db.batch_execute(&c.0.join(";\n")).await.unwrap();
            }
            let count = "SELECT count(*) FROM catalogue_s3_sources s JOIN storage_validated_digest_winners w USING (object_id)
                         WHERE accepted_seq > 0 AND library_id = $1::text::uuid";
            let copies: i64 = db.query_one(count, &[&uid(SCOPE, 2)]).await.unwrap().get(0);
            assert_eq!(copies, i64::from(size));
            for query in ["?playable=1", ""] {
                let body = get(&format!("/v1/artists/{busy}{query}")).await;
                let shown = sorted(releases(&body));
                let lost = kept.iter().filter(|release| !shown.contains(release)).count();
                let extra = if query.is_empty() { shown.contains(&uid(RELEASE, UNHELD)) } else { shown.len() > kept.len() };
                if lost > 0 || extra {
                    wrong.push(format!("{size} copies{query}: lost {lost} of {}, extra {extra}", kept.len()));
                }
                if !query.is_empty() && playing(&body) != kept_songs {
                    wrong.push(format!("{size} copies{query}, top songs: {:?}", playing(&body)));
                }
            }
            // Listening access is still needed, whatever the size of the library.
            for query in ["?playable=1", ""] {
                let refused = get_as(&outsider, &format!("/v1/artists/{busy}{query}")).await;
                assert_eq!(refused.status, 403, "{}", refused.body);
            }
        }

        // Every one of the artist's 51,000 live songs as well, so even their own copies pass the limit. Three
        // members played the last song of the first concert.
        let live = 100_100;
        let mut c = Catalogue(vec!["SET session_replication_role = replica".into(),
            format!("DELETE FROM tracks WHERE id >= {} AND id <= {}", uid_sql(TRACK, "2000"), uid_sql(TRACK, "2999"))]);
        c.copies(live, live + CONCERTS * 100 - 1, &uid_sql(RECORDING, "n"), &uid_sql(RELEASE, "10000 + (n - 100000) / 100"));
        for user in [MEMBER, OUTSIDER, OWNER] {
            c.0.push(format!(
                "INSERT INTO stream_play_ledger (idempotency_key, user_id, track_id, period_month, stream_seconds, bytes_served, recorded_at)
                 VALUES ('{user}-5eed', '{user}', '{}', '1970-01', 60, 2880000, 1000)", uid(TRACK, live + 99)));
        }
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
        db.batch_execute("ANALYZE").await.unwrap();
        for query in ["?playable=1", ""] {
            let body = get(&format!("/v1/artists/{busy}{query}")).await;
            if body["artist"]["monthly_listeners"] != 5 {
                wrong.push(format!("every song held{query}: {} listeners", body["artist"]["monthly_listeners"]));
            }
            // The studio album from 1991 leads, then the first concert.
            let first = sorted([STUDIO].into_iter().chain(live..live + 9).map(|n| uid(RECORDING, n)).collect());
            if !query.is_empty() && playing(&body) != first {
                wrong.push(format!("every song held{query}, top songs: {:?}", playing(&body)));
            }
            let shown = sorted(releases(&body));
            if shown != every {
                wrong.push(format!("every song held{query}: {} of {} cards", shown.len(), every.len()));
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    }

    const SETS: u32 = 700;
    const HIT_ARTIST: u32 = 701;
    /// A copy in the member's library is numbered from here, clear of the shared fixtures.
    const COPIES: u32 = 150_000 * 21;

    /// More copies of a page's own songs than one read returns: `SETS` has the same 21 songs on 2,001 releases, the
    /// lowest identifier last on each. `HIT_ARTIST` has a single, an album and its deluxe, and the hit is the first
    /// song of up to 80,001 releases by nobody the mirror knows. `BUSY` has the hit too, and songs past its song list
    /// held on such a release only.
    #[tokio::test]
    async fn an_artist_page_keeps_its_songs_and_releases_when_their_copies_pass_one_read() {
        const SET_COUNT: u32 = 2_001;
        const SET_RELEASE: u32 = 700_000;
        const SONG: u32 = 710_000;
        let db = connect_search().await.unwrap();
        seed(&db).await;
        let mut c = artists();
        c.0.insert(0, "SET session_replication_role = replica".into());
        c.artist(SETS, "Box Sets");
        let sets = format!("FROM generate_series(1, {SET_COUNT}) n");
        let (group, release) = (uid_sql(GROUP, "700000 + n"), uid_sql(RELEASE, "700000 + n"));
        c.0.extend([
            format!("INSERT INTO mb_release_group (mbid, name, artist_mbid, type) SELECT {group}, 'Set ' || n, '{}', 'Album' {sets}", uid(ARTIST, SETS)),
            format!("INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year, release_group_mbid)
                     SELECT {release}, '{}', 'Set ' || n, 'Album', 2000, {group} {sets}", uid(ARTIST, SETS)),
        ]);
        for track in 1..=21 {
            c.recording(SONG + 21 - track, &format!("Set Song {track}"), SET_RELEASE + 1);
        }
        c.0.push(format!("INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no)
                          SELECT {release}, {}, 1, t {sets}, generate_series(1, 21) t", uid_sql(RECORDING, "710021 - t")));
        const HIT: u32 = 720_000;
        const B_SIDE: u32 = 720_001;
        const SINGLE: u32 = 720_000;
        const ALBUM: u32 = 720_001;
        const DELUXE: u32 = 720_002;
        c.artist(HIT_ARTIST, "Hit Artist");
        for (n, songs) in [(SINGLE, &[HIT][..]), (ALBUM, &[HIT, B_SIDE])] {
            c.group(n, &format!("Release {n}"), HIT_ARTIST);
            c.release(n, HIT_ARTIST, Some(n), 2001);
            for (at, song) in (1..).zip(songs) {
                c.on(n, *song, at);
            }
        }
        c.recording(HIT, "Hit", SINGLE);
        c.recording(B_SIDE, "B-side", ALBUM);
        c.release(DELUXE, HIT_ARTIST, Some(ALBUM), 2003);
        c.on(DELUXE, B_SIDE, 1);
        c.0.push(format!("UPDATE mb_release SET title = 'Deluxe Edition' WHERE mbid = '{}'", uid(RELEASE, DELUXE)));
        // The studio album opens with the hit too.
        c.on(STUDIO, HIT, 2);
        c.on(STUDIO, B_SIDE, 3);

        // Set copies are numbered by release, then track. The last release's were accepted first.
        c.copies(COPIES + 21, COPIES + 21 * SET_COUNT + 20, &uid_sql(RECORDING, "710000 + 20 - n % 21"), &uid_sql(RELEASE, &format!("700000 + (n - {COPIES}) / 21")));
        let number = |id: &str| format!("('x' || right({id}::text, 8))::bit(32)::int");
        let copies = |id: &str| format!("{id} >= '{}' AND {id} <= '{}'", uid(TRACK, COPIES), uid(TRACK, COPIES + 50_000));
        c.0.push(format!("UPDATE tracks SET medium_no = 1, track_no = {} % 21 + 1 WHERE {}", number("id"), copies("id")));
        c.0.push(format!("UPDATE catalogue_s3_sources SET accepted_seq = {} - {} WHERE {}", COPIES + 50_000, number("track_id"), copies("track_id")));
        for user in [MEMBER, OUTSIDER, OWNER] {
            c.0.push(format!(
                "INSERT INTO stream_play_ledger (idempotency_key, user_id, track_id, period_month, stream_seconds, bytes_served, recorded_at)
                 VALUES ('{user}-5eed', '{user}', '{}', '1970-01', 60, 2880000, 1000)", uid(TRACK, COPIES + 21 + 20)));
        }
        c.0.push("SET session_replication_role = origin".into());
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
        db.batch_execute("ANALYZE").await.unwrap();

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
        let get_as = async |cookie: &str, path: &str| {
            let request = Request {
                method: "GET".into(),
                path: path.into(),
                cookie: Some(cookie.into()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: Vec::new(),
            };
            let started = Instant::now();
            let response = handle(&ctx, &request).await;
            eprintln!("{:>6.1} ms  {path}", started.elapsed().as_secs_f64() * 1000.0);
            response
        };
        let get = async |path: &str| -> Value {
            let response = get_as(&member, path).await;
            assert_eq!(response.status, 200, "{path}: {}", response.body);
            serde_json::from_str(&response.body).unwrap()
        };
        let cards = |body: &Value| -> Vec<String> {
            let cards = body["albums"].as_array().unwrap().iter();
            sorted(cards.map(|card| card["release_mbid"].as_str().unwrap().to_owned()).collect())
        };
        // The songs that play, with the copy each one plays.
        let playing = |songs: &Value| -> Vec<(String, String)> {
            let text = |song: &Value, key: &str| song[key].as_str().unwrap_or_default().to_owned();
            let songs = songs.as_array().unwrap().iter().map(|song| (text(song, "mbid"), text(song, "track_id")));
            songs.filter(|(_, copy)| !copy.is_empty()).collect()
        };
        let artist = |n: u32, query: &str| format!("/v1/artists/{}{query}", uid(ARTIST, n));
        let mut wrong = Vec::new();

        let sets: Vec<_> = (1..=SET_COUNT).map(|n| uid(RELEASE, SET_RELEASE + n)).collect();
        for query in ["?playable=1", ""] {
            let body = get(&artist(SETS, query)).await;
            if cards(&body) != sets {
                wrong.push(format!("sets{query}: {} of {} cards", cards(&body).len(), sets.len()));
            }
            // With missing music hidden the lowest identifier leads, which is track 21. Each song plays the copy on the
            // release its row names.
            let tracks: Vec<u32> = if query.is_empty() { (1..=10).collect() } else { (12..=21).rev().collect() };
            let expected: Vec<_> = tracks.iter().map(|at| (uid(RECORDING, SONG + 21 - at), uid(TRACK, COPIES + 21 + at - 1))).collect();
            if playing(&body["top_tracks"]) != expected {
                wrong.push(format!("sets{query}, top songs: {:?}", playing(&body["top_tracks"])));
            }
            let plays = &body["top_tracks"][0]["plays"];
            if (!query.is_empty() && *plays != 5) || body["artist"]["monthly_listeners"] != 5 {
                wrong.push(format!("sets{query}: {plays} plays, {} listeners", body["artist"]["monthly_listeners"]));
            }
            let album = get(&format!("/v1/release-groups/{}{query}", sets[0])).await;
            let every: Vec<_> = (1..=21).map(|at| (uid(RECORDING, SONG + 21 - at), uid(TRACK, COPIES + 21 + at - 1))).collect();
            if playing(&album["tracks"]) != every || album["tracks"][20]["plays"] != 5 {
                wrong.push(format!("sets{query}, opened: {:?}, {} plays", playing(&album["tracks"]), album["tracks"][20]["plays"]));
            }
        }

        let songs: Vec<_> = (0..21).map(|n| uid(RECORDING, SONG + n)).collect();
        let songs: Vec<_> = songs.iter().map(String::as_str).collect();
        let policy = h.config.private_listening.as_ref().unwrap();
        let found = store.browser_playable_tracks(MEMBER, policy, &songs, &[]).await.unwrap();
        assert_eq!(found.len(), 40_001);
        // An artist with too many songs to list is asked for by release.
        let found = store.browser_playable_tracks(MEMBER, policy, &[], &[&sets[0]]).await.unwrap();
        assert_eq!(found.len(), 21);

        // As releases of one album, the opened edition's copies come before its siblings'.
        db.batch_execute(&format!("UPDATE mb_release SET release_group_mbid = '{}', year = CASE mbid WHEN '{}' THEN 1999 ELSE 2000 END WHERE artist_mbid = '{}'",
            uid(GROUP, SET_RELEASE + 3), sets[1], uid(ARTIST, SETS))).await.unwrap();
        for query in ["?playable=1", ""] {
            let edition = get(&format!("/v1/release-groups/{}{query}", sets[1])).await;
            let every: Vec<_> = (1..=21).map(|at| (uid(RECORDING, SONG + 21 - at), uid(TRACK, COPIES + 42 + at - 1))).collect();
            if edition["album"]["release_mbid"] != sets[1] || playing(&edition["tracks"]) != every {
                wrong.push(format!("one album{query}, opened: {} of 21 songs play on {}", playing(&edition["tracks"]).len(), edition["album"]["release_mbid"]));
            }
            let album = get(&format!("/v1/release-groups/{}{query}", uid(GROUP, SET_RELEASE + 3))).await;
            if playing(&album["tracks"]).len() != 21 {
                wrong.push(format!("one album{query}: {} of 21 songs play", playing(&album["tracks"]).len()));
            }
        }

        // The hit is the first song of so many other releases that those alone fill one read.
        const STRANGER: u32 = 4_000_000;
        const OWN: u32 = 5_000_000;
        // They sort before the artists' own releases.
        let strange_release = uid_sql(RELEASE, "n - 3900000");
        let mut c = Catalogue(vec![
            "SET session_replication_role = replica".into(),
            "UPDATE catalogue_s3_sources SET accepted_seq = 0".into(),
        ]);
        c.copies(STRANGER, STRANGER + 39_998, &format!("'{}'", uid(RECORDING, HIT)), &strange_release);
        let held = [STUDIO, DEMOS[0], DEMOS[1], DEMOS[3]];
        for (n, (song, release)) in (OWN..).zip([(HIT, SINGLE), (HIT, ALBUM), (B_SIDE, ALBUM), (HIT, STUDIO), (B_SIDE, STUDIO), (B_SIDE, DELUXE)].into_iter().chain(held.map(|n| (n, n)))) {
            c.published(n, song, release);
        }
        // Someone else's copy, and one that isn't published.
        const LOST: u32 = 6_000_000;
        for (n, song) in [(LOST, UNHELD), (LOST + 1, DEMOS[4])] {
            c.published(n, song, song);
        }
        c.0.push(format!("INSERT INTO storage_library_namespaces (id, environment_id, owner_id) VALUES ('{}', '{}', '{OUTSIDER}')", uid(SCOPE, 9), uid(SCOPE, 1)));
        c.0.push(format!("UPDATE storage_validated_digest_winners SET library_id = '{}' WHERE object_id = '{}'", uid(SCOPE, 9), uid(OBJECT, LOST)));
        c.0.push(format!("UPDATE storage_validated_digest_references SET library_id = '{}' WHERE object_id = '{}'", uid(SCOPE, 9), uid(OBJECT, LOST)));
        c.0.push(format!("UPDATE catalogue_s3_sources SET accepted_seq = 0 WHERE track_id = '{}'", uid(TRACK, LOST + 1)));
        c.0.push(format!("UPDATE catalogue_s3_sources SET accepted_seq = 2 WHERE track_id >= '{}' AND track_id <= '{}'", uid(TRACK, OWN), uid(TRACK, OWN + 99)));
        c.0.push("SET session_replication_role = origin".into());
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
        db.batch_execute("ANALYZE").await.unwrap();
        let kept = held.map(|n| uid(RELEASE, n));
        let mut kept_songs: Vec<_> = held.into_iter().chain([HIT, B_SIDE]).map(|n| uid(RECORDING, n)).collect();
        let mut strangers = 39_999;
        for (at, more) in [0, 1, 1, 40_000].into_iter().enumerate() {
            let mut c = Catalogue(vec!["SET session_replication_role = replica".into()]);
            if at == 3 {
                // Two songs past the list, one on each page of the artist's songs, have their only copy on a release
                // the mirror doesn't know. The songs play, but the artist's releases of them don't.
                for (n, song) in [(2, DEMOS[4]), (3, 151_099)] {
                    c.published(LOST + n, song, 9_999_997 + n);
                    kept_songs.push(uid(RECORDING, song));
                }
            }
            if more > 0 {
                c.copies(STRANGER + strangers, STRANGER + strangers + more - 1, &format!("'{}'", uid(RECORDING, HIT)), &strange_release);
                strangers += more;
            }
            db.batch_execute(&c.0.join(";\n")).await.unwrap();
            for query in ["?playable=1", ""] {
                let body = get(&artist(HIT_ARTIST, query)).await;
                let both = [(uid(RECORDING, HIT), uid(TRACK, OWN)), (uid(RECORDING, B_SIDE), uid(TRACK, OWN + 2))];
                if cards(&body) != [SINGLE, ALBUM, DELUXE].map(|n| uid(RELEASE, n)) || playing(&body["top_tracks"]) != both {
                    wrong.push(format!("hit on {strangers} others{query}: {:?}, {:?}", cards(&body), playing(&body["top_tracks"])));
                }
                let body = get(&artist(BUSY, query)).await;
                let shown = cards(&body);
                let lost = kept.iter().filter(|release| !shown.contains(release)).count();
                let extra = if query.is_empty() { shown.contains(&uid(RELEASE, UNHELD)) } else { shown.len() > kept.len() };
                if lost > 0 || extra {
                    wrong.push(format!("busy, hit on {strangers} others{query}: lost {lost} of {}, extra {extra}", kept.len()));
                }
                let songs = sorted(playing(&body["top_tracks"]).into_iter().map(|(song, _)| song).collect());
                let missing = kept_songs.iter().filter(|song| !songs.contains(song)).count();
                if !query.is_empty() && (missing > 0 || songs.len() > kept_songs.len()) {
                    wrong.push(format!("busy, hit on {strangers} others{query}: {missing} top songs lost of {}", kept_songs.len()));
                }
                if query.is_empty() && ![STUDIO, HIT, B_SIDE].iter().all(|n| songs.contains(&uid(RECORDING, *n))) {
                    wrong.push(format!("busy, hit on {strangers} others, shown: top songs {songs:?}"));
                }
                for n in [HIT_ARTIST, BUSY] {
                    assert_eq!(get_as(&outsider, &artist(n, query)).await.status, 403);
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    const HUGE: u32 = 800;
    const SMALL: u32 = 850;

    /// `HUGE` has 250,000 rows, too many for any list of their songs. `SMALL` has the same few
    /// other releases, numbered 50 later. The member holds two songs of each on releases the
    /// mirror doesn't know: a demo, and a song on an album and its deluxe.
    #[tokio::test]
    async fn an_artist_page_keeps_songs_held_only_on_unknown_releases_past_every_song_list() {
        use crate::catalogue_detail::{artist_list, ArtistList, Kind, SONG_BLOCKS};
        const CONCERTS: u32 = 2_500;
        const FIRST: u32 = 2_000_000;
        const COPY: u32 = 8_000_000;
        const UNKNOWN: u32 = 9_000_000;
        // Added to an artist's number: releases, their albums, and songs.
        const DEMO: u32 = 1;
        const ALBUM: u32 = 2;
        const DELUXE: u32 = 3;
        const OWN: u32 = 4;
        const OTHERS: u32 = 5;
        const UNPUBLISHED: u32 = 6;
        const DEEP_CUT: u32 = ALBUM;
        const BONUS: u32 = DELUXE;
        let db = connect_search().await.unwrap();
        seed(&db).await;
        let mut c = Catalogue(vec!["SET session_replication_role = replica".into()]);
        let (huge, g, r) = (uid(ARTIST, HUGE), uid_sql(GROUP, &format!("{FIRST} + n")), uid_sql(RELEASE, &format!("{FIRST} + n")));
        let song = uid_sql(RECORDING, &format!("{FIRST} + n * 100 + t"));
        let concerts = format!("FROM generate_series(1, {CONCERTS}) n");
        c.0.extend([
            format!("INSERT INTO storage_library_namespaces (id, environment_id, owner_id) VALUES ('{}', '{}', '{OUTSIDER}')", uid(SCOPE, 9), uid(SCOPE, 1)),
            format!("INSERT INTO mb_release_group (mbid, name, artist_mbid, type) SELECT {g}, 'Concert ' || n, '{huge}', 'Album' {concerts}"),
            format!("INSERT INTO mb_release (mbid, artist_mbid, title, release_type, year, release_group_mbid)
                     SELECT {r}, '{huge}', 'Concert ' || n, 'Album', 2021, {g} {concerts}"),
            format!("INSERT INTO mb_recording (mbid, release_mbid, title, duration_ms) SELECT {song}, {r}, 'Live', 1 {concerts}, generate_series(0, 99) t"),
            format!("INSERT INTO mb_track (release_mbid, recording_mbid, medium_no, track_no) SELECT {r}, {song}, 1, t + 1 {concerts}, generate_series(0, 99) t"),
        ]);
        // Added last, so past the first 50,000 songs.
        for artist in [HUGE, SMALL] {
            c.artist(artist, &format!("Artist {artist}"));
            for n in [DEMO, ALBUM, OWN, OTHERS, UNPUBLISHED] {
                c.group(artist + n, &format!("Album {n}"), artist);
                // A demo, so with missing music shown it has a card only if it plays.
                c.0.push(format!("INSERT INTO mb_release_group_info VALUES ('{}', NULL, NULL, 512)", uid(GROUP, artist + n)));
                c.release(artist + n, artist, Some(artist + n), 2024);
                c.recording(artist + n, &format!("Song {n}"), artist + n);
                c.on(artist + n, artist + n, 1);
            }
            c.release(artist + DELUXE, artist, Some(artist + ALBUM), 2025);
            c.0.push(format!("UPDATE mb_release SET title = 'Deluxe Edition' WHERE mbid = '{}'", uid(RELEASE, artist + DELUXE)));
            c.recording(artist + BONUS, "Bonus", artist + DELUXE);
            c.on(artist + DELUXE, artist + DEEP_CUT, 1);
            c.on(artist + DELUXE, artist + BONUS, 2);
            for n in [DEMO, DEEP_CUT, OTHERS, UNPUBLISHED] {
                c.published(COPY + artist + n, artist + n, UNKNOWN + artist + n);
            }
            c.published(COPY + artist + OWN, artist + OWN, artist + OWN);
            for table in ["winners", "references"] {
                c.0.push(format!("UPDATE storage_validated_digest_{table} SET library_id = '{}' WHERE object_id = '{}'", uid(SCOPE, 9), uid(OBJECT, COPY + artist + OTHERS)));
            }
            c.0.push(format!("UPDATE catalogue_s3_sources SET accepted_seq = 0 WHERE track_id = '{}'", uid(TRACK, COPY + artist + UNPUBLISHED)));
        }
        c.0.push("SET session_replication_role = origin".into());
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
        db.batch_execute("ANALYZE").await.unwrap();

        // No list of their songs leads to the two, and neither does the page.
        let kept = [DEMO, DEEP_CUT].map(|n| uid(RECORDING, HUGE + n));
        assert_eq!(artist_list(&db, ArtistList::SongPage(0), &huge).await.unwrap(), [""; 0]);
        let page = crate::catalogue_detail::read(&db, Kind::Artist, &huge, None).await.unwrap().unwrap();
        for list in [ArtistList::Songs, ArtistList::SharedSongs] {
            let songs = artist_list(&db, list, &huge).await.unwrap();
            assert!(kept.iter().all(|song| !songs.contains(song) && !page.recordings().contains(&song.as_str())), "{list:?}");
        }
        // The blocks hold every row once.
        let mut rows = Vec::new();
        for block in 0..SONG_BLOCKS {
            let songs = artist_list(&db, ArtistList::SongBlock(block), &huge).await.unwrap();
            assert!((8_000..25_000).contains(&songs.len()), "block {block}: {}", songs.len());
            rows.extend(songs);
        }
        assert_eq!(rows.len(), 250_007);
        assert!(kept.iter().all(|song| rows.contains(song)));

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
        let get = async |cookie: &str, path: &str| {
            let request = Request {
                method: "GET".into(),
                path: path.into(),
                cookie: Some(cookie.into()),
                origin: Some(ORIGIN.into()),
                authorization: None,
                stripe_signature: None,
                body: Vec::new(),
            };
            let started = Instant::now();
            let response = handle(&ctx, &request).await;
            eprintln!("{:>6.1} ms  {path}", started.elapsed().as_secs_f64() * 1000.0);
            response
        };
        // What a page adds to the artist's number for each card, and each song that plays with
        // the copy it plays.
        let shown = async |artist: u32, query: &str| -> (Vec<u32>, Vec<(u32, u32)>) {
            let response = get(&member, &format!("/v1/artists/{}{query}", uid(ARTIST, artist))).await;
            assert_eq!(response.status, 200, "{}", response.body);
            let body: Value = serde_json::from_str(&response.body).unwrap();
            let number = |id: &Value| u32::from_str_radix(&id.as_str().unwrap()[28..], 16).unwrap();
            let cards = body["albums"].as_array().unwrap().iter().map(|card| number(&card["release_mbid"]));
            let songs = body["top_tracks"].as_array().unwrap().iter().filter(|song| song["track_id"].is_string());
            // A song keeps its title, but names no release the mirror doesn't know.
            for song in songs.clone() {
                let named = number(&song["mbid"]) == artist + OWN;
                assert!(!song["title"].as_str().unwrap().is_empty() && song["release_mbid"].is_string() == named, "{song}");
            }
            let mut cards: Vec<_> = cards.filter(|n| *n < FIRST).map(|n| n - artist).collect();
            let mut songs: Vec<_> = songs.map(|song| (number(&song["mbid"]) - artist, number(&song["track_id"]) - COPY - artist)).collect();
            cards.sort();
            songs.sort();
            (cards, songs)
        };
        let held = [DEMO, DEEP_CUT, OWN].map(|n| (n, n));
        let (cards, songs) = shown(SMALL, "?playable=1").await;
        // Only the release a copy was published under gets a card.
        assert_eq!((cards.clone(), songs), (vec![OWN], held.into()));
        assert_eq!(shown(HUGE, "?playable=1").await, (cards.clone(), held.into()));
        // With missing music shown, a page has room for only some of the artist's songs.
        assert_eq!(shown(HUGE, "").await.0, cards);
        for query in ["?playable=1", ""] {
            assert_eq!(get(&outsider, &format!("/v1/artists/{huge}{query}")).await.status, 403);
        }
    }

    #[tokio::test]
    async fn an_artist_page_orders_same_year_personal_releases_by_issue_date() {
        let db = connect_search().await.unwrap();
        seed(&db).await;
        let mut c = artists();
        c.0.insert(0, "SET session_replication_role = replica".into());
        c.published(1111, 451, 451);
        c.published(1112, 461, 461);
        c.0.push(format!(
            "UPDATE mb_release SET year = 2015 WHERE mbid = '{}'",
            uid(RELEASE, 461)
        ));
        c.0.push(format!(
            "UPDATE mb_release_group_info SET first_release_date = '2015-01-01' WHERE release_group_mbid = '{}'",
            uid(GROUP, 405)
        ));
        c.0.push(format!(
            "UPDATE mb_release_group_info SET first_release_date = '2015-12-01' WHERE release_group_mbid = '{}'",
            uid(GROUP, 406)
        ));
        c.0.push("SET session_replication_role = origin".into());
        db.batch_execute(&c.0.join(";\n")).await.unwrap();
        db.batch_execute("ANALYZE").await.unwrap();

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
        let nine = uid(ARTIST, NINE);
        for query in ["?playable=1", ""] {
            let response = handle(
                &ctx,
                &Request {
                    method: "GET".into(),
                    path: format!("/v1/artists/{nine}{query}"),
                    cookie: Some(member.clone()),
                    origin: Some(ORIGIN.into()),
                    authorization: None,
                    stripe_signature: None,
                    body: Vec::new(),
                },
            )
            .await;
            assert_eq!(response.status, 200, "{query}: {}", response.body);
            let body: Value = serde_json::from_str(&response.body).unwrap();
            let albums = body["albums"].as_array().unwrap();
            let same_year: Vec<&str> = albums
                .iter()
                .filter(|card| card["year"].as_i64() == Some(2015))
                .map(|card| card["title"].as_str().unwrap())
                .collect();
            assert_eq!(
                same_year,
                vec!["Self Released", "Worldwide"],
                "expected December 2015 personal release before January 2015 shared release for query {query:?}"
            );
            assert!(
                albums.iter().all(|card| card.get("issued").is_none()),
                "public artist album cards must not expose internal sort date"
            );
        }
    }

    #[tokio::test]
    async fn artist_list_transactions_disable_postgres_jit() {
        use crate::catalogue_detail::{ArtistList, SONG_BLOCKS};
        let db = connect_search().await.unwrap();
        seed(&db).await;
        let mut c = Catalogue(vec!["SET session_replication_role = replica".into()]);
        c.artist(901, "JIT Check Artist");
        c.artist(902, "JIT Other Artist");
        c.group(901, "JIT Album", 901);
        c.group(902, "JIT Comp", 902);
        c.release(901, 901, Some(901), 2024);
        c.release(902, 902, Some(902), 2024);
        c.recording(901, "JIT Song", 901);
        c.on(901, 901, 1);
        c.on(902, 901, 1);
        c.0.push("SET session_replication_role = origin".into());
        db.batch_execute(&c.0.join(";\n")).await.unwrap();

        async fn connect_requiring_jit_off() -> Result<Client, StoreError> {
            let client = connect_search().await?;
            client
                .batch_execute(
                    "SET jit = on; \
                     CREATE TEMP VIEW mb_release AS \
                     SELECT * FROM public.mb_release WHERE current_setting('jit') = 'off';",
                )
                .await
                .map_err(|_| StoreError)?;
            Ok(client)
        }

        let store = crate::worker_entry::search_store_for_postgres_test(
            connect_requiring_jit_off,
            (scope(1), scope(2), scope(3), BUCKET, scope(4)),
        );
        let artist = uid(ARTIST, 901);
        let song = uid(RECORDING, 901);
        let release = uid(RELEASE, 901);
        for (list, expected) in [
            (ArtistList::Songs, &song),
            (ArtistList::SongPage(0), &song),
            (ArtistList::Releases, &release),
            (ArtistList::SharedSongs, &song),
        ] {
            let found = store.artist_list(list, &artist).await.unwrap();
            assert_eq!(
                found,
                vec![expected.clone()],
                "expected SET LOCAL jit = off for {list:?}"
            );
        }
        let mut block_songs = Vec::new();
        for block in 0..SONG_BLOCKS {
            block_songs.extend(
                store
                    .artist_list(ArtistList::SongBlock(block), &artist)
                    .await
                    .unwrap(),
            );
        }
        assert_eq!(
            block_songs,
            vec![song],
            "expected SET LOCAL jit = off across SongBlock transactions"
        );
    }
}
