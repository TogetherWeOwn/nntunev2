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
