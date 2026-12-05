use super::*;
use crate::track_requests::{PlanFeatureRow, TargetKind};
use serde_json::json;

const RELEASE: &str = "7a1c0e1e-0000-4000-8000-000000000001";
const SONG_A: &str = "7a1c0e1e-0000-4000-8000-0000000000a1";
const SONG_B: &str = "7a1c0e1e-0000-4000-8000-0000000000b1";
const SONG_C: &str = "7a1c0e1e-0000-4000-8000-0000000000c1";

/// Every route of the surface, with a body that would otherwise pass.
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
        (
            "POST",
            "/v1/track-requests/notices/dismiss".into(),
            Some(json!({"id": "req"}).to_string()),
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

/// Flag on, seeded plan features and a small mirror.
fn enabled() -> Harness {
    let mut h = harness();
    h.config.track_requests = true;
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

/// Every track-request route needs the page's session binding.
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

/// The binding the session endpoint hands this cookie's page.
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

    // Anonymous: the generic auth failure, never a store read.
    let anon = h.call_full("GET", "/v1/me/track-requests", None, None, None);
    assert_eq!(anon.status, 401, "{}", anon.body);

    // No subscription, or a plan whose feature is switched off.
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
    // A lapsed subscription is not entitled.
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

    // Admins need no plan and have no limit.
    let me = send(&h, "GET", "/v1/me/track-requests", None, &admin);
    assert_eq!(body(&me)["eligible"], true);
    assert_eq!(body(&me)["quota"]["limit"], serde_json::Value::Null);

    // A presented bearer never reaches member routes.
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
    // Mutations need the exact origin.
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

    // Plus (quota 1) is spent: the plan-limit wire, nothing written.
    let refused = ask(&h, &plus, "recording", SONG_B);
    assert_eq!(refused.status, 402, "{}", refused.body);
    assert_eq!(body(&refused)["code"], "plan_limit_exceeded");
    assert_eq!(body(&refused)["upgrade_url"], "/pricing");
    assert!(refused
        .extra_headers
        .contains(&("x-plan-limit".into(), "track_requests_month=1".into())));
    assert!(refused
        .extra_headers
        .contains(&("x-plan-reset".into(), "next-utc-month".into())));
    // Re-asking for what they already support costs nothing.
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

    // Pro (quota 2): joining the open request spends one unit.
    let joined = ask(&h, &pro, "recording", SONG_A);
    assert_eq!(
        (joined.status, body(&joined)["id"].clone()),
        (200, json!(id))
    );
    assert_eq!(body(&joined)["outcome"], "joined");
    assert_eq!(ask(&h, &pro, "release", RELEASE).status, 201);
    assert_eq!(ask(&h, &pro, "recording", SONG_B).status, 402);
    assert_eq!(h.store.track_requests.borrow().len(), 2);

    // Admins: unlimited.
    for song in [SONG_B, SONG_C] {
        assert_eq!(ask(&h, &admin, "recording", song).status, 201);
    }

    // Validation, unknown mirror ids and already-available targets.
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
fn release_view_marks_availability_and_request_state() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    h.store
        .track_shared_audio
        .borrow_mut()
        .insert(SONG_B.to_string());
    assert_eq!(ask(&h, &admin, "recording", SONG_A).status, 201);

    let search = send(
        &h,
        "POST",
        "/v1/track-requests/search",
        Some(json!({"query": " album "})),
        &admin,
    );
    assert_eq!(search.status, 200, "{}", search.body);
    assert_eq!(body(&search)["releases"][0]["mbid"], RELEASE);
    let short = send(
        &h,
        "POST",
        "/v1/track-requests/search",
        Some(json!({"query": "a b"})),
        &admin,
    );
    assert_eq!(short.status, 422);

    let view = send(
        &h,
        "POST",
        "/v1/track-requests/release",
        Some(json!({"mbid": RELEASE})),
        &admin,
    );
    assert_eq!(view.status, 200, "{}", view.body);
    let view = body(&view);
    assert_eq!(view["release"]["title"], "Fixture Album");
    assert_eq!(view["release"]["available"], false);
    let track = |mbid: &str| {
        view["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["recording_mbid"] == mbid)
            .unwrap()
            .clone()
    };
    assert_eq!(track(SONG_A)["request_status"], "open");
    assert_eq!(track(SONG_A)["supporting"], true);
    assert_eq!(track(SONG_A)["open_request"], true);
    assert_eq!(track(SONG_B)["available"], true);
    assert_eq!(track(SONG_C)["request_status"], serde_json::Value::Null);
    let unknown = send(
        &h,
        "POST",
        "/v1/track-requests/release",
        Some(json!({"mbid": SONG_A})),
        &admin,
    );
    assert_eq!(unknown.status, 404);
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

    // Members see the admin namespace as the unknown path.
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

    let item = format!("/v1/admin/track-requests/{id}");
    let bad = put(&h, &item, Some(json!({"status": "done", "expected_status": "open", "expected_revision": 0})), &admin);
    assert_eq!(bad.status, 422);
    // Positional arrays are not the object contract.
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
    // The member sees the outcome.
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &plus));
    assert_eq!(me["requests"][0]["status"], "declined");

    // Auto-fulfil: shared audio lands, the next queue read sweeps.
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
    // Decline, reopen and the sweep each bumped the revision.
    assert_eq!(queue["requests"][0]["revision"], 3);

    // Plan features: list, write, validation.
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
    // Switching a tier off removes eligibility immediately.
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
    // A deletion-fenced admin's queue read is the plain 404 and sweeps
    // nothing: an open request whose shared audio has landed stays open
    // at its revision.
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

fn put_bound(h: &Harness, path: &str, payload: Option<serde_json::Value>, cookie: &str, binding: Option<&str>) -> Response {
    call(h, "PUT", path, payload, cookie, binding)
}

#[test]
fn admin_writes_need_the_page_binding_and_the_expected_status() {
    let h = enabled();
    let first = seed_admin(&h, "admin1", "admin@example.com");
    let id = body(&ask(&h, &first, "recording", SONG_A))["id"]
        .as_str()
        .unwrap()
        .to_string();
    let queue = send(&h, "GET", "/v1/admin/track-requests", None, &first);
    let captured = body(&queue)["session_binding"].as_str().unwrap().to_string();
    // A replacement session for the same admin gets a new binding.
    let replaced = magic_login(&h, "admin@example.com");
    let item = format!("/v1/admin/track-requests/{id}");
    let status = json!({"status": "declined", "expected_status": "open", "expected_revision": 0});
    let plan = "/v1/admin/plan-features/plus/track_requests";
    let feature = json!({"enabled": false, "monthly_quota": 9, "expected_revision": 0});
    for binding in [None, Some(captured.as_str()), Some("not-a-binding")] {
        for (path, payload) in [(&item, &status), (&plan.to_string(), &feature)] {
            let refused = put_bound(&h, path, Some(payload.clone()), &replaced, binding);
            assert_eq!(refused.status, 412, "{path}: {}", refused.body);
            assert_eq!(body(&refused)["error"], "session binding mismatch");
        }
    }
    // A stale expected status is a conflict: nothing written or audited.
    let stale = json!({"status": "declined", "expected_status": "fulfilled", "expected_revision": 0});
    let refused = put(&h, &item, Some(stale), &replaced);
    assert_eq!((refused.status, body(&refused)["code"].clone()), (409, json!("conflict")));
    assert_eq!(h.store.track_requests.borrow()[0].status, "open");
    assert_eq!(h.store.track_plan_features.borrow()[1].monthly_quota, Some(1));
    assert!(h.store.track_audit.borrow().is_empty());
    assert_eq!(put(&h, &item, Some(status), &replaced).status, 200);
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
    // Another tab declines and reopens: each change bumps the revision.
    assert_eq!(write("declined", "open", 0).status, 200);
    assert_eq!(write("open", "declined", 1).status, 200);
    assert_eq!(revision(), 2);
    // A tab that last saw it open at revision 0 cannot decline it, though
    // the status reads open again: nothing written or audited.
    let audits = h.store.track_audit.borrow().len();
    let stale = write("declined", "open", 0);
    assert_eq!((stale.status, body(&stale)["code"].clone()), (409, json!("conflict")));
    assert_eq!(h.store.track_requests.borrow()[0].status, "open");
    assert_eq!(h.store.track_audit.borrow().len(), audits);
    // The current revision applies and bumps it.
    assert_eq!(write("declined", "open", 2).status, 200);
    assert_eq!(revision(), 3);

    // One tab turns plus off; a tab still showing it on edits only the
    // quota at the old revision and cannot re-enable it.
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

#[test]
fn member_reads_sweep_at_most_four_times_a_minute_but_always_list() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    assert_eq!(ask(&h, &admin, "recording", SONG_A).status, 201);
    for _ in 0..4 {
        let me = send(&h, "GET", "/v1/me/track-requests", None, &admin);
        assert_eq!(body(&me)["requests"][0]["status"], "open");
    }
    // Audio lands, but this minute's sweeps are spent: the fifth read
    // still lists the request, unswept.
    h.store
        .track_shared_audio
        .borrow_mut()
        .insert(SONG_A.to_string());
    let fifth = send(&h, "GET", "/v1/me/track-requests", None, &admin);
    assert_eq!(fifth.status, 200);
    assert_eq!(body(&fifth)["requests"][0]["status"], "open");
}

#[test]
fn member_request_requires_the_summary_session_binding() {
    let h = enabled();
    seed_user(&h, "plus1", "plus@example.com");
    paid(&h, "plus1", "plus");
    let first = magic_login(&h, "plus@example.com");
    let captured = binding_of(&h, &first);
    // A replacement session for the same member gets a new binding.
    let replaced = magic_login(&h, "plus@example.com");
    assert_ne!(binding_of(&h, &replaced), captured);
    for binding in [None, Some(captured.as_str()), Some("not-a-binding")] {
        let refused = ask_bound(&h, &replaced, binding, "recording", SONG_A);
        assert_eq!(refused.status, 412, "{}", refused.body);
        assert_eq!(body(&refused)["error"], "session binding mismatch");
    }
    assert!(h.store.track_requests.borrow().is_empty());
    assert!(h.store.track_supporters.borrow().is_empty());
    // Nothing was spent: the one-request quota still admits the bound ask.
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &replaced));
    assert_eq!(me["quota"]["used"], 0);
    assert_eq!(ask(&h, &replaced, "recording", SONG_A).status, 201);
}

/// Rate slots any track-request route claimed.
fn track_slots(h: &Harness) -> usize {
    h.store.rate_limit_slots.borrow().keys().filter(|key| key.1.starts_with("track_requests.")).count()
}

fn payload_of(raw: Option<String>) -> Option<serde_json::Value> {
    raw.map(|raw| serde_json::from_str(&raw).unwrap())
}

/// Pins no rate slot, sweep or write before the binding check. Reads are
/// not instrumented, and admin authentication reads the role first.
#[test]
fn every_route_refuses_a_missing_or_replaced_binding_before_any_slot_sweep_or_write() {
    let h = enabled();
    seed_user(&h, "plus1", "plus@example.com");
    paid(&h, "plus1", "plus");
    let plus = magic_login(&h, "plus@example.com");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    assert_eq!(ask(&h, &plus, "recording", SONG_A).status, 201);
    // A replacement session's binding does not bind the original cookie.
    let plus_other = binding_of(&h, &magic_login(&h, "plus@example.com"));
    let admin_other = binding_of(&h, &magic_login(&h, "admin@example.com"));
    // Audio lands: any sweep that ran would fulfil the request.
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
    // The bound summary then sweeps as usual.
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &plus));
    assert_eq!(me["requests"][0]["status"], "fulfilled");
}

#[test]
fn member_rows_carry_no_revision_but_the_admin_queue_does() {
    let h = enabled();
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let id = body(&ask(&h, &admin, "recording", SONG_A))["id"].as_str().unwrap().to_string();
    let declined = json!({"status": "declined", "expected_status": "open", "expected_revision": 0});
    let item = format!("/v1/admin/track-requests/{id}");
    assert_eq!(put(&h, &item, Some(declined), &admin).status, 200);
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &admin));
    assert_eq!(me["requests"][0]["status"], "declined");
    assert_eq!(me["requests"][0].get("revision"), None, "{me}");
    let queue = body(&send(&h, "GET", "/v1/admin/track-requests", None, &admin));
    assert_eq!(queue["requests"][0]["revision"], 1);
}

#[test]
fn a_deletion_fenced_member_claims_no_rate_slot() {
    let h = enabled();
    seed_user(&h, "plus1", "plus@example.com");
    paid(&h, "plus1", "plus");
    let plus = magic_login(&h, "plus@example.com");
    assert_eq!(ask(&h, &plus, "recording", SONG_A).status, 201);
    let binding = binding_of(&h, &plus);
    h.store.deleting_users.borrow_mut().insert("plus1".into());
    h.store.track_shared_audio.borrow_mut().insert(SONG_A.to_string());
    h.store.rate_limit_slots.borrow_mut().clear();
    // The summary still lists the request, but sweeps nothing.
    let me = call(&h, "GET", "/v1/me/track-requests", None, &plus, Some(&binding));
    assert_eq!(me.status, 200, "{}", me.body);
    assert_eq!(body(&me)["requests"][0]["status"], "open");
    for (method, path, payload) in routes().into_iter().filter(|r| r.0 == "POST") {
        let resp = call(&h, method, &path, payload_of(payload), &plus, Some(&binding));
        assert_eq!((resp.status, body(&resp)["code"].clone()), (409, json!("account_deleting")), "{path}");
    }
    assert_eq!(track_slots(&h), 0);
    assert_eq!(h.store.track_supporters.borrow().len(), 1);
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
        for path in ["/v1/admin/track-requests", "/v1/admin/plan-features"] {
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
    // The plan lapses: the deletion fence still answers first.
    h.store.playback_subscriptions.borrow_mut().remove("plus1");
    refused("plan lapsed", 409, "account_deleting");
    // The plan returns, but its tier is switched off.
    paid(&h, "plus1", "plus");
    for row in h.store.track_plan_features.borrow_mut().iter_mut() {
        row.enabled = false;
    }
    refused("tier disabled", 409, "account_deleting");
    assert_eq!(track_slots(&h), 0);
    assert!(h.store.track_supporters.borrow().is_empty());
    // Unfenced, the same ineligible member is refused as ineligible.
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
    // Retry stays the owner's alone.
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
    // A member's open request is not the owner's to join.
    assert_eq!(ask(&h, &member, "recording", SONG_A).status, 201);
    let shared = ask(&h, &owner, "recording", SONG_A);
    assert_eq!((shared.status, body(&shared)["code"].clone()), (409, json!("conflict")));
    // Member progress follows the request's fulfilment job.
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &member));
    let id = me["requests"][0]["id"].as_str().unwrap().to_string();
    h.store.track_job_states.borrow_mut().insert(id, "pulling".into());
    let me = body(&send(&h, "GET", "/v1/me/track-requests", None, &member));
    assert_eq!(me["requests"][0]["progress"], "fetching");
    // Once that fetch fails, a later member is refused without paying.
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
    assert_eq!(member_stage("open", Some("failed")), "not_found");
    assert_eq!(member_stage("open", Some("needs_review")), "not_found");
    assert_eq!(member_stage("declined", Some("fetching")), "not_found");
}

fn notice(id: &str, outcome: &'static str) -> crate::track_requests::RequestNotice {
    crate::track_requests::RequestNotice {
        request_id: id.into(),
        kind: "recording".into(),
        mbid: SONG_A.into(),
        title: "Song A".into(),
        artist_name: None,
        outcome,
        created_at: NOW,
    }
}

#[test]
fn a_member_sees_and_dismisses_only_their_own_notices() {
    let h = enabled();
    for (id, email) in [("plus1", "plus@example.com"), ("plus2", "other@example.com")] {
        seed_user(&h, id, email);
        paid(&h, id, "plus");
    }
    let (plus, other) = (magic_login(&h, "plus@example.com"), magic_login(&h, "other@example.com"));
    *h.store.track_notices.borrow_mut() = vec![
        ("plus1".into(), notice("r1", "ready")),
        ("plus1".into(), notice("r2", "not_found")),
        ("plus2".into(), notice("r1", "ready")),
    ];
    let notices = |cookie: &str| body(&send(&h, "GET", "/v1/me/track-requests", None, cookie))["notices"].clone();
    assert_eq!(notices(&plus), json!([
        {"request_id": "r1", "kind": "recording", "mbid": SONG_A, "title": "Song A",
         "artist_name": null, "outcome": "ready", "created_at": NOW},
        {"request_id": "r2", "kind": "recording", "mbid": SONG_A, "title": "Song A",
         "artist_name": null, "outcome": "not_found", "created_at": NOW},
    ]));
    let dismiss = |cookie: &str, id: &str| {
        let resp = send(&h, "POST", "/v1/track-requests/notices/dismiss", Some(json!({"id": id})), cookie);
        assert_eq!(resp.status, 200, "{}", resp.body);
        body(&resp)["dismissed"].clone()
    };
    assert_eq!(dismiss(&plus, "r1"), json!(true));
    assert_eq!(dismiss(&plus, "r1"), json!(false));
    assert_eq!(notices(&plus)[0]["request_id"], "r2");
    assert_eq!(notices(&other)[0]["request_id"], "r1");
    // A member whose plan lapsed sees none, since they could not clear them.
    h.store.playback_subscriptions.borrow_mut().remove("plus1");
    assert_eq!(notices(&plus), json!([]));
    let bad = send(&h, "POST", "/v1/track-requests/notices/dismiss", Some(json!({"id": "a b"})), &other);
    assert_eq!(bad.status, 422, "{}", bad.body);
}
