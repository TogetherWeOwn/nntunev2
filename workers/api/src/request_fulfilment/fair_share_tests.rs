use std::collections::HashMap;

use super::fair_share::{pick, SourceBudget, Waiting};

fn w(id: &str, member: &str, at: i64) -> Waiting {
    Waiting {
        request_id: id.into(),
        member: member.into(),
        created_at: at,
    }
}

fn ids(picked: &[Waiting]) -> Vec<&str> {
    picked.iter().map(|p| p.request_id.as_str()).collect()
}

fn heavy_and_light() -> Vec<Waiting> {
    let mut waiting: Vec<_> = (0..20).map(|i| w(&format!("a{i:02}"), "a", i)).collect();
    waiting.push(w("b0", "b", 100));
    waiting.push(w("c0", "c", 200));
    waiting
}

#[test]
fn a_heavy_requester_cannot_starve_later_members() {
    let picked = pick(heavy_and_light(), &HashMap::new(), 4);
    assert_eq!(ids(&picked), ["a00", "b0", "c0", "a01"]);
}

#[test]
fn members_with_jobs_in_flight_wait_behind_idle_members() {
    let load = HashMap::from([("a".to_string(), 3), ("b".to_string(), 1)]);
    let picked = pick(heavy_and_light(), &load, 3);
    assert_eq!(ids(&picked), ["c0", "b0", "a00"]);
}

#[test]
fn each_member_is_served_oldest_first_and_ties_go_to_the_oldest_request() {
    let waiting = vec![
        w("b1", "b", 5),
        w("a1", "a", 9),
        w("a0", "a", 1),
        w("b0", "b", 2),
    ];
    let picked = pick(waiting, &HashMap::new(), 10);
    assert_eq!(ids(&picked), ["a0", "b0", "b1", "a1"]);
}

#[test]
fn a_lone_member_may_use_the_whole_room() {
    let waiting = (0..5).map(|i| w(&format!("a{i}"), "a", i)).collect();
    let picked = pick(waiting, &HashMap::new(), 3);
    assert_eq!(ids(&picked), ["a0", "a1", "a2"]);
    assert!(pick(heavy_and_light(), &HashMap::new(), 0).is_empty());
    assert!(pick(Vec::new(), &HashMap::new(), 4).is_empty());
}

#[test]
fn round_robin_holds_over_many_admissions() {
    let mut waiting = Vec::new();
    for member in ["a", "b", "c"] {
        waiting.extend((0..10).map(|i| w(&format!("{member}{i}"), member, i)));
    }
    let picked = pick(waiting, &HashMap::new(), 9);
    for member in ["a", "b", "c"] {
        assert_eq!(picked.iter().filter(|p| p.member == member).count(), 3);
    }
}

#[test]
fn room_respects_both_the_concurrency_and_hourly_caps() {
    let budget = SourceBudget {
        max_concurrent: 2,
        max_jobs_per_hour: 10,
    };
    assert_eq!(budget.room(0, 0), 4);
    assert_eq!(budget.room(3, 0), 1);
    assert_eq!(budget.room(5, 0), 0);
    assert_eq!(budget.room(0, 8), 2);
    assert_eq!(budget.room(0, 12), 0);
}

#[test]
fn the_budget_comes_from_vars_with_clamped_defaults() {
    let budget = |c, h| SourceBudget::from_vars(c, h);
    let pair = |b: SourceBudget| (b.max_concurrent, b.max_jobs_per_hour);
    assert_eq!(pair(budget(None, None)), (1, 12));
    assert_eq!(pair(budget(Some(" 3 "), Some("40"))), (3, 40));
    assert_eq!(pair(budget(Some("0"), Some("100000"))), (1, 600));
    assert_eq!(pair(budget(Some("99"), Some("many"))), (8, 12));
}
