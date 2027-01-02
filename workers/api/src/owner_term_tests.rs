// What a member keeps and loses when their paid time or owner term is over (ADR 0004, "Payment gate").

mod owner_term {
    use super::*;
    use serde_json::Value;

    type Route = (&'static str, &'static str, &'static str);

    const JOB_A: &str = r#"{"kind":"track","target_id":"Job_A"}"#;
    const DISLIKE: &str = r#"{"kind":"track","target_id":"Job_A","signal":"dislike"}"#;
    const ARTIST: &str = "/v1/me/library/artist/bbbbbbbb-0000-4000-8000-000000000001";
    const SECOND: &str = "/v1/me/library/artist/bbbbbbbb-0000-4000-8000-000000000002";
    const SAVED: &str = r#"{"title":"Artist","subtitle":"","art_path":null}"#;

    // Every request here is valid, so only the missing payment can refuse it. Likes are taste rows, so
    // the taste routes list them too and can overwrite or remove one.
    const READS: [Route; 7] = [
        ("GET", "/v1/me/library", ""),
        ("GET", "/v1/me/likes", ""),
        ("GET", "/v1/me/taste", ""),
        ("GET", "/v1/me/taste/session", ""),
        ("GET", "/v1/me/history", ""),
        ("GET", "/v1/me/mixes", ""),
        ("GET", "/v1/me/daylist?utc_offset=0", ""),
    ];
    const WRITES: [Route; 9] = [
        ("PUT", SECOND, SAVED),
        ("DELETE", ARTIST, ""),
        ("PUT", "/v1/me/likes/track/Job_B", "{}"),
        ("DELETE", "/v1/me/likes/track/Job_A", ""),
        (
            "POST",
            "/v1/me/likes/import",
            r#"{"session_binding":"BINDING","items":[{"kind":"track","target_id":"Job_B"}]}"#,
        ),
        ("PUT", "/v1/me/taste", DISLIKE),
        ("DELETE", "/v1/me/taste", JOB_A),
        ("PUT", "/v1/me/taste/session", DISLIKE),
        ("DELETE", "/v1/me/taste/session", JOB_A),
    ];
    // The web app checks that a member is signed in with the first one.
    const STAYS_OPEN: [Route; 7] = [
        ("GET", "/v1/me/likes/session", ""),
        ("GET", "/v1/me/subscription", ""),
        ("GET", "/v1/me/usage", ""),
        ("GET", "/v1/me/settings", ""),
        ("PUT", "/v1/me/settings", r#"{"autoplay":false}"#),
        (
            "PUT",
            "/v1/me/private-session",
            r#"{"session_id":"tab-a","enabled":true}"#,
        ),
        ("POST", "/v1/plays/export", "{}"),
    ];

    fn request((method, path, body): Route, cookie: &str, binding: &str) -> Request {
        Request {
            method: method.into(),
            path: path.into(),
            cookie: Some(cookie.into()),
            origin: Some(ORIGIN.into()),
            authorization: None,
            stripe_signature: None,
            body: body.replace("BINDING", binding).into_bytes(),
        }
    }

    /// Mixes and the Daylist hold songs only with a listening cohort, as in production.
    #[test]
    fn a_cohort_closes_member_data_only_for_lapsed_members() {
        use crate::{listen_history as listens, mixes};

        let now = i64::try_from(NOW).unwrap();
        let mut h = owner_harness();
        h.config.private_listening = crate::private_listening::PrivateListening::parse(
            r#"{"owner_user_id":"someone-else","invite_ids":[1],"expires_at":1800000000}"#,
        );
        assert!(h.config.private_listening.is_some());
        h.store.browser_playback_armed.set(true);
        h.store.catalogue_library.borrow_mut().insert(
            String::new(),
            vec![
                unmatched_library_row("Job_A"),
                unmatched_library_row("Job_B"),
            ],
        );
        seed_daylist(&h, 1..=12);
        let mut candidates = mixes::Candidates::new(
            (1..=12)
                .map(|n| mixes::Listen {
                    mbid: recording(n),
                    plays: 5,
                    skips: 0,
                    last: NOW - 86_400,
                    recent: 5,
                })
                .collect(),
            Vec::new(),
            Vec::new(),
        );
        candidates.add_songs((1..=12).map(|n| mixes::Song {
            mbid: recording(n),
            title: format!("Song {n}"),
            ..Default::default()
        }));
        h.store.mix_candidates.replace(Some(candidates));

        let (ended, ended_id) = member_with_term(&h, "ended", Some(None));
        let (paying, paying_id) = member_with_term(&h, "paying", Some(Some(now)));
        seed_entitled(&h, &paying_id, "plus", 100);
        let (stranger, stranger_id) = member_with_term(&h, "stranger", None);
        let (run_out, run_out_id) = member_with_term(&h, "run-out", None);
        let admin = mint_cookie(&h, "admin@example.test", Some("admin"));
        let admin_id = block_on(h.store.user_by_email("admin@example.test"))
            .unwrap()
            .unwrap()
            .id;
        let term = h.store.owner_assignments.borrow()[&paying_id].clone();
        h.store
            .owner_assignments
            .borrow_mut()
            .insert(admin_id.clone(), term);
        let call = |route: Route, cookie: &str| {
            let binding = current_likes_binding(&h, cookie);
            let request = request(route, cookie, &binding);
            block_on(handle_with_session_binding(
                &h.ctx(),
                &request,
                Some(&binding),
            ))
        };
        for (id, cookie) in [
            (&ended_id, &ended),
            (&paying_id, &paying),
            (&stranger_id, &stranger),
            (&run_out_id, &run_out),
            (&admin_id, &admin),
        ] {
            for route in [
                ("PUT", ARTIST, SAVED),
                ("PUT", "/v1/me/likes/track/Job_A", "{}"),
            ] {
                let saved = call(route, cookie);
                assert_eq!(saved.status, 200, "{id} {}: {}", route.1, saved.body);
            }
            let window = crate::ledger::prepare_play_window(
                id,
                "Job_A",
                "play-1",
                100,
                Some(1000),
                Some(100_000),
                NOW,
            )
            .unwrap();
            block_on(h.store.record_play_window(&window)).unwrap();
            h.store.listen_rows.borrow_mut().push((
                id.clone(),
                listens::ListenRow {
                    playback_id: "00000000-0000-4000-8000-000000000001".into(),
                    track_id: "Job_A".into(),
                    event: listens::ListenEvent::Start,
                    recorded_at: now,
                },
            ));
        }
        let read_all = || {
            READS.map(|route| {
                let reply = call(route, &ended);
                (reply.status, reply.body)
            })
        };
        let set_end = |ends_at: Option<i64>| {
            h.store
                .owner_assignments
                .borrow_mut()
                .get_mut(&ended_id)
                .unwrap()
                .ends_at = ends_at;
        };
        let rows = || {
            (
                h.store.member_library.borrow().clone(),
                h.store.taste_rows.borrow().clone(),
                h.store.play_windows.borrow().clone(),
                h.store.listen_rows.borrow().clone(),
            )
        };

        let open = read_all();
        for ((_, path, _), (status, body)) in READS.iter().zip(&open) {
            assert_eq!(*status, 200, "{path}: {body}");
            let body: Value = serde_json::from_str(body).unwrap();
            let list = ["items", "mixes", "tracks"].map(|name| body[name].as_array());
            let list = list.into_iter().flatten().next().unwrap();
            assert!(!list.is_empty(), "{path}: {body}");
        }

        let mut wrong = Vec::new();
        for (what, routes) in [("reads", &READS[..]), ("writes", &WRITES[..])] {
            set_end(Some(now));
            let before = rows();
            for route in routes {
                let got = refusal(&call(*route, &ended));
                if got != contract_refusal("lapsed") {
                    wrong.push(format!("ended: {} {} answers {}", route.0, route.1, got.0));
                }
            }
            if rows() != before {
                wrong.push(format!("ended: refused {what} changed saved rows"));
            }
            for route in STAYS_OPEN {
                let status = call(route, &ended).status;
                if status != 200 {
                    wrong.push(format!("ended: {} {} answers {status}", route.0, route.1));
                }
            }
            set_end(None);
            if read_all() != open {
                wrong.push(format!("ended: after {what}, a new term shows other data"));
            }
        }
        h.store.ever_paid_users.borrow_mut().insert(run_out_id);
        for route in READS.into_iter().chain(WRITES) {
            let got = refusal(&call(route, &run_out));
            if got != contract_refusal("lapsed") {
                wrong.push(format!(
                    "run-out: {} {} answers {}",
                    route.0, route.1, got.0
                ));
            }
        }
        for (name, cookie) in [
            ("ended term, current payment", &paying),
            ("never had a plan, outside the cohort", &stranger),
            ("admin with an ended term", &admin),
        ] {
            for route in READS.into_iter().chain(WRITES) {
                let status = call(route, cookie).status;
                if status != 200 {
                    wrong.push(format!("{name}: {} {} answers {status}", route.0, route.1));
                }
            }
        }
        assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    }

    #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
    mod postgres {
        use super::*;
        use serde_json::json;
        use tokio_postgres::{config::Host, Client, Config, NoTls};

        const DATABASE: &str = "nntune_owner_term_ci";
        const PLAYLISTS: &str = "/v1/me/playlists";
        const HOUR: i64 = 3_600;
        const DAY: i64 = 24 * HOUR;

        /// The member's own subscription. Times are seconds from now.
        struct Own {
            status: &'static str,
            cancels: bool,
            paid_ends_in: Option<i64>,
            grace_ends_in: Option<i64>,
        }

        /// `Some(None)` is an open term. `Some(Some(n))` ends `n` seconds from now.
        type Term = Option<Option<i64>>;

        const NONE: Term = None;
        const OPEN: Term = Some(None);
        const ENDED: Term = Some(Some(-HOUR));
        const LAPSED: &str = "lapsed";
        const ACTIVE: &str = "active";

        struct Case {
            name: &'static str,
            term: Term,
            own: Option<Own>,
            /// What `/v1/me/subscription` answers: state, plan, status, billing status.
            answer: [Option<&'static str>; 4],
            closes: bool,
        }

        const fn keeps(
            name: &'static str,
            term: Term,
            own: Option<Own>,
            answer: [Option<&'static str>; 4],
        ) -> Case {
            Case {
                name,
                term,
                own,
                answer,
                closes: false,
            }
        }

        const fn closes(
            name: &'static str,
            term: Term,
            own: Option<Own>,
            answer: [Option<&'static str>; 4],
        ) -> Case {
            Case {
                closes: true,
                ..keeps(name, term, own, answer)
            }
        }

        /// A subscription Stripe still calls `active`.
        const fn stripe(cancels: bool, paid_ends_in: Option<i64>) -> Option<Own> {
            Some(Own {
                status: ACTIVE,
                cancels,
                paid_ends_in,
                grace_ends_in: None,
            })
        }

        const fn unpaid(
            status: &'static str,
            days: i64,
            grace_ends_in: Option<i64>,
        ) -> Option<Own> {
            Some(Own {
                status,
                cancels: false,
                paid_ends_in: Some(-days * DAY),
                grace_ends_in,
            })
        }

        const fn owner(
            state: &'static str,
            own: Option<&'static str>,
        ) -> [Option<&'static str>; 4] {
            [Some(state), Some("vip"), Some("assigned"), own]
        }

        const fn plus(state: &'static str, status: &'static str) -> [Option<&'static str>; 4] {
            [Some(state), Some("plus"), Some(status), None]
        }

        const PAID: Option<Own> = stripe(false, Some(2 * DAY));
        #[rustfmt::skip]
        const CASES: [Case; 30] = [
            keeps("open term", OPEN, None, owner(ACTIVE, None)),
            keeps("open term, own set to end, paid time over", OPEN, stripe(true, Some(-2 * DAY)), owner(ACTIVE, Some(ACTIVE))),
            keeps("open term, own renews, settlement over", OPEN, stripe(false, Some(-4 * HOUR)), owner(ACTIVE, Some(ACTIVE))),
            keeps("open term, own never paid", OPEN, stripe(false, None), owner(ACTIVE, Some(ACTIVE))),
            keeps("open term, own set to end, still paid", OPEN, stripe(true, Some(2 * DAY)), plus(ACTIVE, ACTIVE)),
            keeps("open term, own renews, in settlement", OPEN, stripe(false, Some(-HOUR)), plus(ACTIVE, ACTIVE)),
            keeps("open term, own past due", OPEN, unpaid("past_due", 1, None), owner(ACTIVE, Some("past_due"))),
            keeps("open term, own in grace", OPEN, unpaid("past_due", 1, Some(5 * DAY)), owner(ACTIVE, Some("past_due"))),
            closes("ended term", ENDED, None, owner(LAPSED, None)),
            keeps("admin, ended term", ENDED, None, owner(LAPSED, None)),
            closes("ended term, own set to end, paid time over", ENDED, stripe(true, Some(-2 * DAY)), owner(LAPSED, Some(ACTIVE))),
            closes("ended term, own renews, settlement over", ENDED, stripe(false, Some(-4 * HOUR)), owner(LAPSED, Some(ACTIVE))),
            closes("ended term, own never paid", ENDED, stripe(false, None), owner(LAPSED, Some(ACTIVE))),
            closes("ended term, own grace over", ENDED, unpaid("past_due", 8, Some(-DAY)), plus(LAPSED, "past_due")),
            closes("ended term, own unpaid", ENDED, unpaid("unpaid", 1, None), owner(LAPSED, Some("unpaid"))),
            keeps("ended term, still paid", ENDED, PAID, plus(ACTIVE, ACTIVE)),
            keeps("ended term, own renews, in settlement", ENDED, stripe(false, Some(-HOUR)), plus(ACTIVE, ACTIVE)),
            keeps("ended term, own in grace", ENDED, unpaid("past_due", 1, Some(5 * DAY)), plus(ACTIVE, "past_due")),
            keeps("no term, never paid", NONE, None, [Some("no_subscription"), None, None, None]),
            closes("no term, canceled long ago", NONE, unpaid("canceled", 90, None), [Some(LAPSED), None, None, None]),
            closes("no term, own set to end, paid time over", NONE, stripe(true, Some(-HOUR)), plus(LAPSED, ACTIVE)),
            closes("no term, own renews, settlement over", NONE, stripe(false, Some(-4 * HOUR)), plus(LAPSED, ACTIVE)),
            keeps("no term, own renews, in settlement", NONE, stripe(false, Some(-HOUR)), plus(ACTIVE, ACTIVE)),
            keeps("no term, own set to end, still paid", NONE, stripe(true, Some(2 * DAY)), plus(ACTIVE, ACTIVE)),
            keeps("no term, still paid", NONE, PAID, plus(ACTIVE, ACTIVE)),
            keeps("no term, own never paid", NONE, stripe(false, None), plus(LAPSED, ACTIVE)),
            keeps("no term, own in grace", NONE, unpaid("past_due", 1, Some(5 * DAY)), plus(ACTIVE, "past_due")),
            closes("no term, own grace over", NONE, unpaid("past_due", 8, Some(-DAY)), plus(LAPSED, "past_due")),
            closes("no term, own unpaid", NONE, unpaid("unpaid", 1, None), plus(LAPSED, "unpaid")),
            keeps("admin, canceled long ago", NONE, unpaid("canceled", 90, None), [Some(LAPSED), None, None, None]),
        ];

        async fn connect(database: &str) -> Result<Client, StoreError> {
            let url =
                std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable test database");
            let mut config: Config = url.parse().unwrap();
            assert!(config.get_hostaddrs().is_empty());
            assert!(matches!(config.get_hosts(), [Host::Tcp(host)]
                if matches!(host.as_str(), "127.0.0.1" | "::1" | "localhost")));
            config.dbname(database);
            let (client, connection) = config.connect(NoTls).await.map_err(|_| StoreError)?;
            tokio::spawn(async move { connection.await.unwrap() });
            Ok(client)
        }

        async fn fresh_database() -> Client {
            let admin = connect("postgres").await.unwrap();
            for statement in [
                format!("DROP DATABASE IF EXISTS {DATABASE} WITH (FORCE)"),
                format!("CREATE DATABASE {DATABASE} TEMPLATE nntune_ci"),
            ] {
                admin.batch_execute(&statement).await.unwrap();
            }
            let db = connect(DATABASE).await.unwrap();
            // `catalogue_s3_sources` is a production-only table, as far as finding a liked song reads it.
            db.batch_execute(
                "CREATE TABLE IF NOT EXISTS public.catalogue_s3_sources (
                     track_id UUID PRIMARY KEY, source_job_id TEXT, accepted_seq BIGINT NOT NULL,
                     object_id UUID NOT NULL);
                 UPDATE plans SET hidden = FALSE, enabled = TRUE WHERE id = 'plus';
                 DELETE FROM plan_prices WHERE plan_id = 'plus';
                 INSERT INTO plan_prices
                     (stripe_price_id, plan_id, currency, price_cents, billing_interval, livemode, selectable)
                     SELECT 'price_plus', id, 'usd', price_cents, 'month', FALSE, TRUE FROM plans WHERE id = 'plus';
                 INSERT INTO plans (id, price_cents, stream_hours_month, max_concurrent_streams, hidden)
                     VALUES ('vip', 0, 40, 1, TRUE);
                 INSERT INTO library (idempotency_key, job_id, recording_mbids)
                     VALUES ('term-a', 'Job_A', '{}'), ('term-b', 'Job_B', '{}');",
            )
            .await
            .unwrap();
            db
        }

        async fn set_term(db: &Client, user: &str, term: Term, now: i64) {
            db.execute("DELETE FROM plan_assignments WHERE user_id = $1", &[&user])
                .await
                .unwrap();
            if let Some(ends_in) = term {
                db.execute(
                    "INSERT INTO plan_assignments (user_id, plan_id, price_cents, assigned_at, ends_at) \
                     VALUES ($1, 'vip', 0, 1, $2)",
                    &[&user, &ends_in.map(|seconds| now + seconds)],
                )
                .await
                .unwrap();
            }
        }

        /// The fake Stripe knows one customer, so only this member's account holds it.
        async fn set_own(db: &Client, user: &str, own: Option<&Own>, now: i64) {
            db.batch_execute("DELETE FROM billing_accounts; DELETE FROM subscriptions")
                .await
                .unwrap();
            let Some(own) = own else { return };
            let at = |seconds: Option<i64>| seconds.map(|seconds| now + seconds);
            db.execute(
                "INSERT INTO subscriptions (user_id, stripe_subscription_id, stripe_customer_id, \
                   stripe_subscription_item_id, stripe_price_id, plan_id, status, \
                   cancel_at_period_end, paid_through_at, current_period_end, grace_until) \
                 VALUES ($1, 'sub_test_1', 'cus_test_1', 'si_test_1', 'price_plus', 'plus', $2, $3, \
                   to_timestamp($4::bigint), to_timestamp($4::bigint), to_timestamp($5::bigint))",
                &[
                    &user,
                    &own.status,
                    &own.cancels,
                    &at(own.paid_ends_in),
                    &at(own.grace_ends_in),
                ],
            )
            .await
            .unwrap();
            db.execute(
                "INSERT INTO billing_accounts (user_id, stripe_customer_id) VALUES ($1, 'cus_test_1')",
                &[&user],
            )
            .await
            .unwrap();
        }

        /// Everything one member saved, liked and played, column for column.
        async fn saved(db: &Client, user: &str) -> String {
            db.query_one(
                "SELECT jsonb_build_array( \
                   (SELECT jsonb_agg(to_jsonb(l) ORDER BY l.kind, l.target_id) FROM account_taste l WHERE l.user_id = $1), \
                   (SELECT jsonb_agg(to_jsonb(i) ORDER BY i::text) FROM member_library_items i WHERE i.user_id = $1), \
                   (SELECT jsonb_agg(to_jsonb(p) ORDER BY p.id) FROM member_playlists p WHERE p.user_id = $1), \
                   (SELECT jsonb_agg(to_jsonb(s) ORDER BY s.id) FROM stream_play_ledger s WHERE s.user_id = $1), \
                   (SELECT jsonb_agg(to_jsonb(e) ORDER BY e.id) FROM listen_events e WHERE e.user_id = $1))::text",
                &[&user],
            )
            .await
            .unwrap()
            .get(0)
        }

        #[tokio::test]
        async fn missing_payment_closes_member_data_and_never_billing() {
            let db = fresh_database().await;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs();
            let now_signed = i64::try_from(now).unwrap();
            let mut h = stripe_harness();
            h.config.invites_required = true;
            h.config.paid_invite_billing = true;
            assert!(h.config.paid_billing_enabled());
            let store = crate::worker_entry::playback_store_for_postgres_test(|| connect(DATABASE));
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
            // The same answers with a private-listening cohort that lists every member's invite.
            let mut cohort = stripe_harness().config;
            db.execute(
                "INSERT INTO users (id, email, created_at, role) \
                 VALUES ('term-owner', 'term-owner@example.test', 1, 'admin')",
                &[],
            )
            .await
            .unwrap();
            let mut wrong = Vec::new();
            for (index, case) in CASES.iter().enumerate() {
                let name = case.name;
                let user = format!("term-{index}");
                let role = if name.starts_with("admin") {
                    "admin"
                } else {
                    "member"
                };
                db.execute(
                    "INSERT INTO users (id, email, created_at, role, invite_code_hash) \
                     VALUES ($1::text, $1 || '@example.test', 1, $2, $1)",
                    &[&user, &role],
                )
                .await
                .unwrap();
                let invite: i64 = db
                    .query_one(
                        "INSERT INTO invite_codes (code_hash, used, created_at, issued_by, kind, \
                           email, expires_at, redeemed_by, redeemed_at) \
                         VALUES ($1::text, TRUE, 1, 'term-owner', 'admin', $1 || '@example.test', \
                           3, $1, 2) RETURNING id",
                        &[&user],
                    )
                    .await
                    .unwrap()
                    .get(0);
                let cookie = cookie_of(&ctx.start_session(&user).await.unwrap());
                let session = handle(&ctx, &request(STAYS_OPEN[0], &cookie, "")).await;
                assert_eq!(session.status, 200, "{name}: {}", session.body);
                let session: Value = serde_json::from_str(&session.body).unwrap();
                let binding = session["session_binding"].as_str().unwrap();
                let send = async |method: &str, path: &str, body: &str| {
                    let mut request = request(("", "", ""), &cookie, binding);
                    request.method = method.into();
                    request.path = path.into();
                    request.body = body.replace("BINDING", binding).into_bytes();
                    handle_with_session_binding(&ctx, &request, Some(binding)).await
                };

                // Everyone saves an artist, a like and a playlist, and played a song once.
                set_own(&db, &user, None, now_signed).await;
                for (method, path, body) in [
                    ("PUT", ARTIST, SAVED),
                    ("PUT", "/v1/me/likes/track/Job_A", "{}"),
                ] {
                    let reply = send(method, path, body).await;
                    assert_eq!(reply.status, 200, "{name} {path}: {}", reply.body);
                }
                let created = send("POST", PLAYLISTS, r#"{"name":"Mix"}"#).await;
                assert_eq!(created.status, 201, "{name}: {}", created.body);
                let created: Value = serde_json::from_str(&created.body).unwrap();
                let playlist = format!("{PLAYLISTS}/{}", created["id"].as_str().unwrap());
                for statement in [
                    "INSERT INTO stream_play_ledger (idempotency_key, user_id, track_id, period_month, \
                       stream_seconds, bytes_served, recorded_at) \
                     VALUES ('play:' || $1::text || ':Job_A:p1', $1, 'Job_A', '2026-12', 10, 480000, 10)",
                    "INSERT INTO listen_events (user_id, playback_id, track_id, event, phase, recorded_at) \
                     VALUES ($1, '00000000-0000-4000-8000-000000000001', 'Job_A', 'start', 0, 10)",
                ] {
                    db.execute(statement, &[&user]).await.unwrap();
                }
                let reads = || {
                    let more = [("GET", "/v1/library", ""), ("GET", PLAYLISTS, "")];
                    READS.into_iter().chain(more)
                };
                let writes = [
                    ("POST", PLAYLISTS, r#"{"name":"Second"}"#),
                    ("DELETE", playlist.as_str(), ""),
                ];
                let read_all = async || {
                    let mut replies = Vec::new();
                    for (method, path, body) in reads() {
                        let reply = send(method, path, body).await;
                        replies.push((path, reply.status, reply.body));
                    }
                    replies
                };
                let open = read_all().await;
                for (path, status, body) in &open {
                    assert_eq!(*status, 200, "{name} {path}: {body}");
                }
                set_term(&db, &user, case.term, now_signed).await;
                set_own(&db, &user, case.own.as_ref(), now_signed).await;

                let reply = send("GET", "/v1/me/subscription", "").await;
                let body: Value = serde_json::from_str(&reply.body).unwrap();
                let answer = json!([
                    body["state"],
                    body["planId"],
                    body["status"],
                    body["billingStatus"]
                ]);
                if answer != json!(case.answer) {
                    wrong.push(format!("{name}: {answer}, not {}", json!(case.answer)));
                }
                h.stripe
                    .portal_reply
                    .replace(Some(crate::stripe::PortalSession {
                        customer: "cus_test_1".into(),
                        livemode: false,
                        url: "https://billing.stripe.com/p/session_fixture".into(),
                    }));
                let portal = send("POST", "/v1/billing/portal", "{}").await.status;
                let want = if case.own.is_some() { 200 } else { 409 };
                if portal != want {
                    wrong.push(format!("{name}: portal answers {portal}, not {want}"));
                }
                // Checkout refuses an unfinished subscription and serves a member whose access ended.
                let want = match &case.own {
                    Some(own) if own.status != "canceled" => Some(409),
                    _ if case.closes => Some(200),
                    _ => None,
                };
                if let Some(want) = want {
                    let body = r#"{"planId":"plus"}"#;
                    let checkout = send("POST", "/v1/billing/checkout", body).await.status;
                    if checkout != want {
                        wrong.push(format!("{name}: checkout answers {checkout}, not {want}"));
                    }
                }

                // An ended term blocks invite-only access, but current paid access wins.
                let admits = !case.closes && (case.term != ENDED || case.answer[0] == Some(ACTIVE));
                let admitted = store
                    .private_listening_access(&user, "term-owner", &[invite])
                    .await
                    .unwrap();
                if admitted != admits {
                    wrong.push(format!(
                        "{name}: the cohort admits {admitted}, not {admits}"
                    ));
                }
                cohort.private_listening = crate::private_listening::PrivateListening::parse(
                    &json!({"owner_user_id": "term-owner", "invite_ids": [invite], "expires_at": now + 600})
                        .to_string(),
                );
                for route in [
                    ("GET", ARTIST_PATH, ""),
                    (
                        "POST",
                        "/v1/plays",
                        r#"{"track_id":"Job_A","session_id":"tab-a"}"#,
                    ),
                ] {
                    let ctx = Ctx {
                        cfg: &cohort,
                        source_ip: ctx.source_ip.clone(),
                        ..ctx
                    };
                    let reply = handle(&ctx, &request(route, &cookie, "")).await;
                    let body: Value = serde_json::from_str(&reply.body).unwrap_or_default();
                    if ((reply.status, body) == contract_refusal("private-listening")) == admits {
                        wrong.push(format!(
                            "{name}: {} with a cohort answers {}",
                            route.1, reply.status
                        ));
                    }
                }

                if !case.closes {
                    for (method, path, body) in reads().chain(WRITES).chain(writes) {
                        let status = send(method, path, body).await.status;
                        if !matches!(status, 200 | 201 | 204) {
                            wrong.push(format!("{name}: {method} {path} answers {status}"));
                        }
                    }
                    continue;
                }
                let before = saved(&db, &user).await;
                for (method, path, body) in reads().chain(WRITES).chain(writes) {
                    let reply = send(method, path, body).await;
                    let body: Value = serde_json::from_str(&reply.body).unwrap_or_default();
                    if (reply.status, body) != contract_refusal("lapsed") {
                        wrong.push(format!("{name}: {method} {path} answers {}", reply.status));
                    }
                }
                if saved(&db, &user).await != before {
                    wrong.push(format!("{name}: a refused call changed saved rows"));
                }
                for (method, path, body) in STAYS_OPEN {
                    let status = send(method, path, body).await.status;
                    if status != 200 {
                        wrong.push(format!("{name}: {method} {path} answers {status}"));
                    }
                }
                let export = request(("POST", account_export::PATH, "{}"), &cookie, binding);
                if account_export::build(&ctx, &export).await.is_err() {
                    wrong.push(format!("{name}: the account export is refused"));
                }
                set_own(&db, &user, PAID.as_ref(), now_signed).await;
                if read_all().await != open {
                    wrong.push(format!("{name}: a payment shows other data"));
                }
                set_own(&db, &user, case.own.as_ref(), now_signed).await;
                set_term(&db, &user, OPEN, now_signed).await;
                if read_all().await != open {
                    wrong.push(format!("{name}: a new term shows other data"));
                }

                // Erasing one's own history, and the whole account, never waits for a payment.
                set_term(&db, &user, case.term, now_signed).await;
                let clear = send("DELETE", "/v1/plays/events", "").await.status;
                let left: i64 = db
                    .query_one(
                        "SELECT count(*) FROM listen_events WHERE user_id = $1",
                        &[&user],
                    )
                    .await
                    .unwrap()
                    .get(0);
                if (clear, left) != (200, 0) {
                    wrong.push(format!(
                        "{name}: clearing history answers {clear}, {left} left"
                    ));
                }
                let schedule = crate::account_deletion::SCHEDULE_ACCOUNT_DELETION_SQL;
                if db.query_opt(schedule, &[&user]).await.unwrap().is_none() {
                    wrong.push(format!("{name}: the account cannot be erased"));
                }
            }
            assert!(wrong.is_empty(), "{}", wrong.join("\n"));
        }
    }
}
