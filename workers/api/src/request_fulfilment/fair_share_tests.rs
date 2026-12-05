use std::collections::HashMap;

use super::fair_share::{paid_members, pick, SourceBudget, Waiting};

fn picked(waiting: &[(&str, &str, i64)], load: &[(&str, u32)], room: u32) -> Vec<String> {
    let waiting = waiting.iter().map(|&(id, member, at)| Waiting {
        request_id: id.into(),
        member: member.into(),
        created_at: at,
    });
    let load = load
        .iter()
        .map(|&(m, n)| (m.to_string(), n))
        .collect::<HashMap<_, _>>();
    let picked = pick(waiting.collect(), &load, room);
    picked.into_iter().map(|w| w.request_id).collect()
}

fn heavy_and_light() -> Vec<(&'static str, &'static str, i64)> {
    let heavy = ["a0", "a1", "a2", "a3", "a4", "a5", "a6", "a7"];
    let mut waiting: Vec<_> = heavy
        .iter()
        .zip(0..)
        .map(|(id, at)| (*id, "a", at))
        .collect();
    waiting.extend([("b0", "b", 100), ("c0", "c", 200)]);
    waiting
}

#[test]
fn a_heavy_requester_cannot_starve_later_members() {
    assert_eq!(picked(&heavy_and_light(), &[], 4), ["a0", "b0", "c0", "a1"]);
    // Members with jobs in flight wait behind idle members.
    assert_eq!(
        picked(&heavy_and_light(), &[("a", 3), ("b", 1)], 3),
        ["c0", "b0", "a0"]
    );
    // Round robin holds over many admissions.
    let many = picked(&heavy_and_light(), &[], 9);
    assert_eq!(many.iter().filter(|id| id.starts_with('a')).count(), 7);
}

#[test]
fn members_are_served_oldest_first_and_a_lone_member_may_use_the_room() {
    let waiting = [
        ("b1", "b", 5),
        ("a1", "a", 9),
        ("a0", "a", 1),
        ("b0", "b", 2),
    ];
    assert_eq!(picked(&waiting, &[], 10), ["a0", "b0", "b1", "a1"]);
    assert_eq!(picked(&heavy_and_light()[..5], &[], 3), ["a0", "a1", "a2"]);
    assert!(picked(&heavy_and_light(), &[], 0).is_empty());
    assert!(picked(&[], &[], 4).is_empty());
}

#[test]
fn room_respects_both_caps_and_the_budget_comes_from_clamped_vars() {
    let budget = SourceBudget {
        max_concurrent: 2,
        max_jobs_per_hour: 10,
    };
    for (unfinished, hour, room) in [(0, 0, 4), (3, 0, 1), (5, 0, 0), (0, 8, 2), (0, 12, 0)] {
        assert_eq!(budget.room(unfinished, hour), room, "{unfinished} {hour}");
    }
    let pair = |c: Option<&str>, h: Option<&str>| {
        let b = SourceBudget::from_vars(|name| match name {
            "MUSIC_SOURCE_MAX_CONCURRENT_JOBS" => c.map(str::to_owned),
            "MUSIC_SOURCE_MAX_JOBS_PER_HOUR" => h.map(str::to_owned),
            _ => None,
        });
        (b.max_concurrent, b.max_jobs_per_hour)
    };
    assert_eq!(pair(None, None), (1, 12));
    assert_eq!(pair(Some(" 3 "), Some("40")), (3, 40));
    assert_eq!(pair(Some("0"), Some("100000")), (1, 600));
    assert_eq!(pair(Some("99"), Some("many")), (8, 12));
    for (flag, on) in [(None, false), (Some("true"), false), (Some("1"), true)] {
        let var = |name: &str| flag.filter(|_| name == "REQUEST_FULFILMENT_PAID_MEMBERS");
        assert_eq!(paid_members(|name| var(name).map(str::to_owned)), on);
    }
}
