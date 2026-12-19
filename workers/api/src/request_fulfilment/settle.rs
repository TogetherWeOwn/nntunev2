//! A request held in review, or failed, is finished by the music it waits for,
//! however that music came to play: the catalogue plays a release whole, each
//! position the mirror lists proven by its reference. No held candidate is
//! chosen, so nothing about the source's files decides it.

use std::collections::BTreeMap;

use nntune_music_source::MbTracklist;

use super::transitions::transition;
use super::{
    FulfilmentDeps, FulfilmentStore, IngestHandoff, Mirror, Playing, State, StoreError, Target,
    TargetKind,
};

/// Held jobs read each tick, one catalogue lookup of their targets in all.
const HELD_PER_TICK: usize = 256;
/// Releases proven each tick, one positions read and one listing read each.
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
/// A failed read waits for the next tick. Count transitions and concurrent wins separately.
pub(super) async fn settle_held<D: FulfilmentDeps>(
    deps: &D,
    now: i64,
) -> Result<(u32, u32), StoreError> {
    let held = deps.store().held(HELD_PER_TICK).await?;
    if held.is_empty() {
        return Ok((0, 0));
    }
    let targets: Vec<Target> = held.iter().map(|job| job.target.clone()).collect();
    let Ok(playing) = deps.ingest().playing(&targets, RELEASES_PER_TICK).await else {
        return Ok((0, 0));
    };
    let mut covered = Vec::new();
    for Playing { release, positions } in playing {
        let listing = Target {
            kind: TargetKind::Release,
            mbid: release.clone(),
        };
        let Ok(Some(listed)) = deps.mirror().tracklist(&listing).await else {
            continue;
        };
        if plays_listing(&release, &listed, positions) {
            covered.extend(album_targets(&release, &listed));
        }
    }
    let (mut moved, mut lost) = (0, 0);
    for job in held {
        let wanted = Target {
            kind: job.target.kind,
            mbid: job.target.mbid.to_ascii_lowercase(),
        };
        if !covered.contains(&wanted) {
            continue;
        }
        let version = job.version;
        let done = transition(job, State::Playable, now, now);
        match deps.store().save(&done, version).await? {
            true => moved += 1,
            false => lost += 1,
        }
    }
    Ok((moved, lost))
}
