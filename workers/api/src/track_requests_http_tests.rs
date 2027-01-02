use super::*;
use crate::member_playlists::Place;
use crate::track_requests::{
    EditionName, PlanFeatureRow, TargetKind, TrackRequestRow, WantedChoice,
};
use serde_json::json;

pub(crate) const RELEASE: &str = "7a1c0e1e-0000-4000-8000-000000000001";
pub(crate) const SONG_A: &str = "7a1c0e1e-0000-4000-8000-0000000000a1";
pub(crate) const SONG_B: &str = "7a1c0e1e-0000-4000-8000-0000000000b1";
const SONG_C: &str = "7a1c0e1e-0000-4000-8000-0000000000c1";

fn routes() -> Vec<(&'static str, String, Option<String>)> {
    vec![
        ("GET", "/v1/me/track-requests".into(), None),
        (
            "POST",
            "/v1/track-requests".into(),
            Some(json!({"kind": "recording", "mbid": SONG_A}).to_string()),
        ),
        (
            "POST",
            "/v1/track-requests/search".into(),
            Some(json!({"query": "fixture"}).to_string()),
        ),
        (
            "POST",
            "/v1/track-requests/release".into(),
            Some(json!({"mbid": RELEASE}).to_string()),
        ),
        ("GET", "/v1/admin/track-requests".into(), None),
        (
            "PUT",
            "/v1/admin/track-requests/req".into(),
            Some(
                json!({"status": "declined", "expected_status": "open", "expected_revision": 0})
                    .to_string(),
            ),
        ),
        ("GET", "/v1/admin/plan-features".into(), None),
        ("GET", "/v1/admin/track-request-usage/plus1".into(), None),
        (
            "PUT",
            "/v1/admin/plan-features/plus/track_requests".into(),
            Some(json!({"enabled": true, "monthly_quota": 3, "expected_revision": 0}).to_string()),
        ),
    ]
}

fn paid(h: &Harness, user: &str, plan: &str) {
    h.store.playback_subscriptions.borrow_mut().insert(
        user.to_string(),
        crate::playback::SubscriptionRow {
            plan_id: plan.to_string(),
            status: "active".to_string(),
            cancel_at_period_end: false,
            paid_through_at_unix: Some(NOW as i64 + 86_400),
            grace_until_unix: None,
            current_period_end_unix: None,
        },
    );
}

fn enabled() -> Harness {
    let mut h = harness();
    h.config.track_requests = true;
    seed_plans(&h);
    *h.store.track_plan_features.borrow_mut() = [
        ("free", false, None),
        ("plus", true, Some(1)),
        ("pro", true, Some(2)),
        ("max", false, Some(40)),
    ]
    .into_iter()
    .map(|(plan, enabled, quota)| PlanFeatureRow {
        plan_id: plan.to_string(),
        enabled,
        monthly_quota: quota,
        updated_at: 0,
        revision: 0,
    })
    .collect();
    let mut mirror = h.store.track_mirror.borrow_mut();
    mirror.insert(
        RELEASE.into(),
        (TargetKind::Release, "Fixture Album".into()),
    );
    for (mbid, title) in [(SONG_A, "Song A"), (SONG_B, "Song B"), (SONG_C, "Song C")] {
        mirror.insert(mbid.into(), (TargetKind::Recording, title.into()));
    }
    drop(mirror);
    h
}

fn call(h: &Harness, method: &str, path: &str, payload: Option<serde_json::Value>, cookie: &str, binding: Option<&str>) -> Response {
    let req = Request {
        method: method.into(),
        path: path.into(),
        cookie: Some(cookie.to_string()),
        origin: Some(ORIGIN.into()),
        authorization: None,
        stripe_signature: None,
        body: payload.map(|b| b.to_string().into_bytes()).unwrap_or_default(),
    };
    block_on(handle_with_session_binding(&h.ctx(), &req, binding))
}

fn send(h: &Harness, method: &str, path: &str, payload: Option<serde_json::Value>, cookie: &str) -> Response {
    call(h, method, path, payload, cookie, Some(&binding_of(h, cookie)))
}

fn binding_of(h: &Harness, cookie: &str) -> String {
    let session = h.call_full("GET", "/v1/me/likes/session", None, Some(cookie.to_string()), Some(ORIGIN));
    body(&session)["session_binding"].as_str().unwrap().to_string()
}

fn ask_bound(h: &Harness, cookie: &str, binding: Option<&str>, kind: &str, mbid: &str) -> Response {
    call(h, "POST", "/v1/track-requests", Some(json!({"kind": kind, "mbid": mbid})), cookie, binding)
}

fn ask(h: &Harness, cookie: &str, kind: &str, mbid: &str) -> Response {
    ask_bound(h, cookie, Some(&binding_of(h, cookie)), kind, mbid)
}

fn body(resp: &Response) -> serde_json::Value {
    serde_json::from_str(&resp.body).unwrap()
}

#[test]
fn flag_off_serves_every_route_as_the_unknown_path() {
    let h = harness();
    assert!(!h.config.track_requests);
    seed_user(&h, "member1", "member@example.com");
    let member = magic_login(&h, "member@example.com");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    paid(&h, "member1", "plus");
    let unknown = h.call_full("GET", "/v1/no-such-route", None, None, None);
    for (method, path, payload) in routes() {
        for cookie in [None, Some(member.clone()), Some(admin.clone())] {
            let resp = h.call_full(method, &path, payload.clone(), cookie, Some(ORIGIN));
            assert_eq!(
                (resp.status, &resp.body),
                (404, &unknown.body),
                "{method} {path}"
            );
        }
    }
    assert!(h.store.track_requests.borrow().is_empty());
    assert!(h.store.track_supporters.borrow().is_empty());
}

#[test]
fn eligibility_follows_admin_role_and_entitled_paid_plan() {
    let h = enabled();
    for (id, email) in [
        ("free1", "free@example.com"),
        ("plus1", "plus@example.com"),
        ("max1", "max@example.com"),
    ] {
        seed_user(&h, id, email);
    }
    let free = magic_login(&h, "free@example.com");
    let plus = magic_login(&h, "plus@example.com");
    let max = magic_login(&h, "max@example.com");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    paid(&h, "plus1", "plus");
    paid(&h, "max1", "max");

    let anon = h.call_full("GET", "/v1/me/track-requests", None, None, None);
    assert_eq!(anon.status, 401, "{}", anon.body);

    for cookie in [&free, &max] {
        let me = send(&h, "GET", "/v1/me/track-requests", None, cookie);
        assert_eq!(me.status, 200, "{}", me.body);
        assert_eq!(body(&me)["eligible"], false);
        assert_eq!(body(&me)["quota"], serde_json::Value::Null);
        let refused = ask(&h, cookie, "recording", SONG_A);
        assert_eq!(refused.status, 403, "{}", refused.body);
        assert_eq!(body(&refused)["code"], "forbidden");
        let search = send(
            &h,
            "POST",
            "/v1/track-requests/search",
            Some(json!({"query": "fixture"})),
            cookie,
        );
        assert_eq!(search.status, 403);
    }
    h.store
        .playback_subscriptions
        .borrow_mut()
        .get_mut("plus1")
        .unwrap()
        .paid_through_at_unix = Some(NOW as i64 - 10 * 86_400);
    assert_eq!(ask(&h, &plus, "recording", SONG_A).status, 403);
    paid(&h, "plus1", "plus");

    let me = send(&h, "GET", "/v1/me/track-requests", None, &plus);
    assert_eq!(body(&me)["eligible"], true);
    assert_eq!(body(&me)["quota"]["limit"], 1);
    assert_eq!(body(&me)["quota"]["remaining"], 1);

    let me = send(&h, "GET", "/v1/me/track-requests", None, &admin);
    assert_eq!(body(&me)["eligible"], true);
    assert_eq!(body(&me)["quota"]["limit"], serde_json::Value::Null);

    let mut req = Request {
        method: "GET".into(),
        path: "/v1/me/track-requests".into(),
        cookie: Some(plus.clone()),
        origin: Some(ORIGIN.into()),
        authorization: Some("Bearer nntune_fixture".into()),
        stripe_signature: None,
        body: Vec::new(),
    };
    assert_eq!(block_on(handle(&h.ctx(), &req)).status, 404);
    req.method = "POST".into();
    req.path = "/v1/track-requests".into();
    req.authorization = None;
    req.origin = Some("https://evil.example".into());
    req.body = json!({"kind": "recording", "mbid": SONG_A})
        .to_string()
        .into_bytes();
    assert_eq!(block_on(handle(&h.ctx(), &req)).status, 401);
    assert!(h.store.track_requests.borrow().is_empty());
}

#[test]
fn a_song_request_keeps_the_release_each_member_chose() {
    const SINGLE: &str = "7a1c0e1e-0000-4000-8000-000000000002";
    let h = enabled();
    seed_releases(&h, &[(SINGLE, "Single", None)]);
    h.store.track_on_release.borrow_mut().extend([
        (SONG_A.to_string(), RELEASE.to_string()),
        (SONG_A.to_string(), SINGLE.to_string()),
    ]);
    seed_user(&h, "pro1", "pro@example.com");
    seed_user(&h, "pro2", "pro2@example.com");
    let first = magic_login(&h, "pro@example.com");
    let second = magic_login(&h, "pro2@example.com");
    paid(&h, "pro1", "pro");
    paid(&h, "pro2", "pro");
    let ask_on = |cookie: &str, kind: &str, mbid: &str, release: &str| {
        let payload = json!({"kind": kind, "mbid": mbid, "release_mbid": release});
        send(&h, "POST", "/v1/track-requests", Some(payload), cookie)
    };

    let created = ask_on(&first, "recording", SONG_A, &RELEASE.to_uppercase());
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(
        (body(&created)["mbid"].clone(), body(&created)["release_mbid"].clone()),
        (json!(SONG_A), json!(RELEASE))
    );
    let joined = ask_on(&second, "recording", SONG_A, SINGLE);
    assert_eq!(body(&joined)["outcome"], "joined", "{}", joined.body);
    assert_eq!(body(&joined)["release_mbid"], SINGLE);
    let id = body(&created)["id"].as_str().unwrap().to_string();
    assert_eq!(
        *h.store.track_supporter_releases.borrow(),
        [
            (id.clone(), "pro1".to_string(), Some(RELEASE.to_string())),
            (id, "pro2".to_string(), Some(SINGLE.to_string())),
        ]
    );

    let elsewhere = ask_on(&second, "recording", SONG_B, RELEASE);
    assert_eq!(elsewhere.status, 404, "a song is asked for only on a release that has it");
    for (kind, mbid, release) in [("release", RELEASE, SINGLE), ("recording", SONG_B, "single")] {
        let refused = ask_on(&second, kind, mbid, release);
        assert_eq!(refused.status, 422, "{kind} {release}");
    }
    let plain = ask(&h, &second, "recording", SONG_C);
    assert_eq!(body(&plain)["release_mbid"], serde_json::Value::Null, "{}", plain.body);
}

#[test]
fn quota_is_per_tier_and_dedupe_joins_the_open_request() {
    let h = enabled();
    seed_user(&h, "plus1", "plus@example.com");
    seed_user(&h, "pro1", "pro@example.com");
    let plus = magic_login(&h, "plus@example.com");
    let pro = magic_login(&h, "pro@example.com");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    paid(&h, "plus1", "plus");
    paid(&h, "pro1", "pro");

    let created = ask(&h, &plus, "recording", SONG_A);
    assert_eq!(created.status, 201, "{}", created.body);
    assert_eq!(body(&created)["outcome"], "created");
    assert_eq!(body(&created)["title"], "Song A");
    let id = body(&created)["id"].as_str().unwrap().to_string();

    let refused = ask(&h, &plus, "recording", SONG_B);
    assert_eq!(refused.status, 402, "{}", refused.body);
    assert_eq!(body(&refused)["code"], "plan_limit_exceeded");
    assert_eq!(body(&refused)["upgrade_url"], "/pricing");
    assert!(refused
        .extra_headers
        .contains(&("x-plan-limit".into(), "track_requests_month=1".into())));
    assert!(refused
        .extra_headers
        .contains(&("x-plan-reset".into(), "billing-period".into())));
    let repeat = ask(&h, &plus, "recording", SONG_A);
    assert_eq!(
        (
            repeat.status,
            body(&repeat)["outcome"].clone(),
            body(&repeat)["id"].clone()
        ),
        (200, json!("already_requested"), json!(id))
    );
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &plus));
    assert_eq!(me["quota"]["used"], 1);
    assert_eq!(me["quota"]["remaining"], 0);

    let joined = ask(&h, &pro, "recording", SONG_A);
    assert_eq!(
        (joined.status, body(&joined)["id"].clone()),
        (200, json!(id))
    );
    assert_eq!(body(&joined)["outcome"], "joined");
    assert_eq!(ask(&h, &pro, "release", RELEASE).status, 201);
    assert_eq!(ask(&h, &pro, "recording", SONG_B).status, 402);
    assert_eq!(h.store.track_requests.borrow().len(), 2);

    for song in [SONG_B, SONG_C] {
        assert_eq!(ask(&h, &admin, "recording", song).status, 201);
    }

    assert_eq!(ask(&h, &admin, "artist", SONG_A).status, 422);
    assert_eq!(ask(&h, &admin, "recording", "not-an-mbid").status, 422);
    assert_eq!(
        ask(&h, &admin, "release", SONG_A).status,
        404,
        "a recording id is not a release"
    );
    h.store
        .track_shared_audio
        .borrow_mut()
        .insert(SONG_C.to_string());
    let available = ask(&h, &pro, "recording", SONG_C);
    assert_eq!(
        (available.status, body(&available)["code"].clone()),
        (409, json!("conflict"))
    );
    let pro_binding = binding_of(&h, &pro);
    h.store.deleting_users.borrow_mut().insert("pro1".into());
    let deleting = ask_bound(&h, &pro, Some(&pro_binding), "recording", SONG_B);
    assert_eq!(deleting.status, 409);
    assert_eq!(body(&deleting)["code"], "account_deleting");
}

#[test]
fn admin_usage_reads_one_members_window_and_admins_are_unlimited() {
    let mut h = enabled();
    h.config.service_account_requests = 40;
    seed_user(&h, "plus1", "plus@example.com");
    let plus = magic_login(&h, "plus@example.com");
    paid(&h, "plus1", "plus");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    assert_eq!(ask(&h, &plus, "recording", SONG_A).status, 201);
    let usage = |user: &str| {
        let path = format!("/v1/admin/track-request-usage/{user}");
        send(&h, "GET", &path, None, &admin)
    };

    let member = body(&usage("plus1"));
    assert_eq!((&member["user_id"], &member["used"], &member["limit"]), (&json!("plus1"), &json!(1), &json!(1)));
    let (start, end) = (member["period_start"].as_u64().unwrap(), member["period_end"].as_u64().unwrap());
    assert!(start <= NOW && NOW < end, "{member}");
    let unlimited = body(&usage("admin1"));
    assert_eq!((&unlimited["used"], &unlimited["limit"]), (&json!(0), &json!(null)));
    seed_user(&h, "free1", "free@example.com");
    assert_eq!(body(&usage("free1"))["limit"], json!(0));
    seed_user(&h, "bot", "bot@example.test");
    h.store.service_accounts.borrow_mut().insert("bot".into());
    assert_eq!(body(&usage("bot"))["limit"], json!(40));
    let longest = "m".repeat(128);
    seed_user(&h, &longest, "long@example.test");
    assert_eq!(body(&usage(&longest))["user_id"], json!(longest));
    assert_eq!(usage("nobody").status, 422);
    for id in ["a/b", "", &"m".repeat(129)] {
        assert_eq!(usage(id).status, 404, "{id:?}");
    }
    h.config.service_account_requests = crate::track_requests::UNLIMITED;
    let bot = send(&h, "GET", "/v1/admin/track-request-usage/bot", None, &admin);
    assert_eq!(body(&bot)["limit"], json!(null));
}

#[test]
fn admin_queue_status_and_plan_features_are_admin_only_and_audited() {
    let h = enabled();
    seed_user(&h, "plus1", "plus@example.com");
    let plus = magic_login(&h, "plus@example.com");
    paid(&h, "plus1", "plus");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let id = body(&ask(&h, &plus, "recording", SONG_A))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let unknown = h.call_full("GET", "/v1/no-such-route", None, None, None);

    for (method, path, payload) in routes()
        .into_iter()
        .filter(|r| r.1.starts_with("/v1/admin/"))
    {
        let resp = h.call_full(method, &path, payload, Some(plus.clone()), Some(ORIGIN));
        assert_eq!(
            (resp.status, &resp.body),
            (404, &unknown.body),
            "{method} {path}"
        );
    }

    let queue = send(&h, "GET", "/v1/admin/track-requests", None, &admin);
    assert_eq!(queue.status, 200, "{}", queue.body);
    assert_eq!(body(&queue)["requests"][0]["id"], json!(id));
    assert_eq!(body(&queue)["requests"][0]["supporters"], 1);

    // What is still wanted, named by the mirror where it can be, and never whose choice it is.
    let unlisted = "7a1c0e1e-0000-4000-8000-000000000009";
    let choice = |release: Option<&str>, place, published| WantedChoice {
        release_mbid: release.map(str::to_string),
        place,
        published,
        start_unconfirmed: release == Some(RELEASE),
        edition: None,
    };
    let at = |medium_no, track_no| Some(Place { medium_no, track_no });
    h.store.track_wanted.borrow_mut().insert(id.clone(), vec![
        choice(Some(RELEASE), at(2, 1), false),
        choice(Some(unlisted), None, true),
        choice(None, None, false),
    ]);
    let wanted = |edition: serde_json::Value| {
        json!([
            {"release_mbid": RELEASE, "place": {"medium_no": 2, "track_no": 1}, "published": false, "start_unconfirmed": true, "edition": edition},
            {"release_mbid": unlisted, "place": null, "published": true, "start_unconfirmed": false, "edition": null},
            {"release_mbid": null, "place": null, "published": false, "start_unconfirmed": false, "edition": null},
        ])
    };
    let queue = send(&h, "GET", "/v1/admin/track-requests", None, &admin);
    assert_eq!(queue.status, 200, "the queue answers while the mirror can't: {}", queue.body);
    assert_eq!(body(&queue)["requests"][0]["wanted"], wanted(json!(null)));
    let name = json!({"title": "Fixture Album", "disambiguation": "deluxe edition", "year": 2001});
    *h.store.track_edition_names.borrow_mut() = Some([(RELEASE.to_string(), EditionName {
        title: "Fixture Album".into(),
        disambiguation: Some("deluxe edition".into()),
        year: Some(2001),
    })].into());
    let queue = send(&h, "GET", "/v1/admin/track-requests", None, &admin);
    assert_eq!(body(&queue)["requests"][0]["wanted"], wanted(name));
    assert!(!queue.body.contains("plus1") && !queue.body.contains("plus@example.com"));
    let mine = body(&send(&h, "GET", "/v1/me/track-requests", None, &plus));
    for key in ["wanted", "start_unconfirmed"] {
        assert!(mine["requests"][0].get(key).is_none(), "{mine}");
    }

    let item = format!("/v1/admin/track-requests/{id}");
    let bad = put(&h, &item, Some(json!({"status": "done", "expected_status": "open", "expected_revision": 0})), &admin);
    assert_eq!(bad.status, 422);
    let array = put(&h, &item, Some(json!(["declined"])), &admin);
    assert_eq!(array.status, 422);
    let declined = put(&h, &item,
        Some(json!({"status": "declined", "expected_status": "open", "expected_revision": 0})),
        &admin,
    );
    assert_eq!(declined.status, 200, "{}", declined.body);
    assert_eq!(body(&declined)["previous_status"], "open");
    let missing = put(&h, "/v1/admin/track-requests/nope",
        Some(json!({"status": "declined", "expected_status": "open", "expected_revision": 0})),
        &admin,
    );
    assert_eq!(missing.status, 404);
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &plus));
    assert_eq!(me["requests"][0]["status"], "declined");

    assert_eq!(
        put(&h, &item,
            Some(json!({"status": "open", "expected_status": "declined", "expected_revision": 1})),
            &admin,
        )
        .status,
        200
    );
    h.store
        .track_shared_audio
        .borrow_mut()
        .insert(SONG_A.to_string());
    let queue = body(&send(&h, "GET", "/v1/admin/track-requests", None, &admin));
    assert_eq!(queue["requests"][0]["status"], "fulfilled");
    assert_eq!(queue["requests"][0]["resolved_at"], NOW);
    assert_eq!(queue["requests"][0]["revision"], 3);

    let plans = body(&send(&h, "GET", "/v1/admin/plan-features", None, &admin));
    assert_eq!(plans["plans"][1]["plan_id"], "plus");
    assert_eq!(
        plans["plans"][1]["features"]["track_requests"]["monthly_quota"],
        1
    );
    assert_eq!(plans["plans"][1]["features"]["track_requests"]["revision"], 0);
    let path = "/v1/admin/plan-features/plus/track_requests";
    let set = put(&h, path,
        Some(json!({"enabled": true, "monthly_quota": 7, "expected_revision": 0})),
        &admin,
    );
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(
        set_previous(&set),
        json!({"enabled": true, "monthly_quota": 1})
    );
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &plus));
    assert_eq!(me["quota"]["limit"], 7);
    for (path, payload, status) in [
        (path, json!([true, 3]), 422),
        (path, json!({"enabled": true, "monthly_quota": 10_001, "expected_revision": 1}), 422),
        (path, json!({"enabled": true, "monthly_quota": -2, "expected_revision": 1}), 422),
        (
            "/v1/admin/plan-features/free/track_requests",
            json!({"enabled": true, "monthly_quota": 1, "expected_revision": 1}),
            422,
        ),
        (
            "/v1/admin/plan-features/gold/track_requests",
            json!({"enabled": true, "monthly_quota": 1, "expected_revision": 1}),
            404,
        ),
        (
            "/v1/admin/plan-features/plus/other",
            json!({"enabled": true, "monthly_quota": 1, "expected_revision": 1}),
            404,
        ),
        (
            path,
            json!({"enabled": true, "monthly_quota": 1, "expected_revision": 1, "extra": 1}),
            422,
        ),
    ] {
        let resp = put(&h, path, Some(payload), &admin);
        assert_eq!(resp.status, status, "{path}: {}", resp.body);
    }
    let off = put(&h, path,
        Some(json!({"enabled": false, "monthly_quota": 7, "expected_revision": 1})),
        &admin,
    );
    assert_eq!(off.status, 200);
    assert_eq!(ask(&h, &plus, "recording", SONG_B).status, 403);
    assert_eq!(
        *h.store.track_audit.borrow(),
        [
            crate::track_requests::STATUS_CHANGED_AUDIT_ACTION,
            crate::track_requests::STATUS_CHANGED_AUDIT_ACTION,
            crate::track_requests::PLAN_FEATURE_CHANGED_AUDIT_ACTION,
            crate::track_requests::PLAN_FEATURE_CHANGED_AUDIT_ACTION,
        ]
    );
    assert_eq!(ask(&h, &admin, "recording", SONG_B).status, 201);
    h.store.track_shared_audio.borrow_mut().insert(SONG_B.to_string());
    let open_b = |h: &Harness| {
        let rows = h.store.track_requests.borrow();
        let row = rows.iter().find(|r| r.mbid == SONG_B).unwrap();
        (row.status.clone(), row.revision)
    };
    let before = open_b(&h);
    assert_eq!(before.0, "open");
    let binding = binding_of(&h, &admin);
    h.store.deleting_users.borrow_mut().insert("admin1".into());
    let fenced = call(&h, "GET", "/v1/admin/track-requests", None, &admin, Some(&binding));
    assert_eq!((fenced.status, &fenced.body), (404, &unknown.body));
    assert_eq!(open_b(&h), before);
}

fn put(h: &Harness, path: &str, payload: Option<serde_json::Value>, cookie: &str) -> Response {
    send(h, "PUT", path, payload, cookie)
}

#[test]
fn admin_writes_refuse_a_stale_revision() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let id = body(&ask(&h, &admin, "recording", SONG_A))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let item = format!("/v1/admin/track-requests/{id}");
    let revision = || {
        body(&send(&h, "GET", "/v1/admin/track-requests", None, &admin))["requests"][0]["revision"]
            .clone()
    };
    let write = |status: &str, expected: &str, revision: u64| {
        put(&h, &item,
            Some(json!({"status": status, "expected_status": expected, "expected_revision": revision})),
            &admin,
        )
    };
    assert_eq!(revision(), 0);
    assert_eq!(write("declined", "open", 0).status, 200);
    assert_eq!(write("open", "declined", 1).status, 200);
    assert_eq!(revision(), 2);
    let audits = h.store.track_audit.borrow().len();
    let stale = write("declined", "open", 0);
    assert_eq!((stale.status, body(&stale)["code"].clone()), (409, json!("conflict")));
    assert_eq!(h.store.track_requests.borrow()[0].status, "open");
    assert_eq!(h.store.track_audit.borrow().len(), audits);
    assert_eq!(write("declined", "open", 2).status, 200);
    assert_eq!(revision(), 3);

    let plan = "/v1/admin/plan-features/plus/track_requests";
    let plan_revision = || {
        body(&send(&h, "GET", "/v1/admin/plan-features", None, &admin))["plans"][1]["features"]
            ["track_requests"]["revision"]
            .clone()
    };
    assert_eq!(plan_revision(), 0);
    let off = put(&h, plan,
        Some(json!({"enabled": false, "monthly_quota": 1, "expected_revision": 0})),
        &admin,
    );
    assert_eq!(off.status, 200, "{}", off.body);
    assert_eq!(plan_revision(), 1);
    let audits = h.store.track_audit.borrow().len();
    let stale = put(&h, plan,
        Some(json!({"enabled": true, "monthly_quota": 9, "expected_revision": 0})),
        &admin,
    );
    assert_eq!((stale.status, body(&stale)["code"].clone()), (409, json!("conflict")));
    let plus = h.store.track_plan_features.borrow()[1].clone();
    assert_eq!((plus.enabled, plus.monthly_quota, plus.revision), (false, Some(1), 1));
    assert_eq!(h.store.track_audit.borrow().len(), audits);
}

#[test]
fn a_plan_without_a_feature_row_lists_as_disabled_and_accepts_its_first_write() {
    let h = enabled();
    h.store
        .track_plan_features
        .borrow_mut()
        .retain(|row| ["plus", "pro"].contains(&row.plan_id.as_str()));
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let listed = || body(&send(&h, "GET", "/v1/admin/plan-features", None, &admin))["plans"].clone();
    let plan = |id: &str, enabled: bool, quota: Option<i32>, updated_at: u64, revision: u64| {
        json!({"plan_id": id, "features": {"track_requests": {
            "enabled": enabled, "monthly_quota": quota, "updated_at": updated_at, "revision": revision,
        }}})
    };
    let write = |id: &str, enabled: bool, quota: Option<i32>, revision: u64| {
        put(&h, &format!("/v1/admin/plan-features/{id}/track_requests"),
            Some(json!({"enabled": enabled, "monthly_quota": quota, "expected_revision": revision})),
            &admin,
        )
    };
    let free = plan("free", false, None, 0, 0);
    let plus = plan("plus", true, Some(1), 0, 0);
    let pro = plan("pro", true, Some(2), 0, 0);
    let before = json!([free, plus, pro, plan("max", false, None, 0, 0)]);
    assert_eq!(listed(), before);

    let stale = write("max", true, Some(9), 1);
    assert_eq!((stale.status, body(&stale)["code"].clone()), (409, json!("conflict")));
    assert_eq!(write("gold", true, Some(9), 0).status, 404);
    assert_eq!(listed(), before);
    assert!(h.store.track_audit.borrow().is_empty());

    let first = write("max", false, None, 0);
    assert_eq!(first.status, 200, "{}", first.body);
    assert_eq!(set_previous(&first), json!(null));
    assert_eq!(listed(), json!([free, plus, pro, plan("max", false, None, NOW, 1)]));

    assert_eq!(write("max", true, Some(9), 0).status, 409);
    let second = write("max", true, Some(9), 1);
    assert_eq!(second.status, 200, "{}", second.body);
    assert_eq!(set_previous(&second), json!({"enabled": false, "monthly_quota": null}));
    assert_eq!(listed(), json!([free, plus, pro, plan("max", true, Some(9), NOW, 2)]));
    assert_eq!(h.store.track_audit.borrow().len(), 2);
}

fn set_previous(resp: &Response) -> serde_json::Value {
    body(resp)["previous"].clone()
}

#[test]
fn member_preflight_follows_the_flag() {
    let mut h = enabled();
    for path in [
        "/v1/me/track-requests",
        "/v1/track-requests",
        "/v1/track-requests/search",
        "/v1/track-requests/release",
    ] {
        let on = h.call_full("OPTIONS", path, None, None, Some(ORIGIN));
        assert_eq!(on.status, 204, "{path}");
    }
    h.config.track_requests = false;
    let unknown = h.call_full("OPTIONS", "/v1/no-such-route", None, None, Some(ORIGIN));
    let off = h.call_full("OPTIONS", "/v1/track-requests", None, None, Some(ORIGIN));
    assert_eq!((off.status, &off.body), (unknown.status, &unknown.body));
}

fn seed_releases(h: &Harness, releases: &[(&str, &str, Option<&str>)]) {
    let mut mirror = h.store.track_mirror.borrow_mut();
    let mut artists = h.store.track_release_artists.borrow_mut();
    for (mbid, title, artist) in releases {
        mirror.insert(mbid.to_string(), (TargetKind::Release, title.to_string()));
        artists.insert(mbid.to_string(), artist.map(str::to_string));
    }
}

fn found(h: &Harness, cookie: &str, query: &str) -> Vec<String> {
    let resp = send(h, "POST", "/v1/track-requests/search", Some(json!({"query": query})), cookie);
    assert_eq!(resp.status, 200, "{}", resp.body);
    let releases = body(&resp)["releases"].as_array().unwrap().clone();
    releases.iter().map(|hit| hit["mbid"].as_str().unwrap().to_string()).collect()
}

#[test]
fn release_search_matches_the_title_or_the_artist() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    seed_releases(&h, &[
        ("r-artist", "First", Some("Björk Quartet")),
        ("r-title", "Björk Covers", None),
        ("r-both", "Björk Quartet", Some("Björk Quartet")),
        ("r-greek", "ΟΔΟΣΣΑ", Some("Other")),
        ("r-final-sigma", "οδος", Some("Other")),
    ]);
    assert_eq!(found(&h, &admin, "BJÖRK"), ["r-artist", "r-title", "r-both"]);
    assert_eq!(found(&h, &admin, "quartet"), ["r-artist", "r-both"]);
    assert_eq!(found(&h, &admin, "ΟΔΟΣ"), ["r-greek"]);
    assert_eq!(found(&h, &admin, "fixture artist"), [RELEASE]);
    assert!(found(&h, &admin, "nobody").is_empty());
}

#[test]
fn release_search_sorts_by_title_length_then_title_then_mbid() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    seed_releases(&h, &[
        ("r-5", "tune a longer", None),
        ("r-4", "tune abcd", None),
        ("r-3", "tune ééé", None),
        ("r-2", "tune zz", None),
        ("r-1c", "tune bb", None),
        ("r-1a", "tune bb", None),
        ("r-1b", "tune bb", None),
    ]);
    assert_eq!(found(&h, &admin, "tune"), ["r-1a", "r-1b", "r-1c", "r-2", "r-3", "r-4", "r-5"]);
}

#[test]
fn member_reads_sweep_at_most_four_times_a_minute_but_always_list() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    assert_eq!(ask(&h, &admin, "recording", SONG_A).status, 201);
    for _ in 0..4 {
        let me = send(&h, "GET", "/v1/me/track-requests", None, &admin);
        assert_eq!(body(&me)["requests"][0]["status"], "open");
    }
    h.store
        .track_shared_audio
        .borrow_mut()
        .insert(SONG_A.to_string());
    let fifth = send(&h, "GET", "/v1/me/track-requests", None, &admin);
    assert_eq!(fifth.status, 200);
    assert_eq!(body(&fifth)["requests"][0]["status"], "open");
}

fn file_request(h: &Harness, id: &str, mbid: &str, status: &str, user: &str, at: u64) {
    h.store.track_requests.borrow_mut().push(TrackRequestRow {
        id: id.into(),
        kind: "recording".into(),
        mbid: mbid.into(),
        title: "Fixture".into(),
        artist_name: None,
        status: status.into(),
        created_at: at,
        resolved_at: (status != "open").then_some(at),
        supporters: 0,
        revision: 0,
    });
    h.store.track_supporters.borrow_mut().push((id.into(), user.into(), at));
}

#[test]
fn request_lists_order_ties_by_id_and_stop_at_their_row_limit() {
    for (path, max, newest_first) in
        [("/v1/me/track-requests", 100, true), ("/v1/admin/track-requests", 200, false)]
    {
        for count in [max - 1, max, max + 1] {
            let h = enabled();
            let admin = seed_admin(&h, "admin1", "admin@example.com");
            if path == "/v1/me/track-requests" {
                seed_user(&h, "other1", "other@example.com");
                file_request(&h, "other-000", SONG_B, "open", "other1", NOW + 10);
            }
            for n in (0..count).rev() {
                let mbid = format!("7a1c0e1e-0000-4000-8000-{n:012x}");
                let at = if n == count - 1 { NOW + 1 } else { NOW };
                file_request(&h, &format!("req-{n:03}"), &mbid, "open", "admin1", at);
            }
            let listed = body(&send(&h, "GET", path, None, &admin));
            let ids: Vec<_> = listed["requests"].as_array().unwrap().iter().map(|row| row["id"].clone()).collect();
            let mut order: Vec<_> = (0..count).collect();
            if newest_first {
                order.rotate_right(1);
            }
            let expected: Vec<_> =
                order.iter().take(max).map(|n| json!(format!("req-{n:03}"))).collect();
            assert_eq!(ids, expected, "{path} with {count} requests");
        }
    }
}

#[test]
fn a_target_shows_its_open_then_newest_then_lowest_id_request() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let shown = || {
        let release = send(&h, "POST", "/v1/track-requests/release", Some(json!({"mbid": RELEASE})), &admin);
        body(&release)["tracks"][0]["request_id"].clone()
    };
    for (id, status, at, expected) in [
        ("req-c", "declined", NOW, "req-c"),
        ("req-b", "fulfilled", NOW, "req-b"),
        ("req-d", "declined", NOW, "req-b"),
        ("req-e", "declined", NOW + 1, "req-e"),
        ("req-f", "open", NOW, "req-f"),
    ] {
        file_request(&h, id, SONG_A, status, "admin1", at);
        // An album shows only a request for that album.
        let chosen = (id.into(), "admin1".into(), Some(RELEASE.into()));
        h.store.track_supporter_releases.borrow_mut().push(chosen);
        assert_eq!(shown(), expected, "after {id}");
    }
}

fn track_slots(h: &Harness) -> usize {
    h.store.rate_limit_slots.borrow().keys().filter(|key| key.1.starts_with("track_requests.")).count()
}

fn payload_of(raw: Option<String>) -> Option<serde_json::Value> {
    raw.map(|raw| serde_json::from_str(&raw).unwrap())
}

#[test]
fn every_route_refuses_a_missing_or_replaced_binding_before_any_slot_sweep_or_write() {
    let h = enabled();
    seed_user(&h, "plus1", "plus@example.com");
    paid(&h, "plus1", "plus");
    let plus = magic_login(&h, "plus@example.com");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    assert_eq!(ask(&h, &plus, "recording", SONG_A).status, 201);
    let plus_other = binding_of(&h, &magic_login(&h, "plus@example.com"));
    let admin_other = binding_of(&h, &magic_login(&h, "admin@example.com"));
    h.store.track_shared_audio.borrow_mut().insert(SONG_A.to_string());
    h.store.rate_limit_slots.borrow_mut().clear();
    for (method, path, payload) in routes() {
        let (cookie, other) = if path.starts_with("/v1/admin/") {
            (&admin, &admin_other)
        } else {
            (&plus, &plus_other)
        };
        for binding in [None, Some("not-a-binding"), Some(other.as_str())] {
            let resp = call(&h, method, &path, payload_of(payload.clone()), cookie, binding);
            assert_eq!(resp.status, 412, "{method} {path}: {}", resp.body);
            assert_eq!(body(&resp), json!({"error": "session binding mismatch"}), "{method} {path}");
        }
    }
    assert_eq!(track_slots(&h), 0);
    assert_eq!(h.store.track_requests.borrow()[0].status, "open");
    assert_eq!(h.store.track_requests.borrow().len(), 1);
    assert_eq!(h.store.track_supporters.borrow().len(), 1);
    assert!(h.store.track_audit.borrow().is_empty());
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &plus));
    assert_eq!(me["requests"][0]["status"], "fulfilled");
}

#[test]
fn admin_reads_refuse_a_demoted_or_fenced_admin_and_sweep_nothing() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    assert_eq!(ask(&h, &admin, "recording", SONG_A).status, 201);
    let binding = binding_of(&h, &admin);
    h.store.track_shared_audio.borrow_mut().insert(SONG_A.to_string());
    let unknown = h.call_full("GET", "/v1/no-such-route", None, None, None);
    let refused = |step: &str| {
        for path in [
            "/v1/admin/track-requests",
            "/v1/admin/plan-features",
            "/v1/admin/track-request-usage/admin1",
            "/v1/admin/track-request-usage/nobody",
        ] {
            let resp = call(&h, "GET", path, None, &admin, Some(&binding));
            assert_eq!((resp.status, &resp.body), (404, &unknown.body), "{step} {path}");
        }
    };
    h.store.user_roles.borrow_mut().insert("admin1".into(), "member".into());
    refused("demoted");
    h.store.user_roles.borrow_mut().insert("admin1".into(), crate::admin::ROLE_ADMIN.into());
    h.store.deleting_users.borrow_mut().insert("admin1".into());
    refused("fenced");
    assert_eq!(h.store.track_requests.borrow()[0].status, "open");
    h.store.deleting_users.borrow_mut().clear();
    let usage = || call(&h, "GET", "/v1/admin/track-request-usage/admin1", None, &admin, Some(&binding));
    *h.store.fail_deleting_probe.borrow_mut() = true;
    let unproven = usage();
    assert_eq!((unproven.status, &unproven.body), (404, &unknown.body));
    *h.store.fail_deleting_probe.borrow_mut() = false;
    assert_eq!(usage().status, 200);
}

#[test]
fn admin_writes_refuse_a_fenced_admin_and_change_nothing() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let id = body(&ask(&h, &admin, "recording", SONG_A))["id"].as_str().unwrap().to_string();
    let binding = binding_of(&h, &admin);
    let unknown = h.call_full("GET", "/v1/no-such-route", None, None, None);
    let writes = [
        (
            format!("/v1/admin/track-requests/{id}"),
            json!({"status": "declined", "expected_status": "open", "expected_revision": 0}),
        ),
        (
            "/v1/admin/plan-features/plus/track_requests".into(),
            json!({"enabled": false, "monthly_quota": 9, "expected_revision": 0}),
        ),
    ];
    let write = |path: &str, payload: &serde_json::Value| {
        call(&h, "PUT", path, Some(payload.clone()), &admin, Some(&binding))
    };
    let stored = || json!([*h.store.track_requests.borrow(), *h.store.track_plan_features.borrow()]);
    let before = stored();
    h.store.deleting_users.borrow_mut().insert("admin1".into());
    for (path, payload) in &writes {
        let resp = write(path, payload);
        assert_eq!((resp.status, &resp.body), (404, &unknown.body), "{path}");
        assert_eq!(stored(), before, "{path}");
    }
    assert!(h.store.track_audit.borrow().is_empty());
    h.store.deleting_users.borrow_mut().clear();
    for (path, payload) in &writes {
        assert_eq!(write(path, payload).status, 200, "{path}");
    }
    assert_eq!(h.store.track_audit.borrow().len(), 2);
}

#[test]
fn an_admin_allowance_needs_the_role_or_a_service_account_when_the_request_is_written() {
    use crate::track_requests::{Allowance, CreateOutcome, RequestTarget};
    let h = enabled();
    seed_admin_user(&h, "admin1", "admin@example.com");
    let target = |mbid: &str| RequestTarget {
        kind: TargetKind::Recording,
        mbid: mbid.into(),
        release_mbid: None,
        place: None,
        unique_place: None,
        title: "Fixture".into(),
        artist_name: None,
    };
    let create = |mbid: &str, allowance: Allowance, id: &str| {
        let month = crate::track_requests::month_window(NOW);
        block_on(h.store.create_track_request("admin1", &target(mbid), allowance, month, NOW, id, None)).unwrap()
    };
    assert_eq!(create(SONG_A, Allowance::Unlimited, "req-a"), CreateOutcome::Created("req-a".into()));
    h.store.user_roles.borrow_mut().insert("admin1".into(), "member".into());
    for allowance in [Allowance::Unlimited, Allowance::OwnerOnly, Allowance::Service { limit: 5 }] {
        for mbid in [SONG_A, SONG_B] {
            assert_eq!(create(mbid, allowance.clone(), "req-b"), CreateOutcome::NotEligible, "{allowance:?} {mbid}");
        }
    }
    assert_eq!(h.store.track_requests.borrow().len(), 1);
    assert_eq!(h.store.track_supporters.borrow().len(), 1);
    h.store.service_accounts.borrow_mut().insert("admin1".into());
    let service = create(SONG_B, Allowance::Service { limit: 5 }, "req-b");
    assert_eq!(service, CreateOutcome::Created("req-b".into()));
}

#[test]
fn a_monthly_allowance_uses_the_plan_held_when_the_request_is_written() {
    use crate::track_requests::{Allowance, CreateOutcome, RequestTarget};
    let h = enabled();
    seed_user(&h, "mem", "mem@example.com");
    seed_user(&h, "other", "other@example.com");
    paid(&h, "other", "pro");
    h.store.track_plan_features.borrow_mut()[0].enabled = true;
    let create = |user: &str, mbid: &str, plan_id: &'static str, limit: u32, id: &str| {
        let target = RequestTarget {
            kind: TargetKind::Recording,
            mbid: mbid.into(),
            release_mbid: None,
            place: None,
            unique_place: None,
            title: "Fixture".into(),
            artist_name: None,
        };
        let month = crate::track_requests::month_window(NOW);
        let allowance = Allowance::Monthly { plan_id: plan_id.into(), limit };
        block_on(h.store.create_track_request(user, &target, allowance, month, NOW, id, None)).unwrap()
    };
    let stored = || json!([*h.store.track_requests.borrow(), *h.store.track_supporters.borrow()]);
    let refused = |step: &str, plan_id: &'static str, limit: u32, expected: CreateOutcome| {
        let before = stored();
        for mbid in [SONG_B, SONG_C] {
            assert_eq!(create("mem", mbid, plan_id, limit, "req-x"), expected, "{step} {mbid}");
        }
        assert_eq!(stored(), before, "{step}");
    };
    assert_eq!(create("other", SONG_B, "pro", 2, "req-b"), CreateOutcome::Created("req-b".into()));

    assert_eq!(h.store.track_plan_features.borrow()[0].plan_id, "free");
    refused("no plan", "plus", 1, CreateOutcome::NotEligible);
    paid(&h, "mem", "max");
    refused("switched to a plan without requests", "plus", 1, CreateOutcome::NotEligible);
    paid(&h, "mem", "plus");
    assert_eq!(create("mem", SONG_A, "plus", 1, "req-a"), CreateOutcome::Created("req-a".into()));
    refused("unchanged plan, used up", "plus", 1, CreateOutcome::QuotaExhausted { used: 1, limit: 1 });
    refused("switched to a smaller plan", "pro", 2, CreateOutcome::QuotaExhausted { used: 1, limit: 1 });
    h.store.playback_subscriptions.borrow_mut().get_mut("mem").unwrap().paid_through_at_unix = Some(NOW as i64 - 10 * 86_400);
    refused("lapsed plan, used up", "plus", 1, CreateOutcome::NotEligible);
    paid(&h, "mem", "pro");
    assert_eq!(create("mem", SONG_B, "plus", 1, "req-x"), CreateOutcome::Joined("req-b".into()));
    assert_eq!(
        *h.store.track_supporters.borrow(),
        [("req-b", "other"), ("req-a", "mem"), ("req-b", "mem")].map(|(id, user)| (id.to_string(), user.to_string(), NOW))
    );
    assert_eq!(h.store.track_requests.borrow().len(), 2);
}

#[test]
fn an_open_request_without_supporters_is_replaced_only_when_the_new_one_is_stored() {
    use crate::track_requests::{Allowance, CreateOutcome, RequestTarget, TrackRequestRow};
    let service = Allowance::Service { limit: 1 };
    let monthly = Allowance::Monthly { plan_id: "plus".into(), limit: 1 };
    for (user, allowance) in [
        ("admin1", Allowance::Unlimited),
        ("admin1", Allowance::OwnerOnly),
        ("bot", service),
        ("plus1", monthly.clone()),
    ] {
        let h = enabled();
        seed_admin_user(&h, "admin1", "admin@example.com");
        for id in ["bot", "plus1"] {
            seed_user(&h, id, &format!("{id}@example.com"));
        }
        h.store.service_accounts.borrow_mut().insert("bot".into());
        let row = |id: &str, mbid: &str, status: &str| TrackRequestRow {
            id: id.into(),
            kind: "recording".into(),
            mbid: mbid.into(),
            title: "Old".into(),
            artist_name: None,
            status: status.into(),
            created_at: NOW - 9,
            resolved_at: (status != "open").then_some(NOW - 5),
            supporters: 0,
            revision: 3,
        };
        let kept = [row("closed", SONG_A, "declined"), row("elsewhere", SONG_B, "open")];
        *h.store.track_requests.borrow_mut() = [row("empty", SONG_A, "open")].into_iter().chain(kept.clone()).collect();
        h.store.track_job_states.borrow_mut().insert("empty".into(), "failed".into());
        let create = || {
            let target = RequestTarget {
                kind: TargetKind::Recording,
                mbid: SONG_A.into(),
                release_mbid: None,
                place: None,
                unique_place: None,
                title: "New".into(),
                artist_name: Some("Artist".into()),
            };
            let month = crate::track_requests::month_window(NOW);
            block_on(h.store.create_track_request(user, &target, allowance.clone(), month, NOW, "fresh", None)).unwrap()
        };
        let stored = || json!([*h.store.track_requests.borrow(), *h.store.track_supporters.borrow()]);
        let refused = |expected: CreateOutcome| {
            let before = stored();
            assert_eq!(create(), expected, "{allowance:?}");
            assert_eq!(stored(), before, "{allowance:?} {expected:?}");
        };
        h.store.track_shared_audio.borrow_mut().insert(SONG_A.into());
        refused(CreateOutcome::AlreadyAvailable);
        h.store.track_shared_audio.borrow_mut().clear();
        if allowance == monthly {
            refused(CreateOutcome::NotEligible);
            paid(&h, "plus1", "plus");
        }
        if matches!(allowance, Allowance::Monthly { .. } | Allowance::Service { .. }) {
            let spent = ("elsewhere".to_string(), user.to_string(), NOW - 9);
            h.store.track_supporters.borrow_mut().push(spent);
            refused(CreateOutcome::QuotaExhausted { used: 1, limit: 1 });
            h.store.track_supporters.borrow_mut().clear();
        }

        assert_eq!(create(), CreateOutcome::Created("fresh".into()), "{allowance:?}");
        let fresh = TrackRequestRow {
            title: "New".into(),
            artist_name: Some("Artist".into()),
            created_at: NOW,
            revision: 0,
            ..row("fresh", SONG_A, "open")
        };
        let rows: Vec<_> = kept.into_iter().chain([fresh]).collect();
        assert_eq!(stored(), json!([rows, [("fresh", user, NOW)]]), "{allowance:?}");
        assert_eq!(create(), CreateOutcome::AlreadySupporting("fresh".into()), "{allowance:?}");
    }
}

#[test]
fn an_available_track_is_reported_before_an_open_request_for_it() {
    let h = enabled();
    seed_user(&h, "pro1", "pro@example.com");
    let pro = magic_login(&h, "pro@example.com");
    paid(&h, "pro1", "pro");
    assert_eq!(ask(&h, &pro, "recording", SONG_A).status, 201);
    assert_eq!(body(&ask(&h, &pro, "recording", SONG_A))["outcome"], "already_requested");
    let own = ("pro1".to_string(), SONG_A.to_string());
    let available = || {
        let resp = ask(&h, &pro, "recording", SONG_A);
        (resp.status, body(&resp)["message"].clone())
    };
    let expected = (409, json!("already available"));
    h.store.track_own_audio.borrow_mut().insert(own.clone());
    assert_eq!(available(), expected, "own audio");
    h.store.track_own_audio.borrow_mut().remove(&own);
    h.store.track_shared_audio.borrow_mut().insert(SONG_A.into());
    assert_eq!(available(), expected, "shared audio");
    assert_eq!(h.store.track_requests.borrow()[0].status, "open");
    assert_eq!(h.store.track_supporters.borrow().len(), 1);
}

#[test]
fn a_fenced_member_who_lost_eligibility_gets_account_deleting_and_claims_no_slot() {
    let h = enabled();
    seed_user(&h, "plus1", "plus@example.com");
    paid(&h, "plus1", "plus");
    let plus = magic_login(&h, "plus@example.com");
    let binding = binding_of(&h, &plus);
    let refused = |step: &str, status: u16, code: &str| {
        for (method, path, payload) in routes().into_iter().filter(|r| r.0 == "POST") {
            let resp = call(&h, method, &path, payload_of(payload), &plus, Some(&binding));
            assert_eq!((resp.status, body(&resp)["code"].clone()), (status, json!(code)), "{step} {path}");
        }
    };
    h.store.deleting_users.borrow_mut().insert("plus1".into());
    h.store.rate_limit_slots.borrow_mut().clear();
    h.store.playback_subscriptions.borrow_mut().remove("plus1");
    refused("plan lapsed", 409, "account_deleting");
    paid(&h, "plus1", "plus");
    for row in h.store.track_plan_features.borrow_mut().iter_mut() {
        row.enabled = false;
    }
    refused("tier disabled", 409, "account_deleting");
    assert_eq!(track_slots(&h), 0);
    assert!(h.store.track_supporters.borrow().is_empty());
    h.store.deleting_users.borrow_mut().clear();
    refused("not fenced", 403, "forbidden");
    assert_eq!(track_slots(&h), 0);
}

#[test]
fn configured_owner_gate_cannot_be_opened_by_a_paid_plan() {
    let mut h = enabled();
    h.config.track_requests_owner = Some("owner".into());
    seed_user(&h, "plus", "paid@example.test");
    paid(&h, "plus", "plus");
    let member = magic_login(&h, "paid@example.test");
    let other = seed_admin(&h, "other", "other@example.test");
    for cookie in [&member, &other] {
        for (method, path, payload) in routes() {
            assert_eq!(send(&h, method, &path, payload_of(payload), cookie).status, 404, "{path}");
        }
        let retry = json!({"id": "request", "expected_version": 1});
        assert_eq!(send(&h, "POST", "/v1/track-requests/retry", Some(retry), cookie).status, 404);
    }
    assert!(h.store.track_supporters.borrow().is_empty());
    let owner = seed_admin(&h, "owner", "owner@example.test");
    assert_eq!(ask(&h, &owner, "release", RELEASE).status, 201);
    assert_eq!(ask(&h, &owner, "recording", SONG_A).status, 201);
}

#[test]
fn paid_mode_opens_requests_to_paid_members_and_counts_them_down() {
    let mut h = enabled();
    h.config.track_requests_owner = Some("owner".into());
    h.config.track_requests_paid = true;
    seed_user(&h, "plus", "paid@example.test");
    paid(&h, "plus", "plus");
    let member = magic_login(&h, "paid@example.test");
    let summary = |h: &Harness| body(&send(h, "GET", "/v1/me/track-requests", None, &member));
    assert_eq!(summary(&h)["quota"]["remaining"], 1);
    assert_eq!(ask(&h, &member, "recording", SONG_A).status, 201);
    let me = summary(&h);
    assert_eq!((me["quota"]["used"].clone(), me["quota"]["remaining"].clone()), (json!(1), json!(0)));
    assert_eq!(me["requests"][0]["progress"], "queued");
    let spent = ask(&h, &member, "recording", SONG_B);
    assert_eq!((spent.status, body(&spent)["code"].clone()), (402, json!("plan_limit_exceeded")));
    let retry = json!({"id": me["requests"][0]["id"], "expected_version": 1});
    assert_eq!(send(&h, "POST", "/v1/track-requests/retry", Some(retry), &member).status, 404);
}

#[test]
fn paid_mode_keeps_admin_routes_and_owner_limits_with_the_owner() {
    let mut h = enabled();
    h.config.track_requests_owner = Some("owner".into());
    h.config.track_requests_paid = true;
    seed_user(&h, "plus", "paid@example.test");
    paid(&h, "plus", "plus");
    let member = magic_login(&h, "paid@example.test");
    let other = seed_admin(&h, "other", "other@example.test");
    for (method, path, payload) in routes() {
        assert_eq!(send(&h, method, &path, payload_of(payload), &other).status, 404, "{path}");
    }
    let owner = seed_admin(&h, "owner", "owner@example.test");
    let tier = json!({"enabled": true, "monthly_quota": 5, "expected_revision": 0});
    let set = put(&h, "/v1/admin/plan-features/max/track_requests", Some(tier), &owner);
    assert_eq!(set.status, 200, "{}", set.body);
    assert_eq!(ask(&h, &member, "recording", SONG_A).status, 201);
    let shared = ask(&h, &owner, "recording", SONG_A);
    assert_eq!((shared.status, body(&shared)["code"].clone()), (409, json!("conflict")));
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &member));
    let id = me["requests"][0]["id"].as_str().unwrap().to_string();
    h.store.track_job_states.borrow_mut().insert(id, "pulling".into());
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &member));
    assert_eq!(me["requests"][0]["progress"], "fetching");
    let id = me["requests"][0]["id"].as_str().unwrap().to_string();
    h.store.track_job_states.borrow_mut().insert(id, "failed".into());
    seed_user(&h, "plus2", "paid2@example.test");
    paid(&h, "plus2", "plus");
    let later = magic_login(&h, "paid2@example.test");
    let refused = ask(&h, &later, "recording", SONG_A);
    assert_eq!((refused.status, body(&refused)["message"].clone()), (409, json!("could not find this one")));
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &later));
    assert_eq!(me["quota"]["used"], 0);
}

#[test]
fn members_see_four_plain_progress_stages() {
    use crate::track_requests::member_stage;
    assert_eq!(member_stage("open", None), "queued");
    for state in ["queued", "matching"] {
        assert_eq!(member_stage("open", Some(state)), "queued", "{state}");
    }
    for state in ["fetching", "pulling", "ingesting"] {
        assert_eq!(member_stage("open", Some(state)), "fetching", "{state}");
    }
    assert_eq!(member_stage("open", Some("playable")), "ready");
    assert_eq!(member_stage("fulfilled", None), "ready");
    assert_eq!(member_stage("open", Some("waiting")), "queued");
    assert_eq!(member_stage("open", Some("failed")), "not_found");
    assert_eq!(member_stage("open", Some("needs_review")), "not_found");
    assert_eq!(member_stage("declined", Some("fetching")), "not_found");
}

const SEED_KEY: &str = "seed-feed-key-0123456789abcdef0123456789";

fn seed_get(h: &Harness, key: Option<&str>) -> Response {
    let req = Request {
        method: "GET".into(),
        path: "/v1/internal/track-requests".into(),
        cookie: None,
        origin: None,
        authorization: key.map(|k| format!("Bearer {k}")),
        stripe_signature: None,
        body: Vec::new(),
    };
    block_on(handle_with_session_binding(&h.ctx(), &req, None))
}

fn seed_call(h: &Harness, key: Option<&str>, payload: serde_json::Value) -> Response {
    let req = Request {
        method: "POST".into(),
        path: "/v1/internal/track-requests".into(),
        cookie: None,
        origin: None,
        authorization: key.map(|k| format!("Bearer {k}")),
        stripe_signature: None,
        body: payload.to_string().into_bytes(),
    };
    block_on(handle_with_session_binding(&h.ctx(), &req, None))
}

#[test]
fn seed_route_takes_only_the_key_and_queues_idempotently_as_the_owner() {
    let mut h = enabled();
    seed_admin(&h, "admin1", "admin@example.com");
    h.config.track_requests_owner = Some("admin1".into());
    let release = json!({"kind": "release", "mbid": RELEASE});

    assert_eq!(seed_call(&h, Some(SEED_KEY), release.clone()).status, 404);
    h.config.track_requests_seed_key = Some("short".into());
    assert_eq!(seed_call(&h, Some("short"), release.clone()).status, 404);
    h.config.track_requests_seed_key = Some(SEED_KEY.into());

    for key in [None, Some(""), Some("wrong"), Some(&SEED_KEY[..SEED_KEY.len() - 1])] {
        assert_eq!(seed_call(&h, key, release.clone()).status, 404, "{key:?}");
    }
    assert!(h.store.track_requests.borrow().is_empty());

    let first = seed_call(&h, Some(SEED_KEY), release.clone());
    assert_eq!(first.status, 201, "{}", first.body);
    assert_eq!(body(&first)["outcome"], "created");
    let again = seed_call(&h, Some(SEED_KEY), release.clone());
    assert_eq!(again.status, 200, "{}", again.body);
    assert_eq!(body(&again)["outcome"], "already_requested");
    assert_eq!(body(&again)["id"], body(&first)["id"]);
    assert_eq!(h.store.track_requests.borrow().len(), 1);
    let supporters = h.store.track_supporters.borrow();
    assert!(supporters.iter().all(|s| s.1 == "admin1"), "{supporters:?}");
    drop(supporters);

    let song = seed_call(&h, Some(SEED_KEY), json!({"kind": "recording", "mbid": SONG_A}));
    assert_eq!(song.status, 201, "{}", song.body);
    assert_eq!(seed_call(&h, Some(SEED_KEY), json!({"kind": "artist", "mbid": SONG_A})).status, 422);
    assert_eq!(seed_call(&h, Some(SEED_KEY), json!(["release"])).status, 422);
}

fn service_call(h: &Harness, key: Option<&str>, method: &str, path: &str, payload: serde_json::Value) -> Response {
    let req = Request {
        method: method.into(),
        path: path.into(),
        cookie: None,
        origin: None,
        authorization: key.map(|k| format!("Bearer {k}")),
        stripe_signature: None,
        body: if method == "GET" { Vec::new() } else { payload.to_string().into_bytes() },
    };
    block_on(handle_with_session_binding(&h.ctx(), &req, None))
}

#[test]
fn seed_key_issues_and_revokes_a_service_account_credential() {
    const LIST: &str = "/v1/internal/service-credentials";
    const REVOKE: &str = "/v1/internal/service-credentials/revoke";
    let mut h = enabled();
    seed_admin(&h, "admin1", "admin@example.com");
    seed_user(&h, "bot1", "bot@example.com");
    seed_user(&h, "member1", "member@example.com");
    h.store.service_accounts.borrow_mut().insert("bot1".into());
    h.config.track_requests_owner = Some("admin1".into());
    h.config = h.config.with_native_rest_pepper(vec![7u8; 32], 1);
    h.config.track_requests_seed_key = Some(SEED_KEY.into());
    let mint = json!({"user_id": "bot1", "label": "music bot"});

    for key in [None, Some("wrong")] {
        for (method, path) in [("GET", LIST), ("POST", LIST), ("POST", REVOKE)] {
            assert_eq!(service_call(&h, key, method, path, mint.clone()).status, 404, "{method} {path}");
        }
    }
    assert!(h.store.native_credentials.borrow().is_empty());
    let plain = service_call(&h, Some(SEED_KEY), "POST", LIST, json!({"user_id": "member1"}));
    assert_eq!(plain.status, 404);
    let extra = service_call(&h, Some(SEED_KEY), "POST", LIST, json!({"user_id": "bot1", "scopes": ["ingest:submit"]}));
    assert_eq!(extra.status, 422);

    let made = service_call(&h, Some(SEED_KEY), "POST", LIST, mint);
    assert_eq!(made.status, 201, "{}", made.body);
    let made = body(&made);
    assert_eq!(made["scopes"], json!(["library:read", "stream:read", "requests:write"]));
    assert!(made["secret"].as_str().unwrap().starts_with("ntk_"));
    let id = made["id"].as_str().unwrap().to_string();
    assert_eq!(audits_with(&h, &format!("service_credential_created:{id}")), 1);

    let listed = body(&service_call(&h, Some(SEED_KEY), "GET", LIST, json!(null)));
    assert_eq!(listed["accounts"][0]["user_id"], "bot1");
    assert_eq!(listed["accounts"][0]["credentials"][0]["id"], id.as_str());
    assert!(!listed.to_string().contains("secret"));

    let gone = service_call(&h, Some(SEED_KEY), "POST", REVOKE, json!({"user_id": "bot1", "id": id}));
    assert_eq!(gone.status, 200, "{}", gone.body);
    let listed = body(&service_call(&h, Some(SEED_KEY), "GET", LIST, json!(null)));
    assert!(listed["accounts"][0]["credentials"][0]["revoked_at"].is_u64());
    assert_eq!(audits_with(&h, &format!("service_credential_revoked:{id}")), 1);
    let foreign = service_call(&h, Some(SEED_KEY), "POST", REVOKE, json!({"user_id": "member1", "id": id}));
    assert_eq!(foreign.status, 404);
}

#[test]
fn seed_key_retries_an_owner_request_at_its_listed_version() {
    const RETRY: &str = "/v1/internal/track-requests/retry";
    let mut h = enabled();
    seed_admin(&h, "admin1", "admin@example.com");
    h.config.track_requests_owner = Some("admin1".into());
    h.config.track_requests_seed_key = Some(SEED_KEY.into());
    let id = "TBai9OqowJvdwANTzLjAIg";
    let ask = |key, version| {
        let body = json!({"id": id, "expected_version": version});
        service_call(&h, key, "POST", RETRY, body)
    };
    assert_eq!(ask(None, 7).status, 404);
    assert_eq!(ask(Some("wrong"), 7).status, 404);
    assert!(h.store.fulfilment_retries.borrow().is_empty());
    assert_eq!(ask(Some(SEED_KEY), 8).status, 409);
    assert_eq!(ask(Some(SEED_KEY), 7).status, 200);
    let retries = h.store.fulfilment_retries.borrow();
    assert_eq!(*retries, [("admin1".to_string(), id.to_string(), 7)]);
}

#[test]
fn seed_route_refuses_a_non_admin_owner_and_is_rate_limited() {
    let mut h = enabled();
    seed_user(&h, "member1", "member@example.com");
    h.config.track_requests_owner = Some("member1".into());
    h.config.track_requests_seed_key = Some(SEED_KEY.into());
    let song = json!({"kind": "recording", "mbid": SONG_A});
    assert_eq!(seed_call(&h, Some(SEED_KEY), song.clone()).status, 404);
    assert_eq!(seed_call(&h, Some(SEED_KEY), json!(["release"])).status, 404);

    let h = enabled();
    seed_admin(&h, "admin1", "admin@example.com");
    let mut h = h;
    h.config.track_requests_owner = Some("admin1".into());
    h.config.track_requests_seed_key = Some(SEED_KEY.into());
    for _ in 0..30 {
        assert_ne!(seed_call(&h, Some(SEED_KEY), song.clone()).status, 429);
    }
    assert_eq!(seed_call(&h, Some(SEED_KEY), song).status, 429);
}

#[test]
fn seed_status_lists_the_owner_requests_for_the_key_only() {
    let mut h = enabled();
    seed_admin(&h, "admin1", "admin@example.com");
    h.config.track_requests_owner = Some("admin1".into());
    h.config.track_requests_seed_key = Some(SEED_KEY.into());
    assert_eq!(seed_call(&h, Some(SEED_KEY), json!({"kind": "release", "mbid": RELEASE})).status, 201);

    for key in [None, Some("wrong")] {
        assert_eq!(seed_get(&h, key).status, 404, "{key:?}");
    }
    let listed = seed_get(&h, Some(SEED_KEY));
    assert_eq!(listed.status, 200, "{}", listed.body);
    let requests = body(&listed)["requests"].clone();
    assert_eq!(requests.as_array().map(Vec::len), Some(1));
    assert_eq!(requests[0]["mbid"], RELEASE);
    assert!(requests[0].get("revision").is_none());
    assert_eq!(requests[0]["progress"], "queued");
}

fn key_call(h: &Harness, key: &str, method: &str, path: &str, payload: Option<serde_json::Value>) -> Response {
    let req = Request {
        method: method.into(),
        path: path.into(),
        cookie: None,
        origin: None,
        authorization: Some(format!("Bearer {key}")),
        stripe_signature: None,
        body: payload.map(|b| b.to_string().into_bytes()).unwrap_or_default(),
    };
    block_on(handle(&h.ctx(), &req))
}

fn mint_key(h: &Harness, cookie: &str, scope: &str) -> String {
    let minted = mint_call(h, cookie, json!({"scopes": [scope], "ttl_secs": 3600}));
    assert_eq!(minted.status, 201, "{}", minted.body);
    mint_secret(&body(&minted))
}

#[test]
fn a_service_key_files_and_reads_requests_as_its_own_account() {
    let mut h = enabled();
    h.config = h.config.with_native_rest_pepper(vec![7u8; 32], 1);
    h.config.track_requests_owner = Some("owner".into());
    let owner = seed_admin(&h, "owner", "owner@example.test");
    seed_user(&h, "bot", "bot@example.test");
    seed_user(&h, "plain", "plain@example.test");
    h.store.service_accounts.borrow_mut().insert("bot".into());
    let bot_cookie = magic_login(&h, "bot@example.test");
    let plain_cookie = magic_login(&h, "plain@example.test");
    let key = mint_key(&h, &bot_cookie, "requests:write");
    let plain_key = mint_key(&h, &plain_cookie, "requests:write");
    let read_key = mint_key(&h, &bot_cookie, "library:read");
    let ask = json!({"kind": "recording", "mbid": SONG_A});

    assert_eq!(ask_bound(&h, &owner, Some(&binding_of(&h, &owner)), "recording", SONG_A).status, 201);
    let joined = key_call(&h, &key, "POST", "/v1/track-requests", Some(ask.clone()));
    assert_eq!((joined.status, body(&joined)["outcome"].clone()), (200, json!("joined")), "{}", joined.body);
    let again = key_call(&h, &key, "POST", "/v1/track-requests", Some(ask.clone()));
    assert_eq!((again.status, body(&again)["outcome"].clone()), (200, json!("already_requested")));
    assert_eq!(h.store.track_supporters.borrow().iter().filter(|s| s.1 == "bot").count(), 1);

    let listed = body(&key_call(&h, &key, "GET", "/v1/me/track-requests", None));
    assert_eq!(listed["session_binding"], serde_json::Value::Null);
    assert_eq!(listed["requests"][0]["mbid"], SONG_A);
    assert_eq!(listed["requests"][0]["progress"], "queued");

    assert_eq!(key_call(&h, &read_key, "POST", "/v1/track-requests", Some(ask.clone())).status, 403);
    assert_eq!(key_call(&h, &plain_key, "POST", "/v1/track-requests", Some(ask)).status, 404);
    assert_eq!(key_call(&h, &key, "POST", "/v1/track-requests/search", Some(json!({"query": "fixture"}))).status, 404);
}

#[test]
fn a_service_key_is_charged_against_its_monthly_allowance() {
    let mut h = enabled();
    h.config = h.config.with_native_rest_pepper(vec![7u8; 32], 1);
    h.config.track_requests_owner = Some("owner".into());
    seed_user(&h, "bot", "bot@example.test");
    h.store.service_accounts.borrow_mut().insert("bot".into());
    let key = mint_key(&h, &magic_login(&h, "bot@example.test"), "requests:write");
    let ask = |h: &Harness, mbid: &str| key_call(h, &key, "POST", "/v1/track-requests", Some(json!({"kind": "recording", "mbid": mbid})));
    h.config.service_account_requests = 1;
    assert_eq!(ask(&h, SONG_A).status, 201);
    assert_eq!(ask(&h, SONG_A).status, 200, "asking again spends nothing");
    let refused = ask(&h, SONG_B);
    assert_eq!((refused.status, body(&refused)["code"].clone()), (402, json!("plan_limit_exceeded")));
    let quota = body(&key_call(&h, &key, "GET", "/v1/me/track-requests", None))["quota"].clone();
    assert_eq!((quota["limit"].clone(), quota["used"].clone()), (json!(1), json!(1)));
    h.config.service_account_requests = crate::track_requests::UNLIMITED;
    assert_eq!(ask(&h, SONG_B).status, 201);
}

fn live_bot() -> (Harness, String) {
    let mut h = enabled();
    h.config = h.config.with_native_rest_pepper(vec![7u8; 32], 1);
    h.config.track_requests_owner = Some("owner".into());
    seed_user(&h, "bot", "bot@example.test");
    h.store.service_accounts.borrow_mut().insert("bot".into());
    let key = mint_key(&h, &magic_login(&h, "bot@example.test"), "requests:write");
    (h, key)
}

fn confirmed() -> crate::request_fulfilment::LiveMatch {
    use crate::request_fulfilment::{Candidate, Chosen, LiveMatch};
    LiveMatch::Confirmed(Box::new(Chosen {
        candidate: Candidate {
            source_id: "t1".into(),
            album: Some("Album".into()),
            duration_ms: Some(200_000),
            ..Candidate::default()
        },
        release_mbid: None,
        recording_mbid: Some(SONG_A.into()),
        by_barcode: false,
    }))
}

fn live(h: &Harness, key: &str, mbid: &str) -> Response {
    key_call(h, key, "POST", "/v1/live-requests", Some(json!({"mbid": mbid})))
}

#[test]
fn a_live_request_is_charged_once_and_starts_one_fetch() {
    use crate::request_fulfilment::LiveStart;
    let (mut h, key) = live_bot();
    h.config.service_account_requests = 1;
    *h.store.live_match.borrow_mut() = Some(confirmed());
    *h.store.live_start.borrow_mut() = Some(LiveStart::Started);
    let first = live(&h, &key, SONG_A);
    assert_eq!(first.status, 200, "{}", first.body);
    let said = body(&first);
    assert_eq!((said["status"].clone(), said["track"]["id"].clone()), (json!("live"), json!(SONG_A)));
    let track = said["track"].clone();
    assert_eq!((track["title"].clone(), track["album"].clone()), (json!("Song A"), json!("Album")));
    assert_eq!(track["duration_ms"], 200_000);
    let id = said["request_id"].as_str().unwrap().to_string();
    assert_eq!(*h.store.live_started.borrow(), vec![id.clone()]);
    assert_eq!(h.store.track_supporters.borrow().iter().filter(|s| s.1 == "bot").count(), 1);

    let again = body(&live(&h, &key, SONG_A));
    assert_eq!((again["status"].clone(), again["request_id"].clone()), (json!("live"), json!(id)));
    assert_eq!(h.store.track_supporters.borrow().len(), 1, "asking again spends nothing");
    let spent = live(&h, &key, SONG_B);
    assert_eq!((spent.status, body(&spent)["code"].clone()), (402, json!("plan_limit_exceeded")));
    assert_eq!(h.store.live_started.borrow().len(), 2);
}

#[test]
fn a_track_nothing_confirms_is_not_available_and_costs_nothing() {
    use crate::request_fulfilment::LiveMatch;
    let (h, key) = live_bot();
    *h.store.live_match.borrow_mut() = Some(LiveMatch::NotAvailable);
    let said = live(&h, &key, SONG_A);
    assert_eq!((said.status, body(&said)), (200, json!({"status": "not_available"})));
    assert!(h.store.track_supporters.borrow().is_empty() && h.store.live_started.borrow().is_empty());
    *h.store.live_match.borrow_mut() = Some(LiveMatch::SourceDown);
    assert_eq!(live(&h, &key, SONG_A).status, 503);
    assert!(h.store.track_supporters.borrow().is_empty());
}

#[test]
fn a_track_already_in_the_library_plays_normally_and_costs_nothing() {
    let (h, key) = live_bot();
    h.store.track_own_audio.borrow_mut().insert(("bot".into(), SONG_A.into()));
    let said = body(&live(&h, &key, SONG_A));
    assert_eq!((said["status"].clone(), said["track"]["title"].clone()), (json!("available"), json!("Song A")));
    assert!(h.store.track_supporters.borrow().is_empty());
}

#[test]
fn a_track_the_library_has_but_the_account_lacks_is_admitted_not_fetched_again() {
    use crate::request_fulfilment::Admission;
    let (h, key) = live_bot();
    *h.store.live_match.borrow_mut() = Some(confirmed());
    *h.store.live_admission.borrow_mut() = Some(Admission::Admitted);
    let said = body(&live(&h, &key, SONG_A));
    assert_eq!((said["status"].clone(), said["track"]["id"].clone()), (json!("available"), json!(SONG_A)));
    h.store.live_admitted_unplayable.set(true);
    assert_eq!(body(&live(&h, &key, SONG_B)), json!({"status": "not_available"}));
    *h.store.live_admission.borrow_mut() = Some(Admission::Unadmittable);
    assert_eq!(body(&live(&h, &key, SONG_C)), json!({"status": "not_available"}));
    assert!(h.store.track_supporters.borrow().is_empty() && h.store.live_started.borrow().is_empty());
}

#[test]
fn a_start_the_source_refuses_declines_the_request_it_made() {
    use crate::request_fulfilment::LiveStart;
    let (h, key) = live_bot();
    *h.store.live_match.borrow_mut() = Some(confirmed());
    *h.store.live_start.borrow_mut() = Some(LiveStart::SourceDown);
    assert_eq!(live(&h, &key, SONG_A).status, 503);
    *h.store.live_start.borrow_mut() = Some(LiveStart::NotAvailable);
    assert_eq!(body(&live(&h, &key, SONG_B)), json!({"status": "not_available"}));
    let ids: Vec<_> = h.store.track_requests.borrow().iter().map(|r| r.id.clone()).collect();
    assert_eq!(*h.store.live_declined.borrow(), ids);
}

#[test]
fn only_a_service_key_may_ask_for_a_live_track() {
    let (h, _) = live_bot();
    seed_user(&h, "plain", "plain@example.test");
    let plain = magic_login(&h, "plain@example.test");
    let key = mint_key(&h, &plain, "requests:write");
    let read = mint_key(&h, &magic_login(&h, "bot@example.test"), "library:read");
    *h.store.live_match.borrow_mut() = Some(confirmed());
    assert_eq!(live(&h, &key, SONG_A).status, 404);
    assert_eq!(live(&h, &read, SONG_A).status, 403);
    let cookie = h.call_full("POST", "/v1/live-requests", Some(json!({"mbid": SONG_A}).to_string()), Some(plain), Some(ORIGIN));
    assert_eq!(cookie.status, 404);
    assert!(h.store.live_started.borrow().is_empty());
}

#[test]
fn a_page_opened_before_the_album_played_is_answered_with_the_album_not_a_request() {
    const OTHER: &str = "7a1c0e1e-0000-4000-8000-000000000003";
    let mut h = enabled();
    seed_user(&h, "pro1", "pro@example.com");
    paid(&h, "pro1", "pro");
    let pro = magic_login(&h, "pro@example.com");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let policy = json!({"owner_user_id": "owner", "invite_ids": [1], "expires_at": 4_000_000_000u64});
    h.config.private_listening = crate::private_listening::PrivateListening::parse(&policy.to_string());
    h.store.browser_playback_armed.set(true);
    let mirror = (TargetKind::Release, "Fixture Album, other edition".to_string());
    h.store.track_mirror.borrow_mut().insert(OTHER.into(), mirror);
    let publish = |recording: &str, release: &str| {
        let number = match recording { SONG_A => 1, SONG_B => 2, _ => 3 };
        let copy = crate::catalogue::Audio {
            release: Some(release.into()), position: Some((1, number)), track_id: Some("copy".into()),
        };
        h.store.browser_playable.borrow_mut().push((recording.to_string(), copy));
    };

    // Part of the album, with the rest only on another edition, is not this album.
    publish(SONG_A, RELEASE);
    publish(SONG_B, RELEASE);
    publish(SONG_C, OTHER);
    assert_eq!(ask(&h, &admin, "release", RELEASE).status, 201);
    assert_eq!(ask(&h, &admin, "release", OTHER).status, 201);

    // Once every position plays from this release, an old page's request gets the album instead.
    publish(SONG_C, RELEASE);
    let requests = h.store.track_requests.borrow().len();
    for (kind, mbid) in [("release", RELEASE), ("recording", SONG_C)] {
        let answer = ask(&h, &pro, kind, mbid);
        assert_eq!(
            (answer.status, body(&answer)["message"].clone()),
            (409, json!("already available")),
            "{kind}"
        );
    }
    assert_eq!(h.store.track_requests.borrow().len(), requests);
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &pro));
    assert_eq!(me["quota"]["used"], 0);

    // A song picked on another edition is asked for there, even though this album plays it.
    h.store.track_on_release.borrow_mut().extend([(SONG_A.to_string(), OTHER.to_string())]);
    let payload = json!({"kind": "recording", "mbid": SONG_A, "release_mbid": OTHER});
    let picked = send(&h, "POST", "/v1/track-requests", Some(payload), &pro);
    assert_eq!(picked.status, 201, "{}", picked.body);
}

const GROUP: &str = "7a1c0e1e-0000-4000-8000-000000000009";

/// The owner's ready album, whose page has an edition per `(release, songs)`.
fn ready_album(editions: &[(&str, &[&str])]) -> (Harness, String) {
    let mut h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    h.config.private_listening = crate::private_listening::PrivateListening::parse(
        &json!({"owner_user_id":"admin1", "invite_ids":[1], "expires_at":NOW+3600}).to_string(),
    );
    h.config.request_follow_ups = true;
    h.store.browser_playback_armed.set(true);
    let id = body(&ask(&h, &admin, "release", RELEASE))["id"].as_str().unwrap().to_owned();
    h.store.track_job_states.borrow_mut().insert(id, "playable".into());
    let editions: Vec<_> = editions.iter().map(|(release, songs)| {
        let tracks: Vec<_> = songs.iter().enumerate().map(|(n, song)| json!({
            "mbid": song, "title": "Song", "medium_no": 1, "track_no": n + 1,
            "release_mbid": release, "available": false
        })).collect();
        json!({"release": release, "title": "Album", "countries": [], "tracks": tracks})
    }).collect();
    h.store.group_pages.borrow_mut().push(serde_json::from_value(json!({
        "album": {"mbid": GROUP, "title": "Album", "art_url": "/art"},
        "editions": editions
    })).unwrap());
    (h, admin)
}

fn publish(h: &Harness, song: &str, release: &str) {
    let pages = h.store.group_pages.borrow();
    let position = pages.iter().flat_map(|page| &page.editions)
        .find(|e| e.release == release)
        .and_then(|e| e.tracks.iter().find(|t| t.mbid == song))
        .map_or((1, 1), |t| (t.medium_no, t.track_no));
    h.store.browser_playable.borrow_mut().push((song.into(), crate::catalogue::Audio {
        release: Some(release.into()), track_id: Some("copy".into()), position: Some(position),
    }));
}

fn publish_at(h: &Harness, position: (i16, i16)) {
    h.store.browser_playable.borrow_mut().push((SONG_A.into(), crate::catalogue::Audio {
        release: Some(RELEASE.into()), track_id: Some(format!("copy-{position:?}")), position: Some(position),
    }));
}

fn picked(h: &Harness, cookie: &str) -> (bool, Vec<bool>) {
    let resp = send(h, "POST", "/v1/track-requests/release", Some(json!({"mbid": RELEASE})), cookie);
    assert_eq!(resp.status, 200, "{}", resp.body);
    let picker = body(&resp);
    let tracks = picker["tracks"].as_array().unwrap().iter().map(|t| t["available"].as_bool().unwrap());
    (picker["release"]["available"].as_bool().unwrap(), tracks.collect())
}

#[test]
fn exact_position_picker_and_list_agree_on_each_repeat() {
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A, SONG_A])]);
    assert_eq!(picked(&h, &admin), (false, vec![false, false]));
    publish_at(&h, (1, 1));
    assert_eq!(shown(&h, &admin), says("queued", true));
    assert_eq!(picked(&h, &admin), (false, vec![true, false]));
    publish_at(&h, (1, 2));
    assert_eq!(picked(&h, &admin), (true, vec![true, true]));
    assert_eq!(shown(&h, &admin), ("ready".into(), None));
}

#[test]
fn exact_position_admission_cannot_count_a_spare_copy() {
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A, SONG_A])]);
    publish_at(&h, (1, 1));
    publish_at(&h, (1, 3));
    let retry = ask(&h, &admin, "release", RELEASE);
    assert_eq!(retry.status, 200, "{}", retry.body);
    assert_eq!(body(&retry)["outcome"], "already_requested");
    publish_at(&h, (1, 2));
    let complete = ask(&h, &admin, "release", RELEASE);
    assert_eq!(complete.status, 409);
    assert_eq!(body(&complete)["message"], "already available");
    assert_eq!(h.store.track_supporters.borrow().len(), 1);
}

#[test]
fn exact_position_is_required_for_a_single_too() {
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A])]);
    publish_at(&h, (2, 3));
    assert_eq!(shown(&h, &admin), says("queued", false));
    assert_eq!(picked(&h, &admin), (false, vec![false]));
    assert_eq!(ask(&h, &admin, "release", RELEASE).status, 200);

    publish_at(&h, (1, 1));
    assert_eq!(shown(&h, &admin), ("ready".into(), None));
    assert_eq!(picked(&h, &admin), (true, vec![true]));
}

#[test]
fn exact_position_admission_resolves_a_unique_release_only_pick() {
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A])]);
    h.store.track_on_release.borrow_mut().insert((SONG_A.into(), RELEASE.into()));
    let song = || send(&h, "POST", "/v1/track-requests", Some(json!({
        "kind": "recording", "mbid": SONG_A, "release_mbid": RELEASE,
    })), &admin);
    publish_at(&h, (2, 3));
    assert_eq!(song().status, 201);
    publish_at(&h, (1, 1));
    assert_eq!(song().status, 409);
}

#[test]
fn release_only_request_accepts_either_repeat_on_the_chosen_edition() {
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A, SONG_A])]);
    h.store.track_on_release.borrow_mut().insert((SONG_A.into(), RELEASE.into()));
    let song = || send(&h, "POST", "/v1/track-requests", Some(json!({
        "kind": "recording", "mbid": SONG_A, "release_mbid": RELEASE,
    })), &admin);
    publish(&h, SONG_A, "sibling");
    assert_eq!(song().status, 201);
    publish_at(&h, (1, 2));
    assert_eq!(song().status, 409);
}

fn follow_up(h: &Harness, mbid: &str, stage: Option<&str>) {
    h.store.follow_up_stages.borrow_mut().insert(mbid.into(), stage.map(Into::into));
}

/// What the list says of the album, and whether it can be opened.
fn shown(h: &Harness, cookie: &str) -> (String, Option<bool>) {
    let list = body(&send(h, "GET", "/v1/me/track-requests", None, cookie));
    let row = &list["requests"][0];
    (row["progress"].as_str().unwrap().to_owned(), row["playable"].as_bool())
}

fn says(progress: &str, playable: bool) -> (String, Option<bool>) {
    (progress.to_owned(), Some(playable))
}

#[test]
fn request_fulfilment_only_shows_ready_when_the_member_can_play_the_edition() {
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A, SONG_B]), ("sibling", &[SONG_A, SONG_B])]);
    publish(&h, SONG_A, "sibling");
    publish(&h, SONG_B, "sibling");
    assert_eq!(shown(&h, &admin), says("queued", true));
    publish(&h, SONG_A, RELEASE);
    h.store.track_shared_audio.borrow_mut().insert(RELEASE.into());
    let queue = body(&send(&h, "GET", "/v1/admin/track-requests", None, &admin));
    assert_eq!(queue["requests"][0]["status"], "open");
    assert_eq!(picked(&h, &admin), (false, vec![true, false]));
    assert_eq!(ask(&h, &admin, "release", RELEASE).status, 200);
    // Historical rows fulfilled by a partial sweep still need the listener's playback check.
    h.store.track_requests.borrow_mut()[0].status = "fulfilled".into();
    h.store.track_job_states.borrow_mut().clear();
    assert_eq!(shown(&h, &admin), says("queued", true));
    publish(&h, SONG_B, "outside");
    assert_eq!(shown(&h, &admin), says("queued", true), "only this release's own copy counts");
    publish(&h, SONG_B, RELEASE);
    assert_eq!(shown(&h, &admin), ("ready".into(), None));
    assert_eq!(h.store.track_supporters.borrow().len(), 1);
}

#[test]
fn request_fulfilment_promises_an_edition_only_while_a_follow_up_is_planned() {
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A, SONG_B]), ("sibling", &[SONG_A, SONG_B])]);
    publish(&h, SONG_A, "sibling");
    publish(&h, SONG_B, "sibling");
    for (stage, expected) in [
        (Some("queued"), "queued"),
        (Some("fetching"), "fetching"),
        // Not on the source, or another tracklist: nothing more is coming.
        (None, "incomplete"),
    ] {
        follow_up(&h, RELEASE, stage);
        assert_eq!(shown(&h, &admin), says(expected, true), "{stage:?}");
    }
}

#[test]
fn request_fulfilment_keeps_an_album_open_when_one_of_its_twelve_songs_cannot_be_had() {
    let songs: Vec<String> = (1..=12).map(|n| format!("7a1c0e1e-0000-4000-8000-0000000001{n:02}")).collect();
    let songs: Vec<&str> = songs.iter().map(String::as_str).collect();
    let (mut h, admin) = ready_album(&[(RELEASE, &songs)]);
    songs[..11].iter().for_each(|song| publish(&h, song, RELEASE));
    assert_eq!(shown(&h, &admin), says("queued", true), "the check has yet to look");
    follow_up(&h, songs[11], None);
    assert_eq!(shown(&h, &admin), says("incomplete", true));
    h.store.follow_up_stages.borrow_mut().clear();
    h.config.request_follow_ups = false;
    assert_eq!(shown(&h, &admin), says("incomplete", true), "the check can queue nothing");
}

#[test]
fn request_fulfilment_counts_each_song_of_an_edition_once_for_itself() {
    // The first and third song share their title, as on an album with a stereo and a mono disc.
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A, SONG_B, SONG_C])]);
    publish(&h, SONG_A, RELEASE);
    publish(&h, SONG_B, RELEASE);
    follow_up(&h, SONG_C, None);
    assert_eq!(shown(&h, &admin), says("incomplete", true));
}

#[test]
fn request_fulfilment_links_an_album_only_when_some_edition_plays() {
    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A]), ("sibling", &[SONG_B])]);
    follow_up(&h, SONG_A, None);
    assert_eq!(shown(&h, &admin), says("incomplete", false));
    follow_up(&h, RELEASE, None);
    publish(&h, SONG_A, "outside");
    assert_eq!(shown(&h, &admin), says("incomplete", false), "no page of this album plays it");
    publish(&h, SONG_B, "sibling");
    assert_eq!(shown(&h, &admin), says("incomplete", true));
    h.store.group_editions_fail.set(true);
    assert_eq!(shown(&h, &admin), says("incomplete", true), "an unread album promises nothing");
}

#[test]
fn request_fulfilment_keeps_the_link_of_an_edition_without_a_track_list() {
    let (h, admin) = ready_album(&[("sibling", &[SONG_A])]);
    assert_eq!(shown(&h, &admin), says("incomplete", true), "nobody can tell what plays");
    publish(&h, SONG_A, "sibling");
    assert_eq!(shown(&h, &admin), says("incomplete", true), "a sibling never makes it ready");

    let (h, admin) = ready_album(&[(RELEASE, &[SONG_A]), ("sibling", &[SONG_B])]);
    publish(&h, SONG_A, RELEASE);
    assert_eq!(shown(&h, &admin), ("ready".into(), None));
}

/// What the owner's list says of `RELEASE` when `mirror` holds its album and the owner has
/// `copies`, as `(song, release)`. The follow-up for `SONG_A` found nothing.
#[cfg(feature = "postgres-tests")]
pub(crate) async fn listed_on(
    mirror: tokio_postgres::Client,
    copies: &[(&str, &str)],
) -> (tokio_postgres::Client, String, Option<bool>) {
    let (mut h, admin) = ready_album(&[]);
    h.store.mirror = Some(mirror);
    copies.iter().for_each(|(song, release)| publish(&h, song, release));
    follow_up(&h, SONG_A, None);
    let req = Request {
        method: "GET".into(),
        path: "/v1/me/track-requests".into(),
        cookie: Some(admin.clone()),
        origin: Some(ORIGIN.into()),
        authorization: None,
        stripe_signature: None,
        body: Vec::new(),
    };
    let binding = binding_of(&h, &admin);
    let list = body(&handle_with_session_binding(&h.ctx(), &req, Some(&binding)).await);
    let row = &list["requests"][0];
    let (progress, playable) = (row["progress"].as_str().unwrap().to_owned(), row["playable"].as_bool());
    (h.store.mirror.take().unwrap(), progress, playable)
}

#[test]
fn request_fulfilment_never_promises_a_member_what_only_the_owner_can_play() {
    let (mut h, _) = ready_album(&[(RELEASE, &[SONG_A])]);
    publish(&h, SONG_A, RELEASE);
    seed_user(&h, "member1", "member@example.com");
    let cohort = h.config.private_listening.take();
    let member = magic_login(&h, "member@example.com");
    h.config.private_listening = cohort;
    h.config.track_requests_paid = true;
    paid(&h, "member1", "plus");
    let id = h.store.track_requests.borrow()[0].id.clone();
    h.store.track_supporters.borrow_mut().push((id, "member1".into(), NOW));
    h.store.plays_nothing.borrow_mut().insert("member1".into());
    // The check sees a complete album, so it queues nothing for this member.
    assert_eq!(shown(&h, &member), says("incomplete", false));
}
