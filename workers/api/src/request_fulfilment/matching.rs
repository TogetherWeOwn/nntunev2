//! Source search and MusicBrainz confirmation for one queued job.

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
/// Source albums read in full to compare with a release that has no ISRCs.
const MAX_TRACKLIST_ALBUMS: usize = 6;
/// What every candidate said when the source simply does not carry the target.
/// Any other reason is a real doubt a reviewer could settle.
const NOT_ON_SOURCE_REASONS: [&str; 4] = [
    "no_source_candidates",
    "matched_other_mbid",
    "no_source_album",
    "no_candidate",
];
/// Mirror verdicts asked ahead of the walk over the one connection.
const MIRROR_AHEAD: usize = 8;

/// Barcodes first, as only a barcode hit can confirm a release.
fn queries(hints: &TargetHints) -> Vec<SearchQuery> {
    let upcs = hints.barcodes.iter().filter_map(|v| Upc::parse(v).ok());
    let isrcs = hints.isrcs.iter().filter_map(|v| Isrc::parse(v).ok());
    let text = |a: &str| SearchQuery::artist_title(a, &hints.title).ok();
    let mut out: Vec<_> = upcs.map(SearchQuery::Upc).collect();
    out.extend(isrcs.map(SearchQuery::Isrc));
    out.extend(hints.artist.as_deref().and_then(text));
    out
}

/// Letters and digits only, lowercased.
fn key(text: &str) -> String {
    let letters = text.chars().filter(|c| c.is_alphanumeric());
    letters.flat_map(char::to_lowercase).collect()
}

/// Hits by the target's artist come first, then (a release target) on an album
/// of its title or (a recording target) of its title: copies on compilations,
/// or the other tracks of an album found by barcode, must not use up the review
/// cap before the right one is reached.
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
    // An album target is told from its compilation copies by artist first; a recording
    // by its title first, as the source may credit it to fewer artists than MusicBrainz.
    match release {
        true => (!same_artist, !same_title),
        false => (!same_title, !same_artist),
    }
}

/// A text-search hit that cannot be the target whatever the mirror says of it: another artist
/// than the target's (a compilation credit never counts), or for a recording another title. Its
/// review reasons are noise, so a request whose every hit is unrelated is simply not on the
/// source. A hit by one of the target's own ISRCs or barcodes is never unrelated, however its
/// names are spelled.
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
    // What the hit is called: a recording's own title, or the album a release target is.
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

/// A failed read while confirming by tracklist: the source or the mirror.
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

/// A release or recording whose release has no ISRC in the mirror is confirmed
/// by a source album that is exactly the release's tracklist: the same artist,
/// positions, titles and lengths (see [`tracklist_confirms`]). Each walked
/// track's barcode names the album to read; any album that fits will do, as
/// each fits only by being the release's own tracklist.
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
        // A barcode search can miss an album the text search found under that barcode; it
        // never stands in for a larger album the barcode search listed.
        if !tracklist_confirms(&album, release) {
            let walked_album: Vec<_> = walked.iter().filter(|t| on_album(t)).cloned().collect();
            if album
                .iter()
                .all(|t| walked_album.iter().any(|w| w.source_id == t.source_id))
            {
                album = walked_album;
            }
        }
        // The source's other editions share the tracklist; one the mirror knows by its own
        // barcode as another release of the group is not this release.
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

/// Searches the source (barcode, ISRC, then text) and accepts a
/// candidate only when the matcher confirms the requested MBID. Returns
/// the job's next state without saving it; the caller saves by version.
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
        // Only hits the walk can reach: candidates not seen yet, up to the review cap.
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
        // Verdicts stand alone, so a few are asked ahead; the walk still decides in search
        // order, and a confirmed hit stops further asks. Every mirror query runs inside
        // these asks: the connection stops reading while an unpolled ask's rows wait.
        let target = job.target.clone();
        let target = &target;
        let mut outcomes = stream::iter(&reachable)
            .map(|track| async move {
                // A release without ISRCs is confirmed by its whole tracklist after the walk,
                // not by one track's barcode: the fetched files carry no ISRC to check the rest.
                let by_barcode = match track.upc.is_some() && !by_tracks {
                    true => d.mirror().barcode_at(target, track).await?,
                    false => None,
                };
                // A barcode of another edition of the group settles it: the title and ISRC
                // the editions share must not make this album the requested one.
                let album = match by_barcode {
                    Some(album) => Some(album),
                    // A release without ISRCs is confirmed by its tracklist alone, never by one track's
                    // title and ISRC: its fetched files would then be accepted by position only.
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
