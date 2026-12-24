use super::fair_share::{paid_members, SourceBudget};

#[test]
fn room_respects_both_caps_and_the_budget_comes_from_clamped_vars() {
    let budget = SourceBudget {
        max_concurrent: 2,
        max_jobs_per_hour: 10,
    };
    for (unfinished, hour, room) in [(0, 0, 4), (3, 0, 1), (5, 0, 0), (0, 8, 2), (0, 12, 0)] {
        assert_eq!(budget.room(unfinished, hour), room, "{unfinished} {hour}");
    }
    for (jobs, follow_ups, room) in [(0, 0, 5), (3, 3, 2), (5, 5, 0), (8, 0, 2), (12, 2, 0)] {
        assert_eq!(budget.follow_up_room(jobs, follow_ups, true), room);
    }
    for (max_jobs_per_hour, waiting, idle) in [(1, 0, 1), (2, 1, 1), (3, 1, 1), (5, 2, 2)] {
        let budget = SourceBudget {
            max_jobs_per_hour,
            ..budget
        };
        assert_eq!(budget.follow_up_room(0, 0, true), waiting);
        assert_eq!(budget.follow_up_room(0, 0, false), idle);
        assert_eq!(budget.follow_up_room(max_jobs_per_hour, 0, false), 0);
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
