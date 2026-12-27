pub const PIPELINE_PER_SLOT: u32 = 2;
const CONCURRENT_VAR: &str = "MUSIC_SOURCE_MAX_CONCURRENT_JOBS";
const HOURLY_VAR: &str = "MUSIC_SOURCE_MAX_JOBS_PER_HOUR";
const DEFAULT_JOBS_PER_HOUR: u32 = 12;

pub fn paid_members(var: impl Fn(&str) -> Option<String>) -> bool {
    var("REQUEST_FULFILMENT_PAID_MEMBERS").as_deref() == Some("1")
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceBudget {
    pub max_concurrent: u32,
    pub max_jobs_per_hour: u32,
}

impl SourceBudget {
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

    pub fn room(self, unfinished: u32, admitted_last_hour: u32) -> u32 {
        let pipeline = self.max_concurrent.saturating_mul(PIPELINE_PER_SLOT);
        pipeline
            .saturating_sub(unfinished)
            .min(self.max_jobs_per_hour.saturating_sub(admitted_last_hour))
    }

    pub fn follow_up_room(self, jobs: u32, follow_ups: u32, member_waiting: bool) -> u32 {
        // A limit of 1 has no half: the slot goes to a waiting member first.
        let share = (self.max_jobs_per_hour / 2).max(u32::from(!member_waiting));
        share
            .saturating_sub(follow_ups)
            .min(self.max_jobs_per_hour.saturating_sub(jobs))
    }
}
