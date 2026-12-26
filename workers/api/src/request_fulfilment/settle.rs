//! Complete held requests only when the catalogue proves every listed position
//! against its reference, regardless of which source supplied the release.
//! Each bounded walk resumes after its last release. A completed pass moves
//! behind earlier checks so a permanently incomplete job cannot block others.

use std::collections::BTreeMap;

use nntune_music_source::MbTracklist;

use super::transitions::transition;
use super::{
    FulfilmentDeps, FulfilmentJob, FulfilmentStore, IngestHandoff, Mirror, Settle, State,
    StoreError, Target, TargetKind,
};

/// Held jobs read each tick, one catalogue lookup of their targets in all.
const HELD_PER_TICK: usize = 256;
/// Releases proven each tick, each one catalogue read and one listing read,
/// and the most releases a job walks in one tick.
const RELEASES_PER_TICK: usize = 8;

/// What a request waits for when it waits for this album: the release itself,
/// or a recording on it.
pub(crate) fn album_targets(release: &str, listing: &MbTracklist) -> Vec<Target> {
    let target = |kind, mbid: &str| Target {
        kind,
        mbid: mbid.to_ascii_lowercase(),
    };
    let mut targets = vec![target(TargetKind::Release, release)];
    for track in &listing.tracks {
        let recording = target(TargetKind::Recording, &track.recording_mbid);
        if !targets.contains(&recording) {
            targets.push(recording);
        }
    }
    targets
}

/// Whether `held`, the recording the catalogue plays at each position of
/// `release`, is exactly what the mirror lists there: no position more or
/// fewer, and each holding its listed recording.
pub(super) fn plays_listing(
    release: &str,
    listed: &MbTracklist,
    mut held: BTreeMap<(u32, u32), String>,
) -> bool {
    listed.release_mbid.eq_ignore_ascii_case(release)
        && listed.tracks.len() == held.len()
        && (listed.tracks.iter())
            .all(|t| held.remove(&(t.medium_no, t.track_no)).as_ref() == Some(&t.recording_mbid))
}

/// Settle held jobs against complete releases at the version read, notifying each listener once.
/// Count transitions and saves won by another writer separately.
pub(super) async fn settle_held<D: FulfilmentDeps>(
    deps: &D,
    now: i64,
) -> Result<(u32, u32), StoreError> {
    let held = deps.store().held(HELD_PER_TICK).await?;
    if held.is_empty() {
        return Ok((0, 0));
    }
    let full = held.len() == HELD_PER_TICK;
    let wanted: Vec<_> = (held.iter())
        .map(|job| (job.target.clone(), cursor(job).map(str::to_owned)))
        .collect();
    let Ok(playing) = deps.ingest().playing(&wanted, RELEASES_PER_TICK).await else {
        return Ok((0, 0));
    };
    let mut proven = Proven::default();
    let mut walks = Vec::new();
    for (job, releases) in held.into_iter().zip(playing) {
        let walk = proven.walk(deps, &job.target, &releases).await;
        walks.push((job, walk));
    }
    // Only a tick that could not finish every walk needs the order to move.
    let contended = full || walks.iter().any(|(_, w)| matches!(w, Walk::Cut(_)));
    let (mut moved, mut lost, mut marks) = (0, 0, Vec::new());
    for (job, walk) in walks {
        let settle = match walk {
            Walk::Covered => {
                let version = job.version;
                let done = transition(job, State::Playable, now, now);
                match deps.store().save(&done, version).await? {
                    true => moved += 1,
                    false => lost += 1,
                }
                continue;
            }
            Walk::Cut(None) => continue,
            Walk::Cut(after) => Settle {
                at: job.settle.as_ref().map_or(job.created_at, |s| s.at),
                after,
            },
            Walk::Finished if contended || cursor(&job).is_some() => Settle {
                at: now,
                after: None,
            },
            Walk::Finished => continue,
        };
        marks.push(FulfilmentJob {
            settle: Some(settle),
            ..job
        });
    }
    if !marks.is_empty() {
        deps.store().walked(&marks).await?;
    }
    Ok((moved, lost))
}

fn cursor(job: &FulfilmentJob) -> Option<&str> {
    job.settle.as_ref()?.after.as_deref()
}

/// How a job's walk over the releases that play its target ended this tick.
enum Walk {
    /// A release it reached plays its target whole.
    Covered,
    /// More releases may play it: the next walk resumes after this one, or
    /// where this walk began.
    Cut(Option<String>),
    /// No release left plays it.
    Finished,
}

/// Cache up to [`RELEASES_PER_TICK`] results. A failed read stops further
/// proofs this tick and covers no targets. Advance past that release so
/// other releases get a turn, then retry it on the next pass.
#[derive(Default)]
struct Proven {
    releases: BTreeMap<String, Vec<Target>>,
    failed: bool,
}

impl Proven {
    async fn walk<D: FulfilmentDeps>(
        &mut self,
        deps: &D,
        target: &Target,
        releases: &[String],
    ) -> Walk {
        let wanted = Target {
            kind: target.kind,
            mbid: target.mbid.to_ascii_lowercase(),
        };
        let mut after = None;
        for release in releases {
            let Some(plays) = self.plays(deps, release).await else {
                return Walk::Cut(after);
            };
            if plays.contains(&wanted) {
                return Walk::Covered;
            }
            after = Some(release.clone());
        }
        match releases.len() == RELEASES_PER_TICK {
            true => Walk::Cut(after),
            false => Walk::Finished,
        }
    }

    async fn plays<D: FulfilmentDeps>(&mut self, deps: &D, release: &str) -> Option<&[Target]> {
        if !self.releases.contains_key(release) {
            if self.failed || self.releases.len() == RELEASES_PER_TICK {
                return None;
            }
            let plays = prove(deps, release).await.unwrap_or_else(|()| {
                self.failed = true;
                Vec::new()
            });
            self.releases.insert(release.to_owned(), plays);
        }
        self.releases.get(release).map(Vec::as_slice)
    }
}

/// What `release` plays whole: itself and each recording the mirror lists on
/// it, once the catalogue plays exactly that listing.
async fn prove<D: FulfilmentDeps>(deps: &D, release: &str) -> Result<Vec<Target>, ()> {
    let Some(positions) = deps.ingest().positions(release).await.map_err(drop)? else {
        return Ok(Vec::new());
    };
    let listing = Target {
        kind: TargetKind::Release,
        mbid: release.to_owned(),
    };
    Ok(
        match deps.mirror().tracklist(&listing).await.map_err(drop)? {
            Some(listed) if plays_listing(release, &listed, positions) => {
                album_targets(release, &listed)
            }
            _ => Vec::new(),
        },
    )
}
