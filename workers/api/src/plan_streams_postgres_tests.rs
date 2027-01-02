// Real handlers, store and SQL over synthetic rows; only `nntune_search_ci` is accepted. Run with one test thread.

/// How many of an account's sessions may play at once.
mod plan_streams {
    use super::search_playable::{
        connect_search, scope, seed, uid, BUCKET, INVITE, MEMBER, OBJECT, OWNER, RECORDING, SCOPE,
        TRACK,
    };
    use super::*;
    use crate::native_rest::{issue_credential, Pepper, Scope};
    use crate::private_catalogue_read::PublicationScope;
    use crate::private_playback::{browser::BrowserScope, PrivatePlayback};
    use crate::worker_entry::{handle_with_transport_headers, relay_media, CollectedBody};
    use serde_json::{json, Value};
    use tokio_postgres::Client;

    const BOT: &str = "zq-bot";
    const BOT_INVITE: i64 = 9102;
    const PEPPER: Pepper<'static> = Pepper {
        version: 1,
        bytes: &[7; 32],
    };
    /// Published tracks and their recordings.
    const SONGS: [(u32, u32); 4] = [(1, 10), (2, 32), (11, 2100), (12, 2200)];

    fn song(n: usize) -> String {
        uid(TRACK, SONGS[n].0)
    }

    fn wall() -> u64 {
        crate::worker_entry::now_millis() / 1000
    }

    /// The member is on the Plus plan. The bot is a service account with a key.
    async fn accounts(db: &Client) -> String {
        seed(db).await;
        let now = i64::try_from(wall()).unwrap();
        let mut sql = vec!["SET session_replication_role = replica".to_owned()];
        for table in [
            "stream_play_ledger",
            "member_away",
            "member_handoffs",
            "device_commands",
            "member_devices",
            "playback_leases",
            "playback_lease_slots",
            "subscriptions",
            "service_accounts",
            "native_rest_credentials",
        ] {
            sql.push(format!(
                "DELETE FROM public.{table} WHERE user_id LIKE 'zq-%'"
            ));
        }
        sql.push(format!(
            "DELETE FROM public.invite_codes WHERE id = {BOT_INVITE}"
        ));
        sql.push("UPDATE public.plans SET max_concurrent_streams = 1 WHERE id = 'plus'".into());
        sql.push("DROP TABLE IF EXISTS public.private_library_admissions".into());
        sql.push(include_str!("private_library_schema.sql").to_owned());
        sql.push(format!(
            "INSERT INTO public.users (id, email, created_at, role, invite_code_hash)
               VALUES ('{BOT}', 'zq-bot@example.test', 1, 'member', 'zq-bot-hash');
             INSERT INTO public.invite_codes (id, code_hash, used, created_at, issued_by, kind, email,
                 expires_at, redeemed_by, redeemed_at)
               VALUES ({BOT_INVITE}, 'zq-bot-hash', TRUE, 1, '{OWNER}', 'admin', 'zq-bot@example.test',
                 4000000000, '{BOT}', 2);
             INSERT INTO public.service_accounts (user_id, created_at) VALUES ('{BOT}', {now});
             INSERT INTO public.subscriptions (user_id, stripe_subscription_id, stripe_customer_id,
                 stripe_subscription_item_id, stripe_price_id, plan_id, status, paid_through_at)
               VALUES ('{MEMBER}', 'zq-sub', 'zq-cus', 'zq-item', 'zq-price', 'plus', 'active',
                 now() + interval '10 days')"
        ));
        for (track, _) in SONGS {
            sql.push(format!(
                "INSERT INTO public.private_library_admissions VALUES ({BOT_INVITE}, '{BOT}', '{}', 1, '{}')",
                uid(TRACK, track),
                uid(OBJECT, track)
            ));
        }
        sql.push("SET session_replication_role = origin".into());
        db.batch_execute(&sql.join(";\n")).await.unwrap();
        let scopes = [Scope::StreamRead, Scope::PlaysWrite];
        let key = issue_credential(BOT, &scopes, 3600, wall(), &PEPPER).unwrap();
        let named: Vec<&str> = scopes.iter().map(Scope::as_str).collect();
        db.execute(
            "INSERT INTO public.native_rest_credentials (id, user_id, key_prefix, key_hmac, pepper_version,
                 scopes, created_at, expires_at, created_from_ip)
             VALUES ($1, $2, $3, $4, 1, $5, $6, $7, '192.0.2.1')",
            &[
                &key.record.id,
                &BOT,
                &key.record.key_prefix,
                &key.record.key_hmac,
                &named,
                &now,
                &(now + 3600),
            ],
        )
        .await
        .unwrap();
        format!("Bearer {}", key.display_once)
    }

    struct Rig<S> {
        db: Client,
        h: Harness,
        store: S,
        bot_key: String,
    }

    async fn rig() -> Rig<impl Store + SingleUseStore> {
        let db = connect_search().await.unwrap();
        let bot_key = accounts(&db).await;
        let mut h = harness();
        h.config = cfg()
            .with_play_grant_secret(PLAY_SECRET.to_vec())
            .with_native_rest_pepper(PEPPER.bytes.to_vec(), PEPPER.version)
            .with_headless_playback(true);
        h.config.private_listening = crate::private_listening::PrivateListening::parse(
            &json!({
                "owner_user_id": OWNER,
                "invite_ids": [INVITE, BOT_INVITE],
                "expires_at": 4_000_000_000u64,
                "library_scope": {"environment_id": uid(SCOPE, 1), "library_id": uid(SCOPE, 2)},
            })
            .to_string(),
        );
        assert!(h.config.private_listening.is_some());
        let store = crate::worker_entry::search_store_for_postgres_test(
            connect_search,
            (scope(1), scope(2), scope(3), BUCKET, scope(4)),
        );
        Rig {
            db,
            h,
            store,
            bot_key,
        }
    }

    /// A signed-in browser session. Its tabs are its devices.
    struct Browser {
        cookie: String,
        binding: String,
    }

    impl<S: Store + SingleUseStore> Rig<S> {
        fn ctx(&self) -> Ctx<'_, S, FakeMailer, FakeDialer, FakeDns> {
            Ctx {
                cfg: &self.h.config,
                store: &self.store,
                mailer: &self.h.mailer,
                dialer: &self.h.dialer,
                dns: &self.h.dns,
                stripe: &self.h.stripe,
                now: wall(),
                source_ip: "198.51.100.9".to_string(),
            }
        }

        async fn browser(&self, user: &str) -> Browser {
            let ctx = self.ctx();
            let cookie = cookie_of(&ctx.start_session(user).await.unwrap());
            let get = request("GET", "/", Some(&cookie), None, Value::Null);
            let claims = ctx.authenticate(&get, false).await.ok().unwrap().0;
            Browser {
                cookie,
                binding: session_binding(&claims),
            }
        }

        async fn send(&self, who: &Browser, path: &str, body: Value) -> (u16, Value) {
            let headers = HashMap::from([
                (PAGE_HEADER.into(), "1".into()),
                (SESSION_BINDING_HEADER.to_owned(), who.binding.clone()),
                ("x-nntune-browser-playback".to_owned(), "1".to_owned()),
            ]);
            let request = request("POST", path, Some(&who.cookie), None, body);
            let ctx = self.ctx();
            let reply = heap_future(|| handle_with_transport_headers(&ctx, request, &headers)).await;
            (
                reply.status,
                serde_json::from_str(&reply.body).unwrap_or_default(),
            )
        }

        /// A start, or with `play` the renewal of one.
        async fn play(&self, who: &Browser, tab: &str, n: usize, play: Option<&str>) -> Option<String> {
            let mut body = json!({"track_id": song(n), "session_id": tab});
            match play {
                Some(play) => body["play_id"] = play.into(),
                None => body["request_id"] = uuid().into(),
            }
            let (status, reply) = self.send(who, "/v1/plays", body).await;
            assert!(matches!(status, 200 | 404), "{status} {reply}");
            (status == 200).then(|| reply["playId"].as_str().unwrap().to_owned())
        }

        /// Whether the relay lets this tab read the audio of its play.
        async fn reads(&self, who: &Browser, tab: &str, n: usize, play: &str) -> bool {
            let path = format!("/v1/plays/media/{}/{tab}/{play}", song(n));
            let get = request("GET", &path, Some(&who.cookie), None, Value::Null);
            let headers = HashMap::from([
                ("sec-fetch-site".to_owned(), "same-origin".to_owned()),
                ("range".to_owned(), "bytes=0-".to_owned()),
            ]);
            let (ctx, body) = (self.ctx(), CollectedBody::Complete(Vec::new()));
            let relayed =
                heap_future(|| relay_media(&ctx, &get, &body, &headers, async |_| ())).await;
            matches!(relayed, Some(Ok(())))
        }

        async fn sync(&self, who: &Browser, tab: &str, song_n: Option<usize>, paused: bool, seen: i64) -> Value {
            let mut body = json!({
                "device_id": tab, "label": tab, "kind": "phone", "coordinated": true, "queue_version": 5,
                "accepted": seen, "heard": seen,
                "state": {"track_id": song_n.map(song), "position_ms": 1000, "paused": paused, "volume": 70},
            });
            if let Some(n) = song_n {
                body["queue"] = json!({"rev": format!("q5-{tab}"), "ids": [song(n)]});
            }
            let (status, reply) = self.send(who, "/v1/me/devices/sync", body).await;
            assert_eq!(status, 200, "{reply}");
            reply
        }

        /// Time passes for the devices and leases of an account.
        async fn later(&self, user: &str, seconds: i32) {
            let ago = "make_interval(secs => $2::int)";
            for sql in [
                format!("UPDATE public.member_devices SET seen_at = seen_at - {ago}, state_at = state_at - {ago}, taken_at = taken_at - {ago} WHERE user_id = $1"),
                format!("UPDATE public.member_handoffs SET created_at = created_at - {ago} WHERE user_id = $1"),
                format!("UPDATE public.device_commands SET created_at = created_at - {ago} WHERE user_id = $1"),
                "UPDATE public.playback_leases SET updated_at = updated_at - $2::int WHERE user_id = $1".into(),
                "UPDATE public.playback_lease_slots SET updated_at = updated_at - $2::int WHERE user_id = $1".into(),
            ] {
                self.db.execute(&sql, &[&user, &seconds]).await.unwrap();
            }
        }

        /// Nothing arrives from this device for so long.
        async fn unheard(&self, user: &str, tab: &str, seconds: i32) {
            for sql in [
                "UPDATE public.member_devices SET seen_at = seen_at - make_interval(secs => $3::int), state_at = state_at - make_interval(secs => $3::int) WHERE user_id = $1 AND device_id = $2",
                "UPDATE public.member_away SET seen_at = seen_at - make_interval(secs => $3::int) WHERE user_id = $1 AND device_id = $2",
            ] {
                self.db.execute(sql, &[&user, &tab, &seconds]).await.unwrap();
            }
        }

        /// What the player does for a start that needs a place: it asks, and starts only once told to.
        async fn ask(&self, user: &str, who: &Browser, tab: &str, from: &str, n: usize) -> i64 {
            self.later(user, 1).await;
            self.sync(who, tab, Some(n), true, 0).await;
            let ask = json!({"from": from, "local": from == tab, "solo": "wait"});
            let path = format!("/v1/me/devices/{tab}/handoff");
            let (status, asked) = self.send(who, &path, ask).await;
            assert_eq!(status, 200, "{asked}");
            self.later(user, 1).await;
            asked["seq"].as_i64().unwrap()
        }

        async fn told_to(&self, user: &str, who: &Browser, tab: &str, n: usize, paused: bool, seen: i64) -> Vec<String> {
            self.later(user, 1).await;
            let reply = self.sync(who, tab, Some(n), paused, seen).await;
            told(&reply).into_iter().map(str::to_owned).collect()
        }

        /// The sessions with a live lease.
        async fn holders(&self, user: &str) -> Vec<String> {
            self.db
                .query(
                    "SELECT session_id FROM (SELECT user_id, session_id, expires_at FROM public.playback_leases
                     UNION ALL SELECT user_id, session_id, expires_at FROM public.playback_lease_slots) l
                     WHERE user_id = $1 AND expires_at > $2 ORDER BY 1",
                    &[&user, &i64::try_from(wall()).unwrap()],
                )
                .await
                .unwrap()
                .iter()
                .map(|row| row.get(0))
                .collect()
        }

        async fn guild(&self, session: &str, n: usize) -> (u16, Value) {
            let body = json!({"track_id": uid(RECORDING, SONGS[n].1), "session_id": session});
            let request = request("POST", "/v1/plays", None, Some(&self.bot_key), body);
            let (ctx, headers) = (self.ctx(), HashMap::new());
            let reply = heap_future(|| handle_with_transport_headers(&ctx, request, &headers)).await;
            (reply.status, serde_json::from_str(&reply.body).unwrap())
        }

        /// Whether Stream still serves this grant.
        async fn streams(&self, grant: &Value) -> bool {
            let service = PrivatePlayback {
                policy: self.h.config.private_listening.as_ref(),
                grant_secret: PLAY_SECRET,
            };
            let scope = BrowserScope {
                publication: PublicationScope {
                    environment: scope(1),
                    library: scope(2),
                    provider_configuration: scope(3),
                    bucket: BUCKET,
                },
                root_version: scope(4),
            };
            let now = std::time::SystemTime::now;
            service
                .load_for_stream(&self.db, grant.as_str().unwrap(), scope, now, true)
                .await
                .unwrap()
                .is_some()
        }
    }

    fn uuid() -> String {
        let hex = crate::native_rest::lowercase_hex(
            &crate::random::secure_random_bytes::<16>().unwrap(),
        );
        format!(
            "{}-{}-4{}-8{}-{}",
            &hex[..8],
            &hex[8..12],
            &hex[13..16],
            &hex[17..20],
            &hex[20..]
        )
    }

    fn request(
        method: &str,
        path: &str,
        cookie: Option<&str>,
        authorization: Option<&str>,
        body: Value,
    ) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            cookie: cookie.map(str::to_owned),
            origin: cookie.map(|_| ORIGIN.to_owned()),
            authorization: authorization.map(str::to_owned),
            stripe_signature: None,
            body: if body.is_null() {
                Vec::new()
            } else {
                body.to_string().into_bytes()
            },
        }
    }

    fn told(reply: &Value) -> Vec<&str> {
        let commands = reply["commands"].as_array().unwrap();
        commands
            .iter()
            .map(|command| command["kind"].as_str().unwrap())
            .collect()
    }

    /// The owner raises and lowers a plan while members play. No deploy, no new session.
    #[tokio::test]
    async fn a_plan_lets_that_many_devices_play_their_own_songs() {
        let rig = rig().await;
        let member = rig.browser(MEMBER).await;
        let owner_sets = async |streams: i32| {
            let sql = "UPDATE public.plans SET max_concurrent_streams = $1 WHERE id = 'plus'";
            assert_eq!(rig.db.execute(sql, &[&streams]).await.unwrap(), 1);
        };
        let asks = async |tab: &str, n: usize| {
            let body = json!({"track_id": song(n), "session_id": tab, "check": true});
            let (status, reply) = rig.send(&member, "/v1/plays", body).await;
            assert_eq!(status, 200, "{reply}");
            reply["room"].as_bool().unwrap()
        };

        // One stream: a second device has to take over.
        let phone = rig.play(&member, "phone", 0, None).await.unwrap();
        rig.sync(&member, "phone", Some(0), false, 0).await;
        assert!(!asks("laptop", 1).await);

        // Two: it plays another song, and both renew and read their audio.
        owner_sets(2).await;
        assert!(asks("laptop", 1).await);
        assert_eq!(rig.holders(MEMBER).await, ["phone"], "asking starts nothing");
        rig.later(MEMBER, 5).await;
        let laptop = rig.play(&member, "laptop", 1, None).await.unwrap();
        for _ in 0..3 {
            rig.later(MEMBER, 25).await;
            for (tab, n, play) in [("phone", 0, &phone), ("laptop", 1, &laptop)] {
                let heard = rig.sync(&member, tab, Some(n), false, 0).await;
                assert_eq!(told(&heard), [""; 0], "{tab} plays on");
                assert_eq!(rig.play(&member, tab, n, Some(play)).await.as_ref(), Some(play));
                assert!(rig.reads(&member, tab, n, play).await);
            }
        }
        let heard = rig.sync(&member, "tablet", None, true, 0).await;
        assert_eq!(heard["max_streams"], 2);

        // A third is refused, and nobody stops for it.
        assert!(!asks("tablet", 2).await);
        assert_eq!(rig.play(&member, "tablet", 2, None).await, None);
        rig.later(MEMBER, 1).await;
        for (tab, n) in [("phone", 0), ("laptop", 1)] {
            assert_eq!(told(&rig.sync(&member, tab, Some(n), false, 0).await), [""; 0]);
        }
        assert_eq!(rig.holders(MEMBER).await, ["laptop", "phone"]);

        // It asks for a place: the device whose song began first stops, and only its silence makes room.
        let told_to = async |tab, n, paused, seen| {
            rig.told_to(MEMBER, &member, tab, n, paused, seen).await
        };
        let seq = rig.ask(MEMBER, &member, "tablet", "tablet", 2).await;
        let laptop_hears = rig.sync(&member, "laptop", Some(1), false, 0).await;
        assert_eq!((told(&laptop_hears), &laptop_hears["handoff"]), (vec![], &Value::Null));
        assert_eq!(told_to("tablet", 2, true, 0).await, [""; 0]);
        assert_eq!(rig.play(&member, "tablet", 2, None).await, None, "the phone still sounds");
        assert_eq!(told_to("phone", 0, false, 0).await, ["pause"]);
        assert_eq!(told_to("tablet", 2, true, 0).await, [""; 0]);
        told_to("phone", 0, true, seq).await;
        assert_eq!(told_to("tablet", 2, true, 0).await.len(), 1);
        let tablet = rig.play(&member, "tablet", 2, None).await.unwrap();
        assert_eq!(rig.play(&member, "laptop", 1, Some(&laptop)).await, Some(laptop.clone()));
        assert!(rig.reads(&member, "laptop", 1, &laptop).await);
        assert!(rig.reads(&member, "tablet", 2, &tablet).await);
        assert_eq!(rig.holders(MEMBER).await, ["laptop", "tablet"]);
        assert_eq!(rig.play(&member, "phone", 0, Some(&phone)).await, None, "its place is taken");

        // The stream worker reports cumulative bytes for each granted play.
        let started = wall() - 10;
        let meter = async |play: &str, bytes, at| {
            let window = crate::ledger::prepare_play_window(MEMBER, &song(1), play, bytes, None, None, at).unwrap();
            rig.store.record_play_window(&window).await.unwrap();
        };
        meter(&laptop, 96_000, started).await;

        // The laptop's music has moved to the phone. Play on the laptop then stops one device, not the phone as well.
        let seq = rig.ask(MEMBER, &member, "phone", "laptop", 0).await;
        assert_eq!(told_to("tablet", 2, false, 0).await, [""; 0]);
        assert_eq!(told_to("laptop", 1, false, 0).await, ["pause"]);
        told_to("laptop", 1, true, seq).await;
        assert_eq!(told_to("phone", 0, true, 0).await, ["transfer"]);
        let phone = rig.play(&member, "phone", 1, None).await.unwrap();
        meter(&phone, 48_000, started + 2).await;
        told_to("phone", 1, false, seq).await;
        assert_eq!(rig.holders(MEMBER).await, ["phone", "tablet"]);
        rig.later(MEMBER, 1).await;
        let body = json!({"from": "laptop", "local": false, "solo": "wait"});
        assert_eq!(rig.send(&member, "/v1/me/devices/laptop/handoff", body).await.0, 200);
        assert_eq!(told_to("tablet", 2, false, 0).await, ["pause"], "it began first");
        assert_eq!(told_to("phone", 1, false, 0).await, [""; 0]);
        assert!(rig.reads(&member, "phone", 1, &phone).await);

        // Back to one: what plays goes on to its end, and the next start leaves one lease.
        owner_sets(1).await;
        rig.later(MEMBER, 5).await;
        let resumed = rig.play(&member, "phone", 1, Some(&phone)).await.unwrap();
        assert_eq!(resumed, phone);
        meter(&resumed, 144_000, started + 3).await;
        // The transfer keeps both plays. Resume grows the phone's one second to three.
        let history = rig.store.history_list(MEMBER).await.unwrap();
        let plays: Vec<_> = history.iter().map(|row| (&row.play_id, &row.track_id, row.stream_seconds)).collect();
        assert_eq!(plays, [(&phone, &song(1), 3), (&laptop, &song(1), 2)]);
        let total: i64 = rig.db.query_one(
            "SELECT sum(stream_seconds) FROM public.stream_play_ledger WHERE user_id = $1", &[&MEMBER],
        ).await.unwrap().get(0);
        assert_eq!(total, 5);
        assert_eq!(rig.holders(MEMBER).await, ["phone", "tablet"]);
        let next = json!({"track_id": song(3), "session_id": "phone", "request_id": uuid(), "auto_advance": true});
        assert_eq!(rig.send(&member, "/v1/plays", next).await.0, 404, "no next song over the limit");
        rig.play(&member, "laptop", 3, None).await.unwrap();
        assert_eq!(rig.holders(MEMBER).await, ["laptop"]);
    }

    /// The owner lowers a limit while as many play as it allowed. What plays goes on, and the next song on any of them,
    /// picked or not, waits until few enough others sound.
    #[tokio::test]
    async fn a_lowered_limit_holds_at_the_next_start_of_a_device_that_plays() {
        let rig = rig().await;
        let member = rig.browser(MEMBER).await;
        let owner_sets = async |streams: i32| {
            let sql = "UPDATE public.plans SET max_concurrent_streams = $1 WHERE id = 'plus'";
            assert_eq!(rig.db.execute(sql, &[&streams]).await.unwrap(), 1);
        };
        let told_to = async |tab, n, paused, seen| {
            rig.told_to(MEMBER, &member, tab, n, paused, seen).await
        };
        let next = async |tab: &str, n: usize, auto_advance: bool| {
            let mut body = json!({"track_id": song(n), "session_id": tab, "request_id": uuid()});
            if auto_advance {
                body["auto_advance"] = true.into();
            }
            rig.send(&member, "/v1/plays", body).await.0
        };
        owner_sets(3).await;
        let mut plays = Vec::new();
        for (n, tab) in ["phone", "laptop", "tablet"].into_iter().enumerate() {
            plays.push((tab, n, rig.play(&member, tab, n, None).await.unwrap()));
            rig.sync(&member, tab, Some(n), false, 0).await;
            rig.later(MEMBER, 1).await;
        }
        assert_eq!(next("phone", 0, true).await, 200, "below the limit nothing waits");
        plays[0].2 = rig.play(&member, "phone", 0, None).await.unwrap();

        for streams in [2, 1] {
            owner_sets(streams).await;
            let playing = usize::try_from(streams).unwrap() + 1;
            let plays_on = &plays[3 - playing..];
            for (tab, n, play) in plays_on {
                assert_eq!(rig.play(&member, tab, *n, Some(play)).await.as_ref(), Some(play));
                assert!(rig.reads(&member, tab, *n, play).await, "{tab} plays on");
                for auto_advance in [true, false] {
                    assert_eq!(next(tab, 3, auto_advance).await, 404, "{tab} at {streams}");
                }
            }
            assert_eq!(rig.holders(MEMBER).await.len(), playing);
            // The one that makes room does so by itself here. The others are then as many as the limit.
            let (stops, n, _) = plays_on[0];
            if streams == 2 {
                told_to(stops, n, true, 0).await;
                assert_eq!(next("tablet", 2, true).await, 200);
                plays[2].2 = rig.play(&member, "tablet", 2, None).await.unwrap();
            }
        }

        // A song picked on the tablet asks for its turn. The tablet plays on, and starts it once the laptop is silent.
        rig.later(MEMBER, 1).await;
        rig.sync(&member, "tablet", Some(2), false, 0).await;
        let body = json!({"from": "tablet", "local": true, "solo": "wait"});
        let (status, asked) = rig.send(&member, "/v1/me/devices/tablet/handoff", body).await;
        assert_eq!(status, 200, "{asked}");
        let seq = asked["seq"].as_i64().unwrap();
        rig.later(MEMBER, 1).await;
        assert_eq!(told_to("tablet", 2, false, 0).await, [""; 0]);
        assert_eq!(told_to("laptop", 1, false, 0).await, ["pause"]);
        assert_eq!(told_to("tablet", 2, false, 0).await, [""; 0]);
        assert_eq!(next("tablet", 3, false).await, 404, "the laptop still sounds");
        let (tab, n, play) = &plays[2];
        assert!(rig.reads(&member, tab, *n, play).await);
        told_to("laptop", 1, true, seq).await;
        assert_eq!(told_to("tablet", 2, false, 0).await, ["play"]);
        assert_eq!(next("tablet", 3, false).await, 200);
        assert_eq!(rig.holders(MEMBER).await, ["tablet"]);
        let (tab, n, play) = &plays[1];
        assert_eq!(rig.play(&member, tab, *n, Some(play)).await, None, "its place is gone");
        assert_eq!(next("tablet", 2, true).await, 200);
    }

    /// The owner lowers a limit after a device was told that it may start, and before it does. The start follows the new
    /// limit: it is refused while too many others play, they play on, and the device gets its turn once they are silent.
    #[tokio::test]
    async fn a_limit_lowered_before_a_start_counts_for_that_start() {
        let rig = rig().await;
        let member = rig.browser(MEMBER).await;
        let owner_sets = async |streams: usize| {
            let sql = "UPDATE public.plans SET max_concurrent_streams = $1 WHERE id = 'plus'";
            let streams = i32::try_from(streams).unwrap();
            assert_eq!(rig.db.execute(sql, &[&streams]).await.unwrap(), 1);
        };
        let told_to = async |tab, n, paused, seen| {
            rig.told_to(MEMBER, &member, tab, n, paused, seen).await
        };
        let starts = async |tab: &str, n: usize, extra: Value| {
            let mut body = json!({"track_id": song(n), "session_id": tab});
            for (name, value) in extra.as_object().unwrap() {
                body[name] = value.clone();
            }
            rig.send(&member, "/v1/plays", body).await.0
        };
        let resets = async || {
            for table in ["member_handoffs", "member_devices", "device_commands", "playback_leases", "playback_lease_slots"] {
                let sql = format!("DELETE FROM public.{table} WHERE user_id = $1");
                rig.db.execute(&sql, &[&MEMBER]).await.unwrap();
            }
        };
        let tabs = ["phone", "laptop", "tablet"];

        // A turn. It waited for one device, and with the new limit it has to wait for the next one as well.
        for (streams, before_delivery) in [(2, true), (2, false), (3, true), (3, false)] {
            resets().await;
            owner_sets(streams).await;
            let mut plays = Vec::new();
            for (n, tab) in tabs[..streams].iter().enumerate() {
                plays.push(rig.play(&member, tab, n, None).await.unwrap());
                rig.sync(&member, tab, Some(n), false, 0).await;
                rig.later(MEMBER, 2).await;
            }
            let seq = rig.ask(MEMBER, &member, "tv", "tv", 3).await;
            assert_eq!(told_to("phone", 0, false, 0).await, ["pause"]);
            told_to("phone", 0, true, seq).await;
            if before_delivery {
                owner_sets(streams - 1).await;
            }
            assert_eq!(told_to("tv", 3, true, 0).await, ["play"]);
            owner_sets(streams - 1).await;
            assert_eq!(starts("tv", 3, json!({})).await, 404, "{streams} {before_delivery}");
            for n in 1..streams {
                assert_eq!(told_to(tabs[n], n, false, 0).await, [""; 0], "nobody else was asked");
                assert_eq!(rig.play(&member, tabs[n], n, Some(&plays[n])).await.as_ref(), Some(&plays[n]));
                assert!(rig.reads(&member, tabs[n], n, &plays[n]).await, "{} plays on", tabs[n]);
            }

            let seq = rig.ask(MEMBER, &member, "tv", "tv", 3).await;
            assert_eq!(told_to("laptop", 1, false, 0).await, ["pause"]);
            told_to("phone", 0, true, seq).await;
            assert_eq!(told_to("tv", 3, true, 0).await, [""; 0]);
            told_to("laptop", 1, true, seq).await;
            assert_eq!(told_to("tv", 3, true, 0).await, ["play"]);
            assert_eq!(starts("tv", 3, json!({})).await, 200);
            let mut left: Vec<&str> = tabs[2..streams].to_vec();
            left.push("tv");
            assert_eq!(rig.holders(MEMBER).await, left);
            told_to("tv", 3, false, seq).await;
        }

        // Room beside the others, for a new song and for one that was paused.
        resets().await;
        owner_sets(2).await;
        rig.play(&member, "tv", 3, None).await.unwrap();
        rig.sync(&member, "tv", Some(3), false, 0).await;
        let paused = rig.play(&member, "phone", 0, None).await.unwrap();
        rig.later(MEMBER, 5).await;
        told_to("phone", 0, true, 0).await;
        for extra in [json!({}), json!({"play_id": paused})] {
            assert_eq!(starts("phone", 0, json!({"check": true})).await, 200);
            owner_sets(1).await;
            let mut asked = extra.clone();
            asked["beside"] = true.into();
            assert_eq!(starts("phone", 0, asked.clone()).await, 404, "{asked}");
            assert_eq!(rig.holders(MEMBER).await, ["phone", "tv"], "nobody lost a place");
            owner_sets(2).await;
        }
        assert_eq!(starts("phone", 0, json!({"play_id": paused, "beside": true})).await, 200);
        assert_eq!(starts("phone", 1, json!({"beside": true})).await, 200);
        assert_eq!(rig.holders(MEMBER).await, ["phone", "tv"]);
    }

    /// The admin page's own route, with the owner's session, and no deploy in between.
    #[tokio::test]
    async fn the_owner_changes_a_plan_and_the_next_start_counts_it() {
        let rig = rig().await;
        rig.db
            .execute("DELETE FROM public.audit_log WHERE user_id = $1", &[&OWNER])
            .await
            .unwrap();
        let (member, owner) = (rig.browser(MEMBER).await, rig.browser(OWNER).await);
        let sets = async |who: Option<&Browser>, key: Option<&str>, streams: i32, expected: i32| {
            let body = json!({"max_concurrent_streams": streams, "expected": expected});
            let cookie = who.map(|who| who.cookie.as_str());
            let request = request("PUT", "/v1/admin/plan-streams/plus", cookie, key, body);
            let ctx = rig.ctx();
            let mut headers = HashMap::new();
            if who.is_some() {
                headers.insert(PAGE_HEADER.into(), "1".into());
            }
            heap_future(|| handle_with_transport_headers(&ctx, request, &headers)).await.status
        };
        let limit = async || -> i32 {
            let sql = "SELECT max_concurrent_streams FROM public.plans WHERE id = 'plus'";
            rig.db.query_one(sql, &[]).await.unwrap().get(0)
        };
        let room = async |tab: &str, n: usize| {
            let body = json!({"track_id": song(n), "session_id": tab, "check": true});
            let (status, reply) = rig.send(&member, "/v1/plays", body).await;
            assert_eq!(status, 200, "{reply}");
            reply["room"].as_bool().unwrap()
        };
        let phone = rig.play(&member, "phone", 0, None).await.unwrap();
        rig.sync(&member, "phone", Some(0), false, 0).await;
        assert!(!room("tablet", 1).await);

        // The member, the bot's key and nobody at all are told that there is no such route.
        assert_eq!(sets(Some(&member), None, 2, 1).await, 404);
        assert_eq!(sets(None, Some(&rig.bot_key), 2, 1).await, 404);
        assert_eq!(sets(None, None, 2, 1).await, 404);
        assert_eq!(limit().await, 1);

        assert_eq!(sets(Some(&owner), None, 2, 1).await, 200);
        assert_eq!(sets(Some(&owner), None, 3, 1).await, 409, "a second page that still shows 1");
        assert_eq!(limit().await, 2);
        assert!(room("tablet", 1).await);
        let tablet = rig.play(&member, "tablet", 1, None).await.unwrap();
        rig.sync(&member, "tablet", Some(1), false, 0).await;
        assert_eq!(rig.holders(MEMBER).await, ["phone", "tablet"]);
        assert_eq!(rig.play(&member, "laptop", 2, None).await, None);

        // Lowered again: both play on, and nobody else has a place.
        assert_eq!(sets(Some(&owner), None, 1, 2).await, 200);
        assert!(rig.reads(&member, "phone", 0, &phone).await);
        assert!(rig.reads(&member, "tablet", 1, &tablet).await);
        assert!(!room("laptop", 2).await);

        // The service account's limit is its own row, which no plan edit touches.
        let sql = "SELECT max_concurrent_streams FROM public.service_accounts WHERE user_id = $1";
        assert_eq!(rig.db.query_one(sql, &[&BOT]).await.unwrap().get::<_, i32>(0), 3);
        for (n, guild) in ["guild-1", "guild-2", "guild-3"].into_iter().enumerate() {
            assert_eq!(rig.guild(guild, n).await.0, 200, "{guild}");
        }

        let audited: Vec<String> = rig
            .db
            .query(
                "SELECT details->>'old' || '>' || (details->>'new') FROM public.audit_log
                 WHERE user_id = $1 AND action = $2 ORDER BY id",
                &[&OWNER, &crate::plan_streams::CHANGED_AUDIT_ACTION],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(audited, ["1>2", "2>1"]);
    }

    /// Every plan as it is today.
    #[tokio::test]
    async fn one_stream_moves_only_once_the_other_device_is_silent() {
        let rig = rig().await;
        let member = rig.browser(MEMBER).await;
        let told_to = async |tab, n, paused, seen| {
            rig.told_to(MEMBER, &member, tab, n, paused, seen).await
        };
        let phone = rig.play(&member, "phone", 0, None).await.unwrap();
        rig.sync(&member, "phone", Some(0), false, 0).await;
        rig.later(MEMBER, 20).await;

        // The laptop picks a song.
        rig.sync(&member, "phone", Some(0), false, 0).await;
        let seq = rig.ask(MEMBER, &member, "laptop", "laptop", 1).await;
        assert_eq!(told_to("laptop", 1, true, 0).await, [""; 0]);
        assert_eq!(told_to("phone", 0, false, 0).await, ["pause"]);
        assert_eq!(told_to("laptop", 1, true, 0).await, [""; 0]);
        told_to("phone", 0, true, seq).await;
        assert_eq!(told_to("laptop", 1, true, 0).await.len(), 1);
        let laptop = rig.play(&member, "laptop", 1, None).await.unwrap();
        assert_eq!(rig.holders(MEMBER).await, ["laptop"]);
        assert_eq!(rig.play(&member, "phone", 0, Some(&phone)).await, None);
        assert!(!rig.reads(&member, "phone", 0, &phone).await);
        assert_eq!(told_to("laptop", 1, false, seq).await, [""; 0]);

        // Back on the phone, Play.
        rig.later(MEMBER, 20).await;
        rig.sync(&member, "laptop", Some(1), false, seq).await;
        let seq = rig.ask(MEMBER, &member, "phone", "phone", 0).await;
        assert_eq!(told_to("phone", 0, true, 0).await, [""; 0]);
        assert_eq!(told_to("laptop", 1, false, 0).await, ["pause"]);
        told_to("laptop", 1, true, seq).await;
        assert_eq!(told_to("phone", 0, true, 0).await.len(), 1);
        rig.play(&member, "phone", 0, None).await.unwrap();
        assert_eq!(rig.holders(MEMBER).await, ["phone"]);
        assert!(!rig.reads(&member, "laptop", 1, &laptop).await);
        told_to("phone", 0, false, seq).await;

        // The phone plays on alone and out of reach. A pick waits, however long it takes.
        rig.db
            .execute("DELETE FROM public.member_devices WHERE user_id = $1 AND device_id = 'laptop'", &[&MEMBER])
            .await
            .unwrap();
        told_to("phone", 0, false, 0).await;
        rig.unheard(MEMBER, "phone", 60).await;
        for _ in 0..3 {
            rig.ask(MEMBER, &member, "laptop", "laptop", 1).await;
            rig.unheard(MEMBER, "phone", 3600).await;
            let waits = rig.sync(&member, "laptop", Some(1), true, 0).await;
            assert_eq!((told(&waits), &waits["solo"]["device_id"]), (vec![], &json!("phone")));
            assert_eq!(rig.holders(MEMBER).await, ["phone"]);
            rig.later(MEMBER, 31).await;
        }
        // It is back, hears of the pick and stops. Then the laptop starts.
        let seq = rig.ask(MEMBER, &member, "laptop", "laptop", 1).await;
        assert_eq!(told_to("phone", 0, false, 0).await, ["pause"]);
        assert_eq!(told_to("laptop", 1, true, 0).await, [""; 0]);
        told_to("phone", 0, true, seq).await;
        assert_eq!(told_to("laptop", 1, true, 0).await.len(), 1);
        rig.play(&member, "laptop", 1, None).await.unwrap();
        assert_eq!(rig.holders(MEMBER).await, ["laptop"]);
    }

    /// A device out of reach may still play. It keeps one place, and nobody waits for it while another is free.
    #[tokio::test]
    async fn a_device_out_of_reach_keeps_its_place_on_a_plan_with_two() {
        let rig = rig().await;
        let member = rig.browser(MEMBER).await;
        rig.db
            .execute("UPDATE public.plans SET max_concurrent_streams = 2 WHERE id = 'plus'", &[])
            .await
            .unwrap();
        let told_to = async |tab, n, paused, seen| {
            rig.told_to(MEMBER, &member, tab, n, paused, seen).await
        };
        rig.play(&member, "phone", 0, None).await.unwrap();
        rig.sync(&member, "phone", Some(0), false, 0).await;
        rig.unheard(MEMBER, "phone", 600).await;
        rig.later(MEMBER, 100).await;
        let laptop = rig.play(&member, "laptop", 1, None).await.unwrap();
        let alone = rig.sync(&member, "laptop", Some(1), false, 0).await;
        assert_eq!(alone["solo"], Value::Null, "{alone}");
        assert_eq!(rig.play(&member, "tablet", 2, None).await, None);

        // Of the two only the laptop can be asked.
        let seq = rig.ask(MEMBER, &member, "tablet", "tablet", 2).await;
        assert_eq!(told_to("laptop", 1, false, 0).await, ["pause"]);
        assert_eq!(told_to("tablet", 2, true, 0).await, [""; 0]);
        told_to("laptop", 1, true, seq).await;
        assert_eq!(told_to("tablet", 2, true, 0).await.len(), 1);
        rig.play(&member, "tablet", 2, None).await.unwrap();
        assert!(!rig.reads(&member, "laptop", 1, &laptop).await);

        // The phone is back, and both play on.
        assert_eq!(told_to("phone", 0, false, 0).await, [""; 0]);
        assert_eq!(told_to("tablet", 2, false, seq).await, [""; 0]);
        assert_eq!(rig.holders(MEMBER).await, ["phone", "tablet"]);
    }

    /// A page that is reloaded or closed leaves its place at once: its next visit is another session and cannot take it back.
    #[tokio::test]
    async fn a_page_that_signs_off_leaves_its_place_on_a_plan_with_two() {
        let rig = rig().await;
        let member = rig.browser(MEMBER).await;
        rig.db
            .execute("UPDATE public.plans SET max_concurrent_streams = 2 WHERE id = 'plus'", &[])
            .await
            .unwrap();
        let signs_off = async |tab: &str, body: Value| {
            let path = format!("/v1/me/devices/{tab}");
            let request = request("DELETE", &path, Some(&member.cookie), None, body);
            let headers = HashMap::from([
                (PAGE_HEADER.into(), "1".into()),
                (SESSION_BINDING_HEADER.to_owned(), member.binding.clone()),
            ]);
            let ctx = rig.ctx();
            let reply = heap_future(|| handle_with_transport_headers(&ctx, request, &headers)).await;
            assert_eq!(reply.status, 204, "{}", reply.body);
        };
        let room = async || {
            let body = json!({"track_id": song(2), "session_id": "reloaded", "check": true});
            rig.send(&member, "/v1/plays", body).await.1["room"].as_bool().unwrap()
        };

        // Whichever of the two leaves, the other one plays on beside the page that is there again.
        for (leaves, stays, said) in [("laptop", "phone", json!({"visit": 0})), ("phone", "laptop", Value::Null)] {
            let mut plays = HashMap::new();
            for (n, tab) in ["laptop", "phone"].into_iter().enumerate() {
                plays.insert(tab, (n, rig.play(&member, tab, n, None).await.unwrap()));
                rig.sync(&member, tab, Some(n), false, 0).await;
                rig.later(MEMBER, 2).await;
            }
            assert!(!room().await, "both places are taken");
            signs_off(leaves, said).await;
            assert!(room().await);
            rig.play(&member, "reloaded", 2, None).await.unwrap();
            rig.sync(&member, "reloaded", Some(2), false, 0).await;
            assert_eq!(rig.holders(MEMBER).await, [stays, "reloaded"]);
            let (n, play) = &plays[stays];
            assert_eq!(rig.told_to(MEMBER, &member, stays, *n, false, 0).await, [""; 0]);
            assert!(rig.reads(&member, stays, *n, play).await);
            for tab in ["reloaded", stays] {
                signs_off(tab, Value::Null).await;
            }
        }

        // The browser brings a page back. It goes on with its play, and a sign-off that lands only then frees nothing.
        let laptop = rig.play(&member, "laptop", 0, None).await.unwrap();
        rig.sync(&member, "laptop", Some(0), false, 0).await;
        signs_off("laptop", json!({"visit": 0})).await;
        assert_eq!(rig.play(&member, "laptop", 0, Some(&laptop)).await.as_ref(), Some(&laptop));
        assert!(rig.reads(&member, "laptop", 0, &laptop).await);
        let back = json!({
            "device_id": "laptop", "label": "laptop", "kind": "phone", "coordinated": true, "queue_version": 5,
            "accepted": 0, "heard": 0, "visit": 1,
            "state": {"track_id": song(0), "position_ms": 1000, "paused": false, "volume": 70},
        });
        assert_eq!(rig.send(&member, "/v1/me/devices/sync", back).await.0, 200);
        rig.play(&member, "phone", 1, None).await.unwrap();
        signs_off("laptop", json!({"visit": 0})).await;
        assert!(!room().await, "it had signed off from the visit before");
        signs_off("laptop", json!({"visit": 1})).await;
        assert!(room().await);

        // The phone has not even synced yet.
        rig.play(&member, "laptop", 0, None).await.unwrap();
        assert!(!room().await);
        signs_off("phone", json!({"visit": 0})).await;
        assert!(room().await);
    }

    #[tokio::test]
    async fn two_starts_for_the_last_free_place_leave_one_waiting() {
        let rig = rig().await;
        let member = rig.browser(MEMBER).await;
        rig.db
            .execute("UPDATE public.plans SET max_concurrent_streams = 2 WHERE id = 'plus'", &[])
            .await
            .unwrap();
        rig.play(&member, "phone", 0, None).await.unwrap();
        for round in 0..5 {
            rig.later(MEMBER, 5).await;
            let (a, b) = (format!("a{round}"), format!("b{round}"));
            let (one, other) = futures_util::future::join(
                rig.play(&member, &a, 1, None),
                rig.play(&member, &b, 2, None),
            )
            .await;
            assert_eq!([&one, &other].iter().filter(|play| play.is_some()).count(), 1);
            let winner = if one.is_some() { a } else { b };
            assert_eq!(rig.holders(MEMBER).await, [winner.as_str(), "phone"]);
            rig.db
                .execute("UPDATE public.playback_lease_slots SET expires_at = 1 WHERE user_id = $1", &[&MEMBER])
                .await
                .unwrap();
            rig.db
                .execute("UPDATE public.playback_leases SET expires_at = 1 WHERE user_id = $1 AND session_id <> 'phone'", &[&MEMBER])
                .await
                .unwrap();
        }
    }

    /// Every voice channel is a session of its own, up to the service account's limit. Devices play no part.
    #[tokio::test]
    async fn a_service_account_plays_in_each_channel_whatever_the_devices_do() {
        let rig = rig().await;
        let (member, bot) = (rig.browser(MEMBER).await, rig.browser(BOT).await);
        let mut grants = Vec::new();
        for (n, session) in ["guild-1", "guild-2", "guild-3"].into_iter().enumerate() {
            let (status, reply) = rig.guild(session, n).await;
            assert_eq!(status, 200, "{reply}");
            grants.push(reply["grant"].clone());
        }
        let (status, refused) = rig.guild("guild-4", 3).await;
        assert_eq!(status, 429, "{refused}");

        // Playback moves between devices, of a member and of the service account itself.
        for (user, who) in [(MEMBER, &member), (BOT, &bot)] {
            rig.sync(who, "phone", Some(0), false, 0).await;
            rig.sync(who, "laptop", None, true, 0).await;
            let ask = json!({"from": "phone", "local": false, "solo": "wait"});
            let (status, asked) = rig.send(who, "/v1/me/devices/laptop/handoff", ask).await;
            assert_eq!(status, 200, "{asked}");
            rig.later(user, 1).await;
            assert_eq!(told(&rig.sync(who, "phone", Some(0), false, 0).await), ["pause"]);
            rig.later(user, 1).await;
            rig.sync(who, "phone", Some(0), true, asked["seq"].as_i64().unwrap()).await;
            rig.later(user, 1).await;
            assert_eq!(told(&rig.sync(who, "laptop", None, true, 0).await), ["transfer"]);
            for grant in &grants {
                assert!(rig.streams(grant).await);
            }
        }
        rig.play(&member, "laptop", 0, None).await.unwrap();
        assert_eq!(rig.play(&bot, "laptop", 0, None).await, None, "its places are taken");
        assert_eq!(rig.holders(BOT).await, ["guild-1", "guild-2", "guild-3"]);

        // The next song in a channel replaces that channel's play only.
        let (status, next) = rig.guild("guild-2", 3).await;
        assert_eq!(status, 200, "{next}");
        assert!(!rig.streams(&grants[1]).await);
        grants[1] = next["grant"].clone();

        // The owner allows a fourth. Two channels ask for it at once.
        rig.db
            .execute("UPDATE public.service_accounts SET max_concurrent_streams = 4 WHERE user_id = $1", &[&BOT])
            .await
            .unwrap();
        let (one, other) =
            futures_util::future::join(rig.guild("guild-4", 3), rig.guild("guild-5", 0)).await;
        let mut both = [one.0, other.0];
        both.sort_unstable();
        assert_eq!(both, [200, 429]);
        for grant in &grants {
            assert!(rig.streams(grant).await);
        }
        assert_eq!(rig.holders(BOT).await.len(), 4);

        // Lowered again, every channel plays its song to the end, and none starts another one beside so many.
        rig.db
            .execute("UPDATE public.service_accounts SET max_concurrent_streams = 3 WHERE user_id = $1", &[&BOT])
            .await
            .unwrap();
        for session in ["guild-1", "guild-2", "guild-3"] {
            assert_eq!(rig.guild(session, 0).await.0, 429);
        }
        for grant in &grants {
            assert!(rig.streams(grant).await);
        }
    }

    #[tokio::test]
    async fn logout_forgets_an_away_device_even_after_lease_takeover() {
        let rig = rig().await;
        let a = rig.browser(MEMBER).await;
        rig.play(&a, "laptop", 0, None).await.unwrap();
        rig.sync(&a, "laptop", Some(0), false, 0).await;
        rig.unheard(MEMBER, "laptop", 60).await;
        let b = rig.browser(MEMBER).await;
        rig.sync(&b, "phone", Some(1), true, 0).await;
        let (_, reply) = rig.send(&b, "/v1/me/devices/phone/handoff", json!({"from":"phone","local":true})).await;
        assert_eq!(reply["seq"], 1);
        assert_eq!(rig.told_to(MEMBER, &b, "phone", 1, true, 0).await, ["play"]);
        rig.play(&b, "phone", 1, None).await.unwrap();
        assert_eq!(rig.holders(MEMBER).await, ["phone"]);
        let away = async || rig.db.query(
            "SELECT device_id FROM public.member_away WHERE user_id = $1", &[&MEMBER],
        ).await.unwrap();
        assert_eq!(away().await.len(), 1);
        assert_eq!(rig.send(&a, "/v1/session/logout", json!({})).await.0, 200);
        assert!(away().await.is_empty());
        assert_eq!(rig.holders(MEMBER).await, ["phone"]);
        assert_eq!(rig.send(&b, "/v1/session/logout", json!({})).await.0, 200);
        let c = rig.browser(MEMBER).await;
        let seq = rig.ask(MEMBER, &c, "tablet", "tablet", 2).await;
        assert_eq!(rig.told_to(MEMBER, &c, "tablet", 2, true, seq - 1).await, ["play"]);
    }

    #[tokio::test]
    async fn member_devices_logout_waits_for_a_concurrent_move_to_away() {
        use crate::member_devices::UPSERT_SQL;
        use crate::postgres::{PgClient, PgConnect, PgQuery};
        use crate::worker_entry::remove_device_session_on;
        use std::time::Duration;
        use tokio_postgres::types::Type;

        let mover = connect_search().await.unwrap();
        accounts(&mover).await;
        mover.execute(
            "INSERT INTO public.member_devices
              (user_id, device_id, label, kind, seen_at, solo, paused, account_session)
             VALUES ($1, 'laptop', 'Laptop', 'desktop', now() - interval '60 seconds', true, false, 'departing')",
            &[&MEMBER],
        ).await.unwrap();

        let logout = connect_search().await.unwrap();
        let logout_pid: i32 = logout.query_one("SELECT pg_backend_pid()", &[]).await.unwrap().get(0);
        let mut mover = PgClient::new(mover);
        let moving = mover.read_committed().await.unwrap();
        let written = moving.query_typed_one(
            UPSERT_SQL,
            &[
                (&MEMBER, Type::TEXT),
                (&"phone", Type::TEXT),
                (&"Phone", Type::TEXT),
                (&"phone", Type::TEXT),
                (&false, Type::BOOL),
                (&None::<String>, Type::TEXT),
                (&None::<i32>, Type::INT4),
                (&true, Type::BOOL),
                (&100_i16, Type::INT2),
                (&false, Type::BOOL),
                (&Vec::<String>::new(), Type::TEXT_ARRAY),
                (&None::<String>, Type::TEXT),
                (&1_i64, Type::INT8),
                (&false, Type::BOOL),
                (&"remaining", Type::TEXT),
            ],
        ).await.unwrap();
        assert_eq!(written.get::<_, i64>("written"), 1);

        let away = "SELECT EXISTS (SELECT 1 FROM public.member_away WHERE user_id = $1 AND device_id = 'laptop')";
        assert!(moving.query_typed_one(away, &[(&MEMBER, Type::TEXT)]).await.unwrap().get::<_, bool>(0));
        let cleanup = tokio::spawn(async move {
            remove_device_session_on(&mut PgClient::new(logout), MEMBER, Some("departing")).await
        });
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let blocked: bool = moving.query_typed_one(
                    "SELECT pg_backend_pid() = ANY(pg_blocking_pids($1))",
                    &[(&logout_pid, Type::INT4)],
                ).await.unwrap().get(0);
                if blocked || cleanup.is_finished() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }).await.expect("logout should reach the in-progress move");
        moving.commit().await.unwrap();
        cleanup.await.unwrap().unwrap();

        assert!(!mover.query_typed_one(away, &[(&MEMBER, Type::TEXT)]).await.unwrap().get::<_, bool>(0),
            "logout must clear the device that moved to away");
    }

    /// Signing out revokes the browser's auth session before its page can send DELETE, so logout and revoke-all
    /// clear the matching browser devices, away entries, and lease places server-side without touching other sessions
    /// or service-account streams.
    #[tokio::test]
    async fn a_session_that_signs_out_leaves_its_devices_and_places() {
        let rig = rig().await;
        let devices = async || -> Vec<String> {
            rig.db
                .query(
                    "SELECT device_id FROM public.member_devices WHERE user_id = $1 ORDER BY 1",
                    &[&MEMBER],
                )
                .await
                .unwrap()
                .iter()
                .map(|row| row.get(0))
                .collect()
        };
        let away = async || -> Vec<String> {
            rig.db
                .query(
                    "SELECT device_id FROM public.member_away WHERE user_id = $1 ORDER BY 1",
                    &[&MEMBER],
                )
                .await
                .unwrap()
                .iter()
                .map(|row| row.get(0))
                .collect()
        };
        let logout = async |who: &Browser| {
            let (status, reply) = rig.send(who, "/v1/session/logout", json!({})).await;
            assert_eq!(status, 200, "{reply}");
        };
        let room = async |who: &Browser, tab: &str, n: usize| {
            let body = json!({"track_id": song(n), "session_id": tab, "check": true});
            rig.send(who, "/v1/plays", body).await.1["room"]
                .as_bool()
                .unwrap()
        };

        // Limit 1: logging out clears laptop's device row, away row, and lease place so the next sign-in plays at once.
        let first = rig.browser(MEMBER).await;
        rig.play(&first, "laptop", 0, None).await.unwrap();
        rig.sync(&first, "laptop", Some(0), false, 0).await;
        assert_eq!(devices().await, ["laptop"]);
        logout(&first).await;
        assert_eq!(devices().await, Vec::<String>::new());
        assert_eq!(away().await, Vec::<String>::new());
        let second = rig.browser(MEMBER).await;
        assert_eq!(
            rig.send(
                &second,
                "/v1/plays",
                json!({"track_id": song(1), "session_id": "laptop-2", "check": true})
            )
            .await
            .0,
            200
        );
        let next = rig.play(&second, "laptop-2", 1, None).await.unwrap();
        assert!(rig.reads(&second, "laptop-2", 1, &next).await);
        logout(&second).await;

        // Limit 2: logging out session A frees laptop only; session B's phone keeps its row and stream.
        rig.db
            .execute(
                "UPDATE public.plans SET max_concurrent_streams = 2 WHERE id = 'plus'",
                &[],
            )
            .await
            .unwrap();
        let a = rig.browser(MEMBER).await;
        let b = rig.browser(MEMBER).await;
        let c = rig.browser(MEMBER).await;
        rig.play(&a, "laptop", 0, None).await.unwrap();
        rig.sync(&a, "laptop", Some(0), false, 0).await;
        rig.later(MEMBER, 1).await;
        let phone = rig.play(&b, "phone", 1, None).await.unwrap();
        rig.sync(&b, "phone", Some(1), false, 0).await;
        assert!(!room(&c, "tablet", 2).await, "both places are taken");
        logout(&a).await;
        assert_eq!(devices().await, ["phone"]);
        assert!(rig.reads(&b, "phone", 1, &phone).await);
        assert!(
            room(&c, "tablet", 2).await,
            "laptop's logout frees its place"
        );
        let tablet = rig.play(&c, "tablet", 2, None).await.unwrap();
        rig.sync(&c, "tablet", Some(2), false, 0).await;
        assert!(rig.reads(&b, "phone", 1, &phone).await);
        assert!(rig.reads(&c, "tablet", 2, &tablet).await);

        // Revoke-all clears all browser devices, away rows, and browser lease places without touching service streams.
        let (bot_status, bot_reply) = rig.guild("guild-1", 0).await;
        assert_eq!(bot_status, 200, "{bot_reply}");
        let bot_grant = bot_reply["grant"].clone();
        rig.db
            .execute(
                "INSERT INTO public.member_away (user_id, device_id, label, kind, visit, seen_at)
                 VALUES ($1, 'old-away', 'old-away', 'desktop', 0, now())",
                &[&MEMBER],
            )
            .await
            .unwrap();
        let (status, reply) = rig.send(&c, "/v1/session/revoke-all", json!({})).await;
        assert_eq!(status, 200, "{reply}");
        assert_eq!(devices().await, Vec::<String>::new());
        assert_eq!(away().await, Vec::<String>::new());
        let d = rig.browser(MEMBER).await;
        assert!(room(&d, "fresh", 3).await);
        assert!(rig.streams(&bot_grant).await);
    }
}
