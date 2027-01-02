use std::collections::BTreeMap;

use crate::handlers::{PlanRow, Store};
use crate::track_requests::{
    PlanFeatureRow, TargetKind, TargetState, TrackRequestRow, ADMIN_LIST_MAX, MEMBER_LIST_MAX,
};

pub(crate) const CONTRACT_NOW: u64 = 1_796_212_800;

#[derive(Debug, Clone)]
pub(crate) struct SeedUser {
    pub(crate) id: String,
    pub(crate) role: String,
    pub(crate) deleting: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct SeedRequest {
    pub(crate) id: String,
    pub(crate) kind: TargetKind,
    pub(crate) mbid: String,
    pub(crate) title: String,
    pub(crate) artist_name: Option<String>,
    pub(crate) status: String,
    pub(crate) created_at: u64,
    pub(crate) resolved_at: Option<u64>,
    pub(crate) revision: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct SeedSupporter {
    pub(crate) request_id: String,
    pub(crate) user_id: String,
    pub(crate) requested_at: u64,
}

#[derive(Debug, Clone)]
pub(crate) struct SeedJobState {
    pub(crate) request_id: String,
    pub(crate) state: String,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct RequestStoreSeed {
    pub(crate) plans: Vec<PlanRow>,
    pub(crate) plan_features: Vec<PlanFeatureRow>,
    pub(crate) users: Vec<SeedUser>,
    pub(crate) requests: Vec<SeedRequest>,
    pub(crate) supporters: Vec<SeedSupporter>,
    pub(crate) job_states: Vec<SeedJobState>,
    pub(crate) shared_audio: Vec<(TargetKind, String)>,
    pub(crate) own_audio: Vec<(String, TargetKind, String)>,
}

#[derive(Debug, Clone)]
pub(crate) struct ContractQuery {
    pub(crate) member_ids: Vec<String>,
    pub(crate) admin_actors: Vec<String>,
    pub(crate) target_probes: Vec<(String, Vec<(TargetKind, String)>)>,
    pub(crate) sweep_now: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ContractObservation {
    pub(crate) plan_features: Vec<PlanFeatureRow>,
    pub(crate) admin_plan_features: Vec<(String, Option<Vec<PlanFeatureRow>>)>,
    pub(crate) member_lists: Vec<(String, Vec<TrackRequestRow>)>,
    pub(crate) member_job_states: Vec<(String, BTreeMap<String, String>)>,
    pub(crate) target_states: Vec<(String, Vec<TargetState>)>,
    pub(crate) admin_queues: Vec<(String, Option<Vec<TrackRequestRow>>)>,
}

pub(crate) struct ContractScenario {
    pub(crate) name: &'static str,
    pub(crate) seed: RequestStoreSeed,
    pub(crate) query: ContractQuery,
    pub(crate) verify: fn(&ContractObservation),
}

pub(crate) async fn observe<S: Store>(store: &S, query: &ContractQuery) -> ContractObservation {
    let plan_features = store.track_request_plan_features().await.unwrap();
    let mut admin_plan_features = Vec::with_capacity(query.admin_actors.len());
    for actor in &query.admin_actors {
        let rows = store
            .admin_track_request_plan_features(actor)
            .await
            .unwrap();
        admin_plan_features.push((actor.clone(), rows));
    }
    let mut member_lists = Vec::with_capacity(query.member_ids.len());
    for user_id in &query.member_ids {
        let rows = store.member_track_requests(user_id).await.unwrap();
        member_lists.push((user_id.clone(), rows));
    }
    let mut member_job_states = Vec::with_capacity(query.member_ids.len());
    for user_id in &query.member_ids {
        let map = store
            .member_request_job_states(user_id)
            .await
            .unwrap()
            .into_iter()
            .collect();
        member_job_states.push((user_id.clone(), map));
    }
    let mut target_states = Vec::with_capacity(query.target_probes.len());
    for (user_id, targets) in &query.target_probes {
        let states = store.track_request_states(user_id, targets).await.unwrap();
        target_states.push((user_id.clone(), states));
    }
    let mut admin_queues = Vec::with_capacity(query.admin_actors.len());
    for actor in &query.admin_actors {
        let rows = store
            .admin_track_requests(actor, query.sweep_now)
            .await
            .unwrap()
            .map(|queue| queue.into_iter().map(|row| row.request).collect());
        admin_queues.push((actor.clone(), rows));
    }
    ContractObservation {
        plan_features,
        admin_plan_features,
        member_lists,
        member_job_states,
        target_states,
        admin_queues,
    }
}

fn diff_request_vec(
    label: &str,
    left_name: &str,
    left: &[TrackRequestRow],
    right_name: &str,
    right: &[TrackRequestRow],
    out: &mut Vec<String>,
) {
    if left == right {
        return;
    }
    let first = left
        .iter()
        .zip(right.iter())
        .enumerate()
        .find(|(_, (a, b))| a != b);
    let detail = match first {
        Some((idx, (a, b))) => format!(
            "first diff at [{idx}]: {left_name}=(id={}, status={}, supporters={}, created_at={}, rev={}) vs \
             {right_name}=(id={}, status={}, supporters={}, created_at={}, rev={})",
            a.id, a.status, a.supporters, a.created_at, a.revision,
            b.id, b.status, b.supporters, b.created_at, b.revision
        ),
        None => {
            let cut = left.len().min(right.len());
            let extra_left = left.get(cut).map(|row| row.id.as_str()).unwrap_or("<end>");
            let extra_right = right.get(cut).map(|row| row.id.as_str()).unwrap_or("<end>");
            format!(
                "tail diff at [{cut}]: {left_name}={extra_left} vs {right_name}={extra_right}"
            )
        }
    };
    out.push(format!(
        "{label}: len {left_name}={} vs {right_name}={}; {detail}",
        left.len(),
        right.len()
    ));
}

pub(crate) fn diff_observations(
    scenario: &str,
    left_name: &str,
    left: &ContractObservation,
    right_name: &str,
    right: &ContractObservation,
) -> Vec<String> {
    let mut diffs = Vec::new();
    if left.plan_features != right.plan_features {
        let idx = left
            .plan_features
            .iter()
            .zip(right.plan_features.iter())
            .position(|(a, b)| a != b)
            .unwrap_or_else(|| left.plan_features.len().min(right.plan_features.len()));
        diffs.push(format!(
            "{scenario} / track_request_plan_features: len {left_name}={} vs {right_name}={}, \
             first diff at [{idx}]: {left_name}={:?} vs {right_name}={:?}",
            left.plan_features.len(),
            right.plan_features.len(),
            left.plan_features.get(idx),
            right.plan_features.get(idx)
        ));
    }
    for ((actor, l_opt), (_, r_opt)) in left
        .admin_plan_features
        .iter()
        .zip(right.admin_plan_features.iter())
    {
        match (l_opt, r_opt) {
            (Some(l_rows), Some(r_rows)) if l_rows != r_rows => {
                let idx = l_rows
                    .iter()
                    .zip(r_rows.iter())
                    .position(|(a, b)| a != b)
                    .unwrap_or_else(|| l_rows.len().min(r_rows.len()));
                diffs.push(format!(
                    "{scenario} / admin_track_request_plan_features({actor}): len {left_name}={} vs {right_name}={}, \
                     first diff at [{idx}]: {left_name}={:?} vs {right_name}={:?}",
                    l_rows.len(),
                    r_rows.len(),
                    l_rows.get(idx),
                    r_rows.get(idx)
                ));
            }
            (Some(_), Some(_)) | (None, None) => {}
            _ => diffs.push(format!(
                "{scenario} / admin_track_request_plan_features({actor}): {left_name}_some={} vs {right_name}_some={}",
                l_opt.is_some(),
                r_opt.is_some()
            )),
        }
    }
    for ((user, l_rows), (_, r_rows)) in left.member_lists.iter().zip(right.member_lists.iter()) {
        diff_request_vec(
            &format!("{scenario} / member_track_requests({user})"),
            left_name,
            l_rows,
            right_name,
            r_rows,
            &mut diffs,
        );
    }
    for ((user, l_map), (_, r_map)) in left
        .member_job_states
        .iter()
        .zip(right.member_job_states.iter())
    {
        if l_map != r_map {
            let only_left: Vec<_> = l_map
                .keys()
                .filter(|k| !r_map.contains_key(*k))
                .take(5)
                .collect();
            let only_right: Vec<_> = r_map
                .keys()
                .filter(|k| !l_map.contains_key(*k))
                .take(5)
                .collect();
            let mismatched = l_map.iter().find(|(k, v)| r_map.get(*k) != Some(*v));
            diffs.push(format!(
                "{scenario} / member_request_job_states({user}): len {left_name}={} vs {right_name}={}, \
                 only_{left_name}={only_left:?}, only_{right_name}={only_right:?}, mismatch={mismatched:?}",
                l_map.len(),
                r_map.len()
            ));
        }
    }
    for ((user, l_states), (_, r_states)) in
        left.target_states.iter().zip(right.target_states.iter())
    {
        if l_states != r_states {
            let idx = l_states
                .iter()
                .zip(r_states.iter())
                .position(|(a, b)| a != b)
                .unwrap_or_else(|| l_states.len().min(r_states.len()));
            diffs.push(format!(
                "{scenario} / track_request_states({user}): len {left_name}={} vs {right_name}={}, \
                 first diff at [{idx}]: {left_name}={:?} vs {right_name}={:?}",
                l_states.len(),
                r_states.len(),
                l_states.get(idx),
                r_states.get(idx)
            ));
        }
    }
    for ((actor, l_opt), (_, r_opt)) in left.admin_queues.iter().zip(right.admin_queues.iter()) {
        match (l_opt, r_opt) {
            (Some(l_rows), Some(r_rows)) => diff_request_vec(
                &format!("{scenario} / admin_track_requests({actor})"),
                left_name,
                l_rows,
                right_name,
                r_rows,
                &mut diffs,
            ),
            (None, None) => {}
            _ => diffs.push(format!(
                "{scenario} / admin_track_requests({actor}): {left_name}_some={} vs {right_name}_some={}",
                l_opt.is_some(),
                r_opt.is_some()
            )),
        }
    }
    diffs
}

fn mbid(group: u32, n: u32) -> String {
    format!("7a1c{group:04x}-0000-4000-8000-{n:012x}")
}

fn plan(id: &str, price_cents: u64) -> PlanRow {
    PlanRow {
        enabled: true,
        hidden: false,
        id: id.into(),
        price_cents,
        stream_hours_month: 100,
        max_concurrent_streams: 2,
    }
}

fn default_plans() -> Vec<PlanRow> {
    vec![
        plan("free", 0),
        plan("plus", 800),
        plan("pro", 1500),
        plan("max", 2500),
    ]
}

fn user(id: &str, role: &str, deleting: bool) -> SeedUser {
    SeedUser {
        id: id.into(),
        role: role.into(),
        deleting,
    }
}

fn request(
    id: &str,
    kind: TargetKind,
    mbid: String,
    status: &str,
    created_at: u64,
    revision: u64,
) -> SeedRequest {
    SeedRequest {
        id: id.into(),
        kind,
        mbid,
        title: format!("Title {id}"),
        artist_name: Some("Contract Artist".into()),
        status: status.into(),
        created_at,
        resolved_at: (status != "open").then_some(created_at),
        revision,
    }
}

fn supporter(request_id: &str, user_id: &str, requested_at: u64) -> SeedSupporter {
    SeedSupporter {
        request_id: request_id.into(),
        user_id: user_id.into(),
        requested_at,
    }
}

fn job_state(request_id: &str, state: &str) -> SeedJobState {
    SeedJobState {
        request_id: request_id.into(),
        state: state.into(),
    }
}

const MIXED_TIE_SUFFIXES: [&str; 10] = ["z0", "b1", "a0", "_0", "B0", "A1", "9z", "0a", "-1", "-0"];

const MIXED_TIE_BYTE_ORDER: [&str; 10] =
    ["-0", "-1", "0a", "9z", "A1", "B0", "_0", "a0", "b1", "z0"];

fn member_bounds_ties_and_isolation() -> ContractScenario {
    let mut seed = RequestStoreSeed {
        plans: default_plans(),
        users: vec![
            user("member-a", "member", false),
            user("member-b", "member", false),
            user("member-empty", "member", false),
        ],
        ..Default::default()
    };

    seed.requests.push(request(
        "req-joined",
        TargetKind::Recording,
        mbid(1, 1),
        "open",
        CONTRACT_NOW - 500,
        0,
    ));
    seed.supporters
        .push(supporter("req-joined", "member-b", CONTRACT_NOW - 500));
    seed.supporters
        .push(supporter("req-joined", "member-a", CONTRACT_NOW + 50));
    seed.job_states.push(job_state("req-joined", "fetching"));

    seed.requests.push(request(
        "req-other-only",
        TargetKind::Recording,
        mbid(1, 2),
        "open",
        CONTRACT_NOW + 500,
        0,
    ));
    seed.supporters
        .push(supporter("req-other-only", "member-b", CONTRACT_NOW + 500));
    seed.job_states.push(job_state("req-other-only", "pulling"));

    let mut next_mbid = 10u32;
    for i in 0..94u32 {
        let id = format!("req-mid-{i:03}");
        let ts = CONTRACT_NOW + 10 - u64::from(i);
        seed.requests.push(request(
            &id,
            TargetKind::Recording,
            mbid(1, next_mbid),
            "open",
            ts,
            0,
        ));
        seed.supporters.push(supporter(&id, "member-a", ts));
        next_mbid += 1;
    }

    let tie_ts = CONTRACT_NOW - 90;
    for suffix in MIXED_TIE_SUFFIXES {
        let id = format!("req-{suffix}");
        seed.requests.push(request(
            &id,
            TargetKind::Recording,
            mbid(1, next_mbid),
            "open",
            tie_ts,
            0,
        ));
        seed.supporters.push(supporter(&id, "member-a", tie_ts));
        seed.job_states.push(job_state(&id, "queued"));
        next_mbid += 1;
    }

    ContractScenario {
        name: "member_bounds_ties_and_isolation",
        seed,
        query: ContractQuery {
            member_ids: vec!["member-a".into(), "member-b".into(), "member-empty".into()],
            admin_actors: Vec::new(),
            target_probes: Vec::new(),
            sweep_now: CONTRACT_NOW,
        },
        verify: |obs| {
            let a_list = &obs.member_lists[0].1;
            assert_eq!(a_list.len(), MEMBER_LIST_MAX as usize);
            assert_eq!(a_list[0].id, "req-joined");
            assert_eq!(a_list[0].supporters, 2);
            assert!(a_list.iter().all(|row| row.id != "req-other-only"));
            let tail: Vec<&str> = a_list[95..100].iter().map(|row| row.id.as_str()).collect();
            let expected_tail: Vec<String> = MIXED_TIE_BYTE_ORDER[..5]
                .iter()
                .map(|s| format!("req-{s}"))
                .collect();
            assert_eq!(tail, expected_tail);

            let a_jobs = &obs.member_job_states[0].1;
            assert_eq!(a_jobs.len(), 6);
            assert_eq!(
                a_jobs.get("req-joined").map(String::as_str),
                Some("fetching")
            );
            for kept in &expected_tail {
                assert_eq!(a_jobs.get(kept).map(String::as_str), Some("queued"));
            }
            for evicted in &MIXED_TIE_BYTE_ORDER[5..] {
                assert!(!a_jobs.contains_key(&format!("req-{evicted}")));
            }
            assert!(!a_jobs.contains_key("req-other-only"));

            let b_ids: Vec<&str> = obs.member_lists[1]
                .1
                .iter()
                .map(|row| row.id.as_str())
                .collect();
            assert_eq!(b_ids, ["req-other-only", "req-joined"]);
            assert_eq!(obs.member_job_states[1].1.len(), 2);

            assert!(obs.member_lists[2].1.is_empty());
            assert!(obs.member_job_states[2].1.is_empty());
        },
    }
}

fn member_cap_exact_boundaries() -> ContractScenario {
    let mut seed = RequestStoreSeed {
        plans: default_plans(),
        users: vec![
            user("member-99", "member", false),
            user("member-100", "member", false),
        ],
        ..Default::default()
    };
    let mut next_mbid = 1u32;
    for (uid, count) in [
        ("member-99", MEMBER_LIST_MAX as u32 - 1),
        ("member-100", MEMBER_LIST_MAX as u32),
    ] {
        for i in (0..count).rev() {
            let id = format!("{uid}-{i:03}");
            seed.requests.push(request(
                &id,
                TargetKind::Recording,
                mbid(2, next_mbid),
                "open",
                CONTRACT_NOW,
                0,
            ));
            seed.supporters.push(supporter(&id, uid, CONTRACT_NOW));
            next_mbid += 1;
        }
    }
    ContractScenario {
        name: "member_cap_exact_boundaries",
        seed,
        query: ContractQuery {
            member_ids: vec!["member-99".into(), "member-100".into()],
            admin_actors: Vec::new(),
            target_probes: Vec::new(),
            sweep_now: CONTRACT_NOW,
        },
        verify: |obs| {
            assert_eq!(obs.member_lists[0].1.len(), MEMBER_LIST_MAX as usize - 1);
            assert_eq!(obs.member_lists[0].1[0].id, "member-99-000");
            assert_eq!(obs.member_lists[0].1[98].id, "member-99-098");
            assert_eq!(obs.member_lists[1].1.len(), MEMBER_LIST_MAX as usize);
            assert_eq!(obs.member_lists[1].1[0].id, "member-100-000");
            assert_eq!(obs.member_lists[1].1[99].id, "member-100-099");
        },
    }
}

fn admin_queue_bounds_ties_sweep_and_fencing() -> ContractScenario {
    let mut seed = RequestStoreSeed {
        plans: default_plans(),
        users: vec![
            user("member-a", "member", false),
            user("member-b", "member", false),
            user("member-c", "member", false),
            user("admin-del", "admin", true),
            user("admin-live", "admin", false),
        ],
        ..Default::default()
    };

    let mut next_mbid = 1u32;
    let mut next_id_mbid = || {
        let m = mbid(3, next_mbid);
        next_mbid += 1;
        m
    };

    seed.requests.push(request(
        "open-popular",
        TargetKind::Recording,
        next_id_mbid(),
        "open",
        CONTRACT_NOW - 50,
        0,
    ));
    seed.supporters
        .push(supporter("open-popular", "member-a", CONTRACT_NOW - 50));
    seed.supporters
        .push(supporter("open-popular", "member-b", CONTRACT_NOW - 40));

    for suffix in ["a", "B", "A", "_1", "-1"] {
        let id = format!("open-tie-{suffix}");
        seed.requests.push(request(
            &id,
            TargetKind::Recording,
            next_id_mbid(),
            "open",
            CONTRACT_NOW,
            0,
        ));
        seed.supporters
            .push(supporter(&id, "member-a", CONTRACT_NOW));
    }

    seed.requests.push(request(
        "open-orphan",
        TargetKind::Recording,
        next_id_mbid(),
        "open",
        CONTRACT_NOW - 1000,
        0,
    ));

    let swept_mbid = next_id_mbid();
    seed.requests.push(request(
        "open-swept",
        TargetKind::Recording,
        swept_mbid.clone(),
        "open",
        CONTRACT_NOW + 100,
        0,
    ));
    seed.supporters
        .push(supporter("open-swept", "member-a", CONTRACT_NOW + 100));
    seed.supporters
        .push(supporter("open-swept", "member-b", CONTRACT_NOW + 100));
    seed.shared_audio.push((TargetKind::Recording, swept_mbid));

    seed.requests.push(request(
        "closed-popular",
        TargetKind::Recording,
        next_id_mbid(),
        "fulfilled",
        CONTRACT_NOW + 999,
        2,
    ));
    for u in ["member-a", "member-b", "member-c"] {
        seed.supporters
            .push(supporter("closed-popular", u, CONTRACT_NOW));
    }

    for i in 0..186u32 {
        let id = format!("closed-mid-{i:03}");
        let status = if i % 2 == 0 { "declined" } else { "fulfilled" };
        let ts = CONTRACT_NOW - 10 - u64::from(i);
        seed.requests.push(request(
            &id,
            TargetKind::Recording,
            next_id_mbid(),
            status,
            ts,
            1,
        ));
        seed.supporters.push(supporter(&id, "member-a", ts));
    }

    let tie_ts = CONTRACT_NOW + 500;
    for (idx, suffix) in MIXED_TIE_SUFFIXES.iter().enumerate() {
        let id = format!("adm-{suffix}");
        let status = if idx % 2 == 0 {
            "fulfilled"
        } else {
            "declined"
        };
        seed.requests.push(request(
            &id,
            TargetKind::Recording,
            next_id_mbid(),
            status,
            tie_ts,
            1,
        ));
        seed.supporters.push(supporter(&id, "member-a", tie_ts));
    }

    ContractScenario {
        name: "admin_queue_bounds_ties_sweep_and_fencing",
        seed,
        query: ContractQuery {
            member_ids: Vec::new(),
            admin_actors: vec!["member-a".into(), "admin-del".into(), "admin-live".into()],
            target_probes: Vec::new(),
            sweep_now: CONTRACT_NOW + 200,
        },
        verify: |obs| {
            assert_eq!(obs.admin_queues[0].1, None);
            assert_eq!(obs.admin_queues[1].1, None);
            let queue = obs.admin_queues[2].1.as_ref().unwrap();
            assert_eq!(queue.len(), ADMIN_LIST_MAX as usize);
            let head: Vec<&str> = queue[..9].iter().map(|row| row.id.as_str()).collect();
            assert_eq!(
                head,
                [
                    "open-popular",
                    "open-tie--1",
                    "open-tie-A",
                    "open-tie-B",
                    "open-tie-_1",
                    "open-tie-a",
                    "open-orphan",
                    "closed-popular",
                    "open-swept",
                ]
            );
            assert_eq!(queue[8].status, "fulfilled");
            assert_eq!(queue[8].resolved_at, Some(CONTRACT_NOW + 200));
            assert_eq!(queue[8].revision, 1);

            let tail: Vec<&str> = queue[195..200].iter().map(|row| row.id.as_str()).collect();
            let expected_tail: Vec<String> = MIXED_TIE_BYTE_ORDER[..5]
                .iter()
                .map(|s| format!("adm-{s}"))
                .collect();
            assert_eq!(tail, expected_tail);
        },
    }
}

fn admin_queue_under_and_at_cap(count: u32, name: &'static str) -> ContractScenario {
    let mut seed = RequestStoreSeed {
        plans: default_plans(),
        users: vec![user("admin-live", "admin", false)],
        ..Default::default()
    };
    for i in (0..count).rev() {
        let id = format!("q-{i:03}");
        seed.requests.push(request(
            &id,
            TargetKind::Recording,
            mbid(4, i + 1),
            "open",
            CONTRACT_NOW,
            0,
        ));
        seed.supporters
            .push(supporter(&id, "admin-live", CONTRACT_NOW));
    }
    let verify: fn(&ContractObservation) = if count == ADMIN_LIST_MAX as u32 - 1 {
        |obs| {
            let queue = obs.admin_queues[0].1.as_ref().unwrap();
            assert_eq!(queue.len(), ADMIN_LIST_MAX as usize - 1);
            assert_eq!(queue[0].id, "q-000");
            assert_eq!(queue[198].id, "q-198");
        }
    } else {
        |obs| {
            let queue = obs.admin_queues[0].1.as_ref().unwrap();
            assert_eq!(queue.len(), ADMIN_LIST_MAX as usize);
            assert_eq!(queue[0].id, "q-000");
            assert_eq!(queue[199].id, "q-199");
        }
    };
    ContractScenario {
        name,
        seed,
        query: ContractQuery {
            member_ids: Vec::new(),
            admin_actors: vec!["admin-live".into()],
            target_probes: Vec::new(),
            sweep_now: CONTRACT_NOW,
        },
        verify,
    }
}

fn target_states_priority_ties_and_order() -> ContractScenario {
    let rec_ties_punct = mbid(5, 1);
    let rec_ties_case = mbid(5, 2);
    let rec_newer_wins = mbid(5, 3);
    let rel_open_wins = mbid(5, 4);
    let rec_other_only = mbid(5, 5);
    let rec_orphan = mbid(5, 6);
    let rel_own_audio = mbid(5, 7);
    let rec_shared_audio = mbid(5, 8);
    let rec_none = mbid(5, 9);

    let mut seed = RequestStoreSeed {
        plans: default_plans(),
        users: vec![
            user("member-a", "member", false),
            user("member-b", "member", false),
        ],
        ..Default::default()
    };

    for (idx, suffix) in ["a0", "B0", "A1", "_0", "-0"].iter().enumerate() {
        let id = format!("stp-{suffix}");
        let status = if idx % 2 == 0 {
            "declined"
        } else {
            "fulfilled"
        };
        seed.requests.push(request(
            &id,
            TargetKind::Recording,
            rec_ties_punct.clone(),
            status,
            CONTRACT_NOW,
            1,
        ));
        seed.supporters
            .push(supporter(&id, "member-a", CONTRACT_NOW));
    }

    for (id, status) in [
        ("stc-a", "declined"),
        ("stc-B", "fulfilled"),
        ("stc-A", "declined"),
    ] {
        seed.requests.push(request(
            id,
            TargetKind::Recording,
            rec_ties_case.clone(),
            status,
            CONTRACT_NOW,
            1,
        ));
        seed.supporters
            .push(supporter(id, "member-a", CONTRACT_NOW));
    }

    for (id, status, ts) in [
        ("stn-0", "declined", CONTRACT_NOW),
        ("stn-z", "fulfilled", CONTRACT_NOW + 1),
    ] {
        seed.requests.push(request(
            id,
            TargetKind::Recording,
            rec_newer_wins.clone(),
            status,
            ts,
            1,
        ));
        seed.supporters.push(supporter(id, "member-a", ts));
    }

    seed.requests.push(request(
        "sto-0",
        TargetKind::Release,
        rel_open_wins.clone(),
        "declined",
        CONTRACT_NOW + 100,
        1,
    ));
    seed.supporters
        .push(supporter("sto-0", "member-a", CONTRACT_NOW + 100));
    seed.requests.push(request(
        "sto-z",
        TargetKind::Release,
        rel_open_wins.clone(),
        "open",
        CONTRACT_NOW - 100,
        0,
    ));
    seed.supporters
        .push(supporter("sto-z", "member-a", CONTRACT_NOW - 100));

    seed.requests.push(request(
        "st-other",
        TargetKind::Recording,
        rec_other_only.clone(),
        "open",
        CONTRACT_NOW,
        0,
    ));
    seed.supporters
        .push(supporter("st-other", "member-b", CONTRACT_NOW));

    seed.requests.push(request(
        "st-orphan",
        TargetKind::Recording,
        rec_orphan.clone(),
        "open",
        CONTRACT_NOW,
        0,
    ));

    seed.own_audio.push((
        "member-a".into(),
        TargetKind::Release,
        rel_own_audio.clone(),
    ));

    seed.requests.push(request(
        "st-shared",
        TargetKind::Recording,
        rec_shared_audio.clone(),
        "open",
        CONTRACT_NOW,
        0,
    ));
    seed.supporters
        .push(supporter("st-shared", "member-a", CONTRACT_NOW));
    seed.shared_audio
        .push((TargetKind::Recording, rec_shared_audio.clone()));

    let targets = vec![
        (TargetKind::Recording, rec_none.clone()),
        (TargetKind::Release, rel_open_wins.clone()),
        (TargetKind::Recording, rec_ties_case.clone()),
        (TargetKind::Recording, rec_ties_punct.clone()),
        (TargetKind::Recording, rec_newer_wins.clone()),
        (TargetKind::Recording, rec_other_only.clone()),
        (TargetKind::Recording, rec_orphan.clone()),
        (TargetKind::Release, rel_own_audio.clone()),
        (TargetKind::Recording, rec_shared_audio.clone()),
    ];

    ContractScenario {
        name: "target_states_priority_ties_and_order",
        seed,
        query: ContractQuery {
            member_ids: Vec::new(),
            admin_actors: Vec::new(),
            target_probes: vec![
                ("member-a".into(), targets.clone()),
                ("member-b".into(), targets),
            ],
            sweep_now: CONTRACT_NOW,
        },
        verify: |obs| {
            let a = &obs.target_states[0].1;
            let b = &obs.target_states[1].1;
            assert_eq!(a.len(), 9);
            assert_eq!(a[0].mbid, mbid(5, 9));
            assert_eq!(
                (
                    a[0].available,
                    a[0].request_id.as_deref(),
                    a[0].supporting,
                    a[0].open_request
                ),
                (false, None, false, false)
            );
            assert_eq!(a[1].request_id.as_deref(), Some("sto-z"));
            assert!(a[1].supporting && a[1].open_request);
            assert_eq!(a[2].request_id.as_deref(), Some("stc-A"));
            assert!(!a[2].supporting && !a[2].open_request);
            assert_eq!(a[3].request_id.as_deref(), Some("stp--0"));
            assert_eq!(a[4].request_id.as_deref(), Some("stn-z"));
            assert_eq!(
                (a[5].request_id.as_deref(), a[5].open_request),
                (None, true)
            );
            assert_eq!(
                (a[6].request_id.as_deref(), a[6].open_request),
                (None, false)
            );
            assert!(a[7].available && !b[7].available);
            assert!(a[8].available && a[8].request_id.as_deref() == Some("st-shared"));
        },
    }
}

fn plan_features_order_ties_and_missing_rows() -> ContractScenario {
    let seed = RequestStoreSeed {
        plans: vec![
            plan("tier-a", 500),
            plan("tier-B", 500),
            plan("tier-A", 500),
            plan("tier-_1", 500),
            plan("tier--1", 500),
            plan("max", 2500),
            plan("pro", 1500),
            plan("plus", 800),
            plan("free", 0),
        ],
        plan_features: vec![
            PlanFeatureRow {
                plan_id: "tier-a".into(),
                enabled: true,
                monthly_quota: Some(12),
                updated_at: CONTRACT_NOW,
                revision: 2,
            },
            PlanFeatureRow {
                plan_id: "tier-A".into(),
                enabled: false,
                monthly_quota: Some(-1),
                updated_at: CONTRACT_NOW,
                revision: 1,
            },
        ],
        users: vec![
            user("member-a", "member", false),
            user("admin-del", "admin", true),
            user("admin-live", "admin", false),
        ],
        ..Default::default()
    };
    ContractScenario {
        name: "plan_features_order_ties_and_missing_rows",
        seed,
        query: ContractQuery {
            member_ids: Vec::new(),
            admin_actors: vec!["member-a".into(), "admin-del".into(), "admin-live".into()],
            target_probes: Vec::new(),
            sweep_now: CONTRACT_NOW,
        },
        verify: |obs| {
            let ids: Vec<&str> = obs
                .plan_features
                .iter()
                .map(|row| row.plan_id.as_str())
                .collect();
            assert_eq!(
                ids,
                [
                    "free", "tier--1", "tier-A", "tier-B", "tier-_1", "tier-a", "plus", "pro",
                    "max"
                ]
            );
            assert_eq!(
                (
                    obs.plan_features[1].enabled,
                    obs.plan_features[1].monthly_quota,
                    obs.plan_features[1].revision
                ),
                (false, None, 0)
            );
            assert_eq!(obs.admin_plan_features[0].1, None);
            assert_eq!(obs.admin_plan_features[1].1, None);
            assert_eq!(
                obs.admin_plan_features[2].1.as_deref(),
                Some(obs.plan_features.as_slice())
            );
        },
    }
}

pub(crate) fn scenarios() -> Vec<ContractScenario> {
    vec![
        member_bounds_ties_and_isolation(),
        member_cap_exact_boundaries(),
        admin_queue_bounds_ties_sweep_and_fencing(),
        admin_queue_under_and_at_cap(ADMIN_LIST_MAX as u32 - 1, "admin_queue_under_cap"),
        admin_queue_under_and_at_cap(ADMIN_LIST_MAX as u32, "admin_queue_at_cap"),
        target_states_priority_ties_and_order(),
        plan_features_order_ties_and_missing_rows(),
    ]
}

#[cfg(test)]
mod tests {
    use futures_util::FutureExt;

    use super::*;

    fn run_now<F: std::future::Future>(future: F) -> F::Output {
        future.now_or_never().expect("FakeStore futures never pend")
    }

    #[test]
    fn fake_store_obeys_the_request_store_contract() {
        for scenario in scenarios() {
            let store = crate::handlers::tests::fake_request_store(&scenario.seed);
            let obs = run_now(observe(&store, &scenario.query));
            (scenario.verify)(&obs);
        }
    }

    #[test]
    fn contract_reports_divergent_ordering_limits_and_winners() {
        let scenario = member_bounds_ties_and_isolation();
        let store = crate::handlers::tests::fake_request_store(&scenario.seed);
        let base = run_now(observe(&store, &scenario.query));

        let mut swapped = base.clone();
        swapped.member_lists[0].1.swap(95, 96);
        let diffs = diff_observations(scenario.name, "fake", &base, "postgres", &swapped);
        assert_eq!(diffs.len(), 1);
        assert!(diffs[0].contains("member_track_requests(member-a)"));
        assert!(diffs[0].contains("first diff at [95]"));

        let mut uncapped = base.clone();
        uncapped.member_lists[0]
            .1
            .push(base.member_lists[0].1[0].clone());
        let diffs = diff_observations(scenario.name, "fake", &uncapped, "postgres", &base);
        assert_eq!(diffs.len(), 1);
        assert!(diffs[0].contains("len fake=101 vs postgres=100"));

        let mut extra_job = base.clone();
        extra_job.member_job_states[0]
            .1
            .insert("req-a0".into(), "queued".into());
        let diffs = diff_observations(scenario.name, "fake", &extra_job, "postgres", &base);
        assert_eq!(diffs.len(), 1);
        assert!(diffs[0].contains("member_request_job_states(member-a)"));
        assert!(diffs[0].contains("req-a0"));

        let target_scenario = target_states_priority_ties_and_order();
        let target_store = crate::handlers::tests::fake_request_store(&target_scenario.seed);
        let target_base = run_now(observe(&target_store, &target_scenario.query));
        let mut wrong_winner = target_base.clone();
        wrong_winner.target_states[0].1[2].request_id = Some("stc-a".into());
        let diffs = diff_observations(
            target_scenario.name,
            "fake",
            &target_base,
            "postgres",
            &wrong_winner,
        );
        assert_eq!(diffs.len(), 1);
        assert!(diffs[0].contains("track_request_states(member-a)"));
        assert!(diffs[0].contains("first diff at [2]"));
    }
}
