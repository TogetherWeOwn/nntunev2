//! Fair-share admission of paid-member requests into the fulfilment queue.
//!
//! The source key's cap (concurrent jobs and jobs per hour) is the global
//! budget. Admission keeps at most [`PIPELINE_PER_SLOT`] unfinished member
//! jobs per source slot, so the queue behind the slots stays short and a
//! newcomer waits for at most that backlog, never for another member's
//! whole list. Each admission goes to the member with the fewest
//! unfinished jobs, ties broken by their oldest waiting request.

use std::collections::{BTreeMap, HashMap, VecDeque};

/// Unfinished member jobs admitted per concurrent source slot.
pub const PIPELINE_PER_SLOT: u32 = 2;
/// Var: concurrent source jobs the key allows (1..=8, default the
/// source config's owner default).
const CONCURRENT_VAR: &str = "MUSIC_SOURCE_MAX_CONCURRENT_JOBS";
/// Var: member jobs admitted per rolling hour (1..=600, default one per tick).
const HOURLY_VAR: &str = "MUSIC_SOURCE_MAX_JOBS_PER_HOUR";
const DEFAULT_JOBS_PER_HOUR: u32 = 12;

/// Member mode: the cron admits every supporter's requests by fair share,
/// and the cron and completion callback share an unscoped store.
pub fn paid_members(var: impl Fn(&str) -> Option<String>) -> bool {
    var("REQUEST_FULFILMENT_PAID_MEMBERS").as_deref() == Some("1")
}

/// An open request not yet in the queue, charged to its first supporter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Waiting {
    pub request_id: String,
    pub member: String,
    pub created_at: i64,
}

/// The source key's cap. Both values come from Worker vars, never code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceBudget {
    pub max_concurrent: u32,
    pub max_jobs_per_hour: u32,
}

impl SourceBudget {
    /// Reads both vars. A missing or unparsable value takes the default;
    /// an out-of-range one is clamped, so a typo cannot hammer the source.
    pub fn from_vars(var: impl Fn(&str) -> Option<String>) -> Self {
        let read = |name, default: u32, max: u32| {
            var(name)
                .and_then(|v| v.trim().parse::<u32>().ok())
                .map_or(default, |v| v.clamp(1, max))
        };
        let concurrent_default = nntune_music_source::config::DEFAULT_MAX_CONCURRENT_JOBS;
        Self {
            max_concurrent: read(CONCURRENT_VAR, concurrent_default, 8),
            max_jobs_per_hour: read(HOURLY_VAR, DEFAULT_JOBS_PER_HOUR, 600),
        }
    }

    /// How many requests to admit now, given the unfinished member jobs
    /// and the member jobs admitted in the last hour.
    pub fn room(self, unfinished: u32, admitted_last_hour: u32) -> u32 {
        let pipeline = self.max_concurrent.saturating_mul(PIPELINE_PER_SLOT);
        pipeline
            .saturating_sub(unfinished)
            .min(self.max_jobs_per_hour.saturating_sub(admitted_last_hour))
    }
}

/// Picks up to `room` requests, one at a time, each from the member with
/// the fewest unfinished jobs (`load`) and then the oldest waiting request.
pub fn pick(waiting: Vec<Waiting>, load: &HashMap<String, u32>, room: u32) -> Vec<Waiting> {
    let mut queues: BTreeMap<String, VecDeque<Waiting>> = BTreeMap::new();
    let mut sorted = waiting;
    sorted.sort_by(|a, b| (a.created_at, &a.request_id).cmp(&(b.created_at, &b.request_id)));
    for item in sorted {
        queues
            .entry(item.member.clone())
            .or_default()
            .push_back(item);
    }
    let mut load: HashMap<String, u32> = queues
        .keys()
        .map(|m| (m.clone(), load.get(m).copied().unwrap_or(0)))
        .collect();
    let mut picked = Vec::new();
    while picked.len() < room as usize {
        let next = queues
            .iter()
            .filter_map(|(member, q)| q.front().map(|w| (load[member], w.created_at, member)))
            .min()
            .map(|(_, _, member)| member.clone());
        let Some(member) = next else { break };
        if let Some(item) = queues.get_mut(&member).and_then(VecDeque::pop_front) {
            *load.entry(member).or_default() += 1;
            picked.push(item);
        }
    }
    picked
}
