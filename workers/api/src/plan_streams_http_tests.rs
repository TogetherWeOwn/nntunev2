use super::*;
use serde_json::{json, Value};

const LIST: &str = "/v1/admin/plan-streams";
const PLUS: &str = "/v1/admin/plan-streams/plus";

fn change(to: u32, expected: u32) -> Value {
    json!({"max_concurrent_streams": to, "expected": expected})
}

fn send(
    h: &Harness,
    method: &str,
    path: &str,
    body: Option<&Value>,
    cookie: &str,
    origin: Option<&str>,
) -> (u16, Value) {
    let body = body.map(Value::to_string);
    let resp = h.call_full(method, path, body, Some(cookie.to_string()), origin);
    (resp.status, serde_json::from_str(&resp.body).unwrap())
}

fn limits(h: &Harness) -> Vec<u64> {
    let plans = h.store.plans.borrow();
    plans.iter().map(|plan| plan.max_concurrent_streams).collect()
}

fn audits(h: &Harness) -> Vec<Value> {
    let audits = h.store.audits.borrow();
    audits
        .iter()
        .filter(|row| row.action == crate::plan_streams::CHANGED_AUDIT_ACTION)
        .map(|row| {
            let details: Value = serde_json::from_str(row.details.as_deref().unwrap()).unwrap();
            json!([row.user_id, details])
        })
        .collect()
}

#[test]
fn only_an_admin_with_a_fresh_browser_session_reads_or_changes_a_plan() {
    let (h, _, key) = headless_bearer_harness("stream:read", false);
    seed_plans(&h);
    seed_user(&h, "member1", "member@example.com");
    let member = magic_login(&h, "member@example.com");
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let unknown = h.call_full("GET", "/v1/no-such-route", None, None, None);

    for (method, path, body) in [("GET", LIST, None), ("PUT", PLUS, Some(change(3, 1)))] {
        // Nobody, a member and an API key learn nothing, not even that the route exists.
        let anonymous = h.call_full(method, path, body.as_ref().map(Value::to_string), None, Some(ORIGIN));
        assert_eq!((anonymous.status, &anonymous.body), (404, &unknown.body), "{method}");
        assert_eq!(send(&h, method, path, body.as_ref(), &member, Some(ORIGIN)).0, 404, "{method}");
        let mut keyed = Request {
            method: method.into(),
            path: path.into(),
            cookie: None,
            origin: None,
            authorization: Some(format!("Bearer {key}")),
            stripe_signature: None,
            body: body.as_ref().map(|b| b.to_string().into_bytes()).unwrap_or_default(),
        };
        assert_eq!(block_on(handle(&h.ctx(), &keyed)).status, 404, "{method}");
        // A key does not ride on an admin's cookie either.
        keyed.cookie = Some(admin.clone());
        keyed.origin = Some(ORIGIN.into());
        assert_eq!(block_on(handle(&h.ctx(), &keyed)).status, 404, "{method}");
    }
    // Another site cannot send it, and an old sign-in has to be renewed first.
    for origin in [None, Some("https://elsewhere.example")] {
        let (status, _) = send(&h, "PUT", PLUS, Some(&change(3, 1)), &admin, origin);
        assert_eq!(status, 404, "{origin:?}");
    }
    let mut ctx = h.ctx();
    ctx.now = NOW + session::PRIVILEGE_REAUTH_WINDOW_SECS + 1;
    let mut old = Request {
        method: "PUT".into(),
        path: PLUS.into(),
        cookie: Some(admin.clone()),
        origin: Some(ORIGIN.into()),
        authorization: None,
        stripe_signature: None,
        body: change(3, 1).to_string().into_bytes(),
    };
    let refused = block_on(handle(&ctx, &old));
    assert_eq!(refused.status, 401, "{}", refused.body);
    assert!(refused.body.contains("reauth_required"), "{}", refused.body);
    (old.method, old.path, old.body) = ("GET".into(), LIST.into(), Vec::new());
    assert_eq!(block_on(handle(&ctx, &old)).status, 200);

    // An admin who has since lost the role is refused by the next request.
    h.store.user_roles.borrow_mut().remove("admin1");
    assert_eq!(send(&h, "PUT", PLUS, Some(&change(3, 1)), &admin, Some(ORIGIN)).0, 404);
    assert_eq!((limits(&h), audits(&h)), (vec![1; 4], vec![]));
}

#[test]
fn an_admin_reads_the_plans_that_can_play_and_changes_one() {
    let h = harness();
    seed_plans(&h);
    let admin = seed_admin(&h, "admin1", "admin@example.com");
    let put = |path: &str, body: Value| send(&h, "PUT", path, Some(&body), &admin, Some(ORIGIN));
    let list = || send(&h, "GET", LIST, None, &admin, Some(ORIGIN)).1["plans"].clone();
    let row = |plan: &str, streams: u32| json!({"plan_id": plan, "max_concurrent_streams": streams});
    assert_eq!(list(), json!([row("plus", 1), row("pro", 1), row("max", 1)]));

    let changed = json!({"plan_id": "plus", "max_concurrent_streams": 3, "previous": 1});
    assert_eq!(put(PLUS, change(3, 1)), (200, changed));
    assert_eq!(list(), json!([row("plus", 3), row("pro", 1), row("max", 1)]));
    // Two open pages: the second one has to look again.
    let (status, stale) = put(PLUS, change(2, 1));
    assert_eq!((status, &stale["code"]), (409, &json!("conflict")));
    // The same value again changes and records nothing.
    assert_eq!(put(PLUS, change(3, 3)).0, 200);
    assert_eq!(audits(&h), [json!(["admin1", {"plan_id": "plus", "old": 1, "new": 3}])]);

    let max = crate::plan_streams::MAX_STREAMS;
    for (path, body, status) in [
        (PLUS, change(0, 3), 422),
        (PLUS, change(max + 1, 3), 422),
        (PLUS, json!({"max_concurrent_streams": -1, "expected": 3}), 422),
        (PLUS, json!({"max_concurrent_streams": 2.5, "expected": 3}), 422),
        (PLUS, json!({"max_concurrent_streams": "2", "expected": 3}), 422),
        (PLUS, json!({"max_concurrent_streams": 2}), 422),
        (PLUS, json!({"max_concurrent_streams": 2, "expected": 3, "price_cents": 0}), 422),
        (PLUS, json!([2, 3]), 422),
        ("/v1/admin/plan-streams/free", change(2, 1), 422),
        ("/v1/admin/plan-streams/gold", change(2, 1), 404),
        ("/v1/admin/plan-streams/", change(2, 1), 404),
        ("/v1/admin/plan-streams/plus/x", change(2, 3), 404),
        ("/v1/admin/plan-streams/PLUS", change(2, 3), 404),
    ] {
        let (got, reply) = put(path, body.clone());
        assert_eq!(got, status, "{path} {body}: {reply}");
    }
    assert_eq!(limits(&h), [1, 3, 1, 1]);
    assert_eq!(put(PLUS, change(max, 3)).0, 200);
    assert_eq!(put(PLUS, change(1, max)).0, 200);
    assert_eq!(limits(&h), [1; 4]);
}
