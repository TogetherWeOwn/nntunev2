use crate::request_fulfilment::{
    auto_popular_request_id, enqueue_request, EnqueueOutcome, FulfilmentDeps, Requester,
    StoreError, Target, TargetKind,
};
use nntune_popular_feed::FeedError;

#[cfg(test)]
#[path = "popular_feed_queue_tests.rs"]
mod tests;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeedEnqueue {
    pub queued: Vec<String>,
    pub existing: u32,
    pub invalid: u32,
    pub disabled: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunError {
    Feed(FeedError),
    Store(StoreError),
    NoClock,
}

impl From<FeedError> for RunError {
    fn from(e: FeedError) -> Self {
        Self::Feed(e)
    }
}

impl From<StoreError> for RunError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

fn is_mbid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_digit() || (b'a'..=b'f').contains(&b),
        })
}

pub async fn enqueue_matched<D: FulfilmentDeps>(
    deps: &D,
    recording_mbids: &[&str],
    budget: u32,
    now: i64,
) -> Result<FeedEnqueue, RunError> {
    let mut out = FeedEnqueue::default();
    for &mbid in recording_mbids {
        if out.queued.len() as u32 >= budget {
            break;
        }
        if !is_mbid(mbid) {
            out.invalid += 1;
            continue;
        }
        let target = Target {
            kind: TargetKind::Recording,
            mbid: mbid.to_owned(),
        };
        if !deps.settings().enabled {
            out.disabled = true;
            break;
        }
        let id = auto_popular_request_id(&target);
        let clock = deps.now_unix().and_then(|t| i64::try_from(t).ok());
        let at = clock.ok_or(RunError::NoClock)?.max(now);
        match enqueue_request(deps, &id, target, Requester::AutoFeed, at).await? {
            EnqueueOutcome::Queued => out.queued.push(id),
            EnqueueOutcome::AlreadyQueued => out.existing += 1,
            EnqueueOutcome::Disabled => {
                out.disabled = true;
                break;
            }
        }
    }
    Ok(out)
}
