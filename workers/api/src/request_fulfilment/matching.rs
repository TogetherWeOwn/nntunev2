use futures_util::stream::{self, StreamExt};
use nntune_music_source::{
    track_of_recording, tracklist_confirms, without_edition, Isrc, MatchOutcome, MbTracklist,
    MusicSource, MusicSourceError, ReviewReason, SearchQuery, SourceId, SourceTrack, Upc,
};

use super::deps::MatchDeps;
use super::transitions::{fail, not_on_source, source_failure, transition};
use super::{
    Candidate, Chosen, FetchScope, FulfilmentJob as Job, FulfilmentSettings, Mirror, State,
    StoreError, Target, TargetHints, TargetKind,
};

const MAX_REVIEW_CANDIDATES: usize = 20;
const MAX_TRACKLIST_ALBUMS: usize = 6;
const NOT_ON_SOURCE_REASONS: [&str; 4] = [
    "no_source_candidates",
    "matched_other_mbid",
    "no_source_album",
    "no_candidate",
];
const MIRROR_AHEAD: usize = 8;

fn queries(hints: &TargetHints) -> Vec<SearchQuery> {
    let upcs = hints.barcodes.iter().filter_map(|v| Upc::parse(v).ok());
    let isrcs = hints.isrcs.iter().filter_map(|v| Isrc::parse(v).ok());
    let text = |a: &str| SearchQuery::artist_title(a, &hints.title).ok();
    let mut out: Vec<_> = upcs.map(SearchQuery::Upc).collect();
    out.extend(isrcs.map(SearchQuery::Isrc));
    out.extend(hints.artist.as_deref().and_then(text));
    out
}

fn key(text: &str) -> String {
    let letters = text.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

fn likeness(hints: &TargetHints, release: bool, track: &SourceTrack) -> (bool, bool) {
    let same_artist = hints
        .artist
        .as_deref()
        .is_some_and(|a| key(a) == key(&track.artist));
    let bare = |title: &str| key(&without_edition(title));
    let same_title = match release {
        true => track.album.as_deref().map(bare) == Some(bare(&hints.title)),
        false => key(&track.title) == key(&hints.title),
    };
    match release {
        true => (!same_artist, !same_title),
        false => (!same_title, !same_artist),
    }
}

fn unrelated(hints: &TargetHints, release: bool, track: &SourceTrack) -> bool {
    let by_isrc = track.isrc.as_ref().is_some_and(|i| {
        hints
            .isrcs
            .iter()
            .any(|h| h.eq_ignore_ascii_case(i.as_str()))
    });
    let by_barcode = track
        .upc
        .as_ref()
        .is_some_and(|u| hints.barcodes.iter().any(|b| u.same_product(b)));
    if by_isrc || by_barcode {
        return false;
    }
    let (want, got) = (hints.artist.as_deref().map(key), key(&track.artist));
    let generic = |k: &str| k.is_empty() || k == "variousartists" || k == "soundtrack";
    let other_artist = want
        .as_deref()
        .is_some_and(|w| !generic(w) && !got.is_empty() && !w.contains(&got) && !got.contains(w));
    let named = match release {
        true => track.album.as_deref(),
        false => Some(track.title.as_str()),
    };
    let (w, t) = (
        key(&without_edition(&hints.title)),
        named.map(|n| key(&without_edition(n))),
    );
    let other_name =
        t.is_some_and(|t| !w.is_empty() && !t.is_empty() && !w.contains(&t) && !t.contains(&w));
    other_artist || other_name
}

enum TracklistError {
    Source(MusicSourceError),
    Store(StoreError),
}

impl From<MusicSourceError> for TracklistError {
    fn from(e: MusicSourceError) -> Self {
        Self::Source(e)
    }
}

impl From<StoreError> for TracklistError {
    fn from(e: StoreError) -> Self {
        Self::Store(e)
    }
}

enum Tracklist {
    Confirmed(Box<Chosen>),
    NoAlbum,
}

async fn by_tracklist(
    source: &impl MusicSource,
    mirror: &impl Mirror,
    target: &Target,
    release: &MbTracklist,
    walked: &[SourceTrack],
) -> Result<Tracklist, TracklistError> {
    let mut upcs: Vec<&Upc> = Vec::new();
    for upc in walked.iter().filter_map(|t| t.upc.as_ref()) {
        if !upcs.iter().any(|seen| seen.same_product(upc.as_str())) {
            upcs.push(upc);
        }
    }
    let recording = target.kind == TargetKind::Recording;
    for upc in upcs.into_iter().take(MAX_TRACKLIST_ALBUMS) {
        let found = source.search(&SearchQuery::Upc(upc.clone())).await?;
        let on_album =
            |t: &SourceTrack| t.upc.as_ref().is_some_and(|u| upc.same_product(u.as_str()));
        let mut album: Vec<_> = found.into_iter().filter(on_album).collect();
        if !tracklist_confirms(&album, release) {
            let walked_album: Vec<_> = walked.iter().filter(|t| on_album(t)).cloned().collect();
            if album
                .iter()
                .all(|t| walked_album.iter().any(|w| w.source_id == t.source_id))
            {
                album = walked_album;
            }
        }
        let Some(first) = album.first() else {
            continue;
        };
        if !tracklist_confirms(&album, release) || mirror.other_edition(target, first).await? {
            continue;
        }
        let track = match recording {
            true => track_of_recording(&album, release, &target.mbid),
            false => album.iter().find(|t| t.album_source_id.is_some()),
        };
        if let Some(track) = track {
            return Ok(Tracklist::Confirmed(Box::new(Chosen {
                candidate: Candidate::from(track),
                release_mbid: Some(release.release_mbid.clone()),
                recording_mbid: recording.then(|| target.mbid.clone()),
                by_barcode: false,
            })));
        }
    }
    Ok(Tracklist::NoAlbum)
}

pub async fn match_target<D: MatchDeps>(d: &D, job: Job, now: i64) -> Result<Job, StoreError> {
    match_with(d.settings(), d.source(), d.mirror(), job, now).await
}

// Live requests and scheduled jobs use different dependency containers but the
// same source and mirror. Compile the matching loop once for that pair.
async fn match_with(
    settings: &FulfilmentSettings,
    source: &impl MusicSource,
    mirror: &impl Mirror,
    job: Job,
    now: i64,
) -> Result<Job, StoreError> {
    let Some(hints) = mirror.target_hints(&job.target).await? else {
        return Ok(fail(job, "target_not_in_mirror", now));
    };
    let (mut candidates, mut reasons): (Vec<Candidate>, Vec<String>) = (vec![], vec![]);
    let release_target = job.target.kind == TargetKind::Release;
    let tracklist = match hints.isrcs.is_empty() {
        true => mirror.tracklist_without_isrcs(&job.target).await?,
        false => None,
    };
    let by_tracks = tracklist.is_some();
    let mut walked: Vec<SourceTrack> = Vec::new();
    'search: for query in queries(&hints) {
        let found = match source.search(&query).await {
            Ok(found) => found,
            Err(e) => return Ok(source_failure(settings, job, e, now)),
        };
        let mut seen = candidates.clone();
        let mut found = found;
        found.sort_by_key(|track| likeness(&hints, release_target, track));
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
        let target = job.target.clone();
        let target = &target;
        let mut outcomes = stream::iter(&reachable)
            .map(|track| async move {
                let by_barcode = match track.upc.is_some() && !by_tracks {
                    true => mirror.barcode_at(target, track).await?,
                    false => None,
                };
                let barcoded = by_barcode.is_some();
                let album = match by_barcode {
                    Some(album) => Some(album),
                    None if by_tracks || track.album_source_id.is_none() => None,
                    None if mirror.other_edition(target, track).await? => None,
                    None => mirror.album_at(target, track).await?,
                };
                let outcome = match album {
                    Some(outcome) => outcome,
                    None => mirror.match_track(track).await?,
                };
                let carries = confirmed(target, &Candidate::from(track), &outcome).is_none()
                    && shared_isrc(&outcome)
                    && mirror.target_carries(target, track).await?;
                Ok::<_, StoreError>((outcome, carries, barcoded))
            })
            .buffered(MIRROR_AHEAD);
        for track in &reachable {
            let Some(verdict) = outcomes.next().await else {
                break;
            };
            let (outcome, carries, by_barcode) = verdict?;
            let candidate = Candidate::from(track);
            let mut chosen = confirmed(&job.target, &candidate, &outcome).map(|chosen| Chosen {
                by_barcode,
                ..chosen
            });
            if carries {
                chosen = Some(Chosen {
                    candidate: candidate.clone(),
                    release_mbid: None,
                    recording_mbid: Some(job.target.mbid.clone()),
                    by_barcode: false,
                });
            }
            let albumless = chosen.is_some();
            if let Some(state) = chosen.and_then(fetch_state) {
                return Ok(transition(job, state, now, now));
            }
            match outcome {
                _ if albumless => reasons.push("no_source_album".into()),
                MatchOutcome::NeedsReview { reasons: r }
                    if !unrelated(&hints, release_target, track) =>
                {
                    reasons.extend(r.iter().map(|r| r.as_str().to_owned()))
                }
                _ => reasons.push("matched_other_mbid".into()),
            }
            candidates.push(candidate);
            walked.push(track.clone());
            if candidates.len() >= MAX_REVIEW_CANDIDATES {
                break 'search;
            }
        }
    }
    if let Some(release) = &tracklist {
        match by_tracklist(source, mirror, &job.target, release, &walked).await {
            Err(TracklistError::Source(e)) => return Ok(source_failure(settings, job, e, now)),
            Err(TracklistError::Store(e)) => return Err(e),
            Ok(Tracklist::Confirmed(chosen)) => {
                if let Some(state) = fetch_state(*chosen) {
                    return Ok(transition(job, state, now, now));
                }
                reasons.push("no_source_album".into());
            }
            Ok(Tracklist::NoAlbum) => {}
        }
    }
    if candidates.is_empty() {
        reasons.push("no_source_candidates".into());
    }
    reasons.sort();
    reasons.dedup();
    if reasons
        .iter()
        .all(|r| NOT_ON_SOURCE_REASONS.contains(&r.as_str()))
    {
        return Ok(not_on_source(job, now));
    }
    let review = State::NeedsReview {
        reasons,
        candidates,
    };
    Ok(transition(job, review, now, now))
}

fn shared_isrc(outcome: &MatchOutcome) -> bool {
    matches!(outcome, MatchOutcome::NeedsReview { reasons } if reasons.as_slice() == [ReviewReason::IsrcAmbiguous])
}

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
        by_barcode: false,
    })
}

/// Whether a match still stands on the mirror as it is now. Only a match the
/// barcode decided can fall: the files' codes and positions are checked again
/// at delivery and publication, and an owner's approval is the owner's call.
pub(super) async fn still_matched<M: Mirror>(
    mirror: &M,
    target: &Target,
    chosen: &Chosen,
) -> Result<bool, StoreError> {
    if !chosen.by_barcode {
        return Ok(true);
    }
    let Some(track) = source_track(&chosen.candidate) else {
        return Ok(false);
    };
    let outcome = mirror.barcode_at(target, &track).await?;
    Ok(outcome.is_some_and(|o| confirmed(target, &chosen.candidate, &o).is_some()))
}

fn source_track(c: &Candidate) -> Option<SourceTrack> {
    Some(SourceTrack {
        source_id: SourceId::parse(&c.source_id).ok()?,
        album_source_id: c
            .album_source_id
            .as_deref()
            .map(SourceId::parse)
            .transpose()
            .ok()?,
        isrc: c.isrc.as_deref().map(Isrc::parse).transpose().ok()?,
        upc: c.upc.as_deref().map(Upc::parse).transpose().ok()?,
        artist: c.artist.clone(),
        title: c.title.clone(),
        album: c.album.clone(),
        disc_number: c.disc_number,
        track_number: c.track_number,
        duration_ms: c.duration_ms,
    })
}

/// A request brings in the whole confirmed release; a recording
/// match alone waits until a release confirms it.
pub(super) fn fetch_state(chosen: Chosen) -> Option<State> {
    let whole = chosen.release_mbid.is_some() && chosen.candidate.album_source_id.is_some();
    whole.then_some(State::Fetching {
        scope: FetchScope::Album,
        chosen,
        slot_reserved: false,
        source_job_id: None,
    })
}
