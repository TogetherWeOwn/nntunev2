//! Source search and MusicBrainz confirmation for one queued job.

use futures_util::stream::{self, StreamExt};
use nntune_music_source::{Isrc, MatchOutcome, MusicSource, ReviewReason, SearchQuery, Upc};

use super::deps::MatchDeps;
use super::transitions::{fail, source_failure, transition};
use super::{
    Candidate, Chosen, FetchScope, FulfilmentJob as Job, FulfilmentSettings, Mirror, Origin, State,
    StoreError, Target, TargetHints, TargetKind,
};

const MAX_REVIEW_CANDIDATES: usize = 20;
/// Mirror verdicts asked ahead of the walk over the one connection.
const MIRROR_AHEAD: usize = 8;

/// Barcodes first, as only a barcode hit can confirm a release. A recording
/// with several ISRCs is usually carried under just one of them, which the
/// text search finds in one ask, so it goes before them.
fn queries(hints: &TargetHints) -> Vec<SearchQuery> {
    let upcs = hints.barcodes.iter().filter_map(|v| Upc::parse(v).ok());
    let isrcs: Vec<_> = hints
        .isrcs
        .iter()
        .filter_map(|v| Isrc::parse(v).ok())
        .collect();
    let text = |a: &str| SearchQuery::artist_title(a, &hints.title).ok();
    let text = hints.artist.as_deref().and_then(text);
    let (before, after) = if isrcs.len() > 1 {
        (text, None)
    } else {
        (None, text)
    };
    let mut out: Vec<_> = upcs.map(SearchQuery::Upc).collect();
    out.extend(before);
    out.extend(isrcs.into_iter().map(SearchQuery::Isrc));
    out.extend(after);
    out
}

/// Searches the source (barcode, ISRC, then text) and accepts a
/// candidate only when the matcher confirms the requested MBID. Returns
/// the job's next state without saving it; the caller saves by version.
pub async fn match_target<D: MatchDeps>(d: &D, job: Job, now: i64) -> Result<Job, StoreError> {
    let settings = d.settings();
    let Some(hints) = d.mirror().target_hints(&job.target).await? else {
        return Ok(fail(job, "target_not_in_mirror", now));
    };
    let (mut candidates, mut reasons): (Vec<Candidate>, Vec<String>) = (vec![], vec![]);
    'search: for query in queries(&hints) {
        let found = match d.source().search(&query).await {
            Ok(found) => found,
            Err(e) => return Ok(source_failure(settings, job, e, now)),
        };
        let album_requested = job.target.kind == TargetKind::Release
            || (settings.fetch_full_album && job.origin == Origin::Human);
        // Only hits the walk can reach: candidates not seen yet, up to the review cap.
        let mut seen = candidates.clone();
        let reachable: Vec<_> = found
            .into_iter()
            .filter(|track| {
                let candidate = Candidate::from(track);
                let new = !seen.contains(&candidate);
                if new {
                    seen.push(candidate);
                }
                new
            })
            .take(MAX_REVIEW_CANDIDATES - candidates.len())
            .collect();
        // Verdicts stand alone, so a few are asked ahead; the walk still decides in search
        // order, and a confirmed hit stops further asks. Every mirror query runs inside
        // these asks: the connection stops reading while an unpolled ask's rows wait.
        let target = job.target.clone();
        let target = &target;
        let mut outcomes = stream::iter(&reachable)
            .map(|track| async move {
                let album = if album_requested && track.album_source_id.is_some() {
                    d.mirror().album_at(target, track).await?
                } else {
                    None
                };
                let outcome = match album {
                    Some(outcome) => outcome,
                    None => d.mirror().match_track(track).await?,
                };
                let carries = confirmed(target, &Candidate::from(track), &outcome).is_none()
                    && shared_isrc(&outcome)
                    && d.mirror().target_carries(target, track).await?;
                Ok::<_, StoreError>((outcome, carries))
            })
            .buffered(MIRROR_AHEAD);
        for track in &reachable {
            let Some(verdict) = outcomes.next().await else {
                break;
            };
            let (outcome, carries) = verdict?;
            let candidate = Candidate::from(track);
            let mut chosen = confirmed(&job.target, &candidate, &outcome);
            if carries {
                chosen = Some(Chosen {
                    candidate: candidate.clone(),
                    release_mbid: None,
                    recording_mbid: Some(job.target.mbid.clone()),
                });
            }
            let albumless = chosen.is_some();
            if let Some(state) = chosen.and_then(|c| fetch_state(settings, &job, c)) {
                return Ok(transition(job, state, now, now));
            }
            match outcome {
                MatchOutcome::NeedsReview { reasons: r } => {
                    reasons.extend(r.iter().map(|r| r.as_str().to_owned()))
                }
                _ if albumless => reasons.push("no_source_album".into()),
                _ => reasons.push("matched_other_mbid".into()),
            }
            candidates.push(candidate);
            if candidates.len() >= MAX_REVIEW_CANDIDATES {
                break 'search;
            }
        }
    }
    if candidates.is_empty() {
        reasons.push("no_source_candidates".into());
    }
    reasons.sort();
    reasons.dedup();
    let review = State::NeedsReview {
        reasons,
        candidates,
    };
    Ok(transition(job, review, now, now))
}

/// Several recordings share the track's ISRC and nothing else is wrong.
fn shared_isrc(outcome: &MatchOutcome) -> bool {
    matches!(outcome, MatchOutcome::NeedsReview { reasons } if reasons.as_slice() == [ReviewReason::IsrcAmbiguous])
}

/// A recording target accepts either match kind; a release only a release.
fn confirmed(target: &Target, candidate: &Candidate, outcome: &MatchOutcome) -> Option<Chosen> {
    let is_target = |mbid: &str| mbid.eq_ignore_ascii_case(&target.mbid);
    let (release, recording) = match outcome {
        MatchOutcome::Match {
            release_mbid: rel,
            recording_mbid: rec,
            ..
        } => (Some(rel), rec),
        MatchOutcome::RecordingMatch { recording_mbid, .. } => (None, recording_mbid),
        _ => return None,
    };
    let hit = match target.kind {
        TargetKind::Recording => is_target(recording),
        TargetKind::Release => release.is_some_and(|r| is_target(r)),
    };
    let (release_mbid, recording_mbid) = (release.cloned(), Some(recording.clone()));
    hit.then(|| Chosen {
        candidate: candidate.clone(),
        release_mbid,
        recording_mbid,
    })
}

/// A release target fetches its album, so a candidate without a source album
/// cannot serve it (`None`). The full-album option widens only human
/// recording requests whose barcode match confirmed the release; auto-popular
/// scope follows the target kind.
pub(super) fn fetch_state(s: &FulfilmentSettings, job: &Job, chosen: Chosen) -> Option<State> {
    let has_album = chosen.candidate.album_source_id.is_some();
    let release = job.target.kind == TargetKind::Release;
    let human = job.origin == Origin::Human && chosen.release_mbid.is_some();
    let scope = match (release, has_album) {
        (true, false) => return None,
        (_, true) if release || (s.fetch_full_album && human) => FetchScope::Album,
        _ => FetchScope::Track,
    };
    Some(State::Fetching {
        scope,
        chosen,
        slot_reserved: false,
        source_job_id: None,
    })
}
