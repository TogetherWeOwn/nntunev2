use futures_util::stream::{self, StreamExt};
use nntune_music_source::{
    track_of_recording, tracklist_confirms, without_edition, Isrc, MatchOutcome, MbTracklist,
    MusicSource, MusicSourceError, ReviewReason, SearchQuery, SourceTrack, Upc,
};

use super::deps::MatchDeps;
use super::transitions::{fail, not_on_source, source_failure, transition};
use super::{
    Candidate, Chosen, FetchScope, FulfilmentJob as Job, FulfilmentSettings, Mirror, Origin, State,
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

async fn by_tracklist<D: MatchDeps>(
    d: &D,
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
        let found = d.source().search(&SearchQuery::Upc(upc.clone())).await?;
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
        if !tracklist_confirms(&album, release) || d.mirror().other_edition(target, first).await? {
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
            })));
        }
    }
    Ok(Tracklist::NoAlbum)
}

pub async fn match_target<D: MatchDeps>(d: &D, job: Job, now: i64) -> Result<Job, StoreError> {
    let settings = d.settings();
    let Some(hints) = d.mirror().target_hints(&job.target).await? else {
        return Ok(fail(job, "target_not_in_mirror", now));
    };
    let (mut candidates, mut reasons): (Vec<Candidate>, Vec<String>) = (vec![], vec![]);
    let release_target = job.target.kind == TargetKind::Release;
    let tracklist = match hints.isrcs.is_empty() {
        true => d.mirror().tracklist_without_isrcs(&job.target).await?,
        false => None,
    };
    let by_tracks = tracklist.is_some();
    let mut walked: Vec<SourceTrack> = Vec::new();
    'search: for query in queries(&hints) {
        let found = match d.source().search(&query).await {
            Ok(found) => found,
            Err(e) => return Ok(source_failure(settings, job, e, now)),
        };
        let album_requested = job.target.kind == TargetKind::Release
            || (settings.fetch_full_album && job.origin == Origin::Human);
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
                    true => d.mirror().barcode_at(target, track).await?,
                    false => None,
                };
                let album = match by_barcode {
                    Some(album) => Some(album),
                    None if by_tracks || !album_requested || track.album_source_id.is_none() => {
                        None
                    }
                    None if d.mirror().other_edition(target, track).await? => None,
                    None => d.mirror().album_at(target, track).await?,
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
                MatchOutcome::NeedsReview { reasons: r }
                    if !unrelated(&hints, release_target, track) =>
                {
                    reasons.extend(r.iter().map(|r| r.as_str().to_owned()))
                }
                _ if albumless => reasons.push("no_source_album".into()),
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
        match by_tracklist(d, &job.target, release, &walked).await {
            Err(TracklistError::Source(e)) => return Ok(source_failure(settings, job, e, now)),
            Err(TracklistError::Store(e)) => return Err(e),
            Ok(Tracklist::Confirmed(chosen)) => {
                if let Some(state) = fetch_state(settings, &job, *chosen) {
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
    })
}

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
