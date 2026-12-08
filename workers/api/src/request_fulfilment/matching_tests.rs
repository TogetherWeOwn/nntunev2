use nntune_music_source::{MatchBasis, MatchOutcome, MusicSourceError, ReviewReason, Upc};

use super::fixtures::{block_on, deps, enqueue, isrc_match, recording, track, Deps, REC, REL};
use super::matching::match_target;
use super::transitions::THROTTLE_DEADLINE_SECS;
use super::*;

const OTHER: &str = "33333333-3333-4333-8333-333333333333";
const UPC: &str = "012345678905";

fn matched(d: &Deps, target: Target, now: i64) -> FulfilmentJob {
    enqueue(d, "r1", target);
    let job = d.store.job("r1").unwrap();
    block_on(match_target(d, job, now)).unwrap()
}

fn release() -> Target {
    Target {
        kind: TargetKind::Release,
        mbid: REL.into(),
    }
}

/// A barcode match placing the requested recording on `release_mbid`.
pub(super) fn album_on(release_mbid: &str) -> MatchOutcome {
    let (release_mbid, recording_mbid) = (release_mbid.into(), REC.into());
    MatchOutcome::Match {
        release_mbid,
        recording_mbid,
        medium_no: 1,
        track_no: 1,
    }
}

/// The scope and confirmed release of a job moved to fetching.
fn fetching(job: &FulfilmentJob) -> (FetchScope, Option<&str>) {
    let State::Fetching { scope, chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    (*scope, chosen.release_mbid.as_deref())
}

/// The reasons of a job waiting for review.
fn why(job: &FulfilmentJob) -> Vec<&str> {
    let State::NeedsReview { reasons, .. } = &job.state else {
        panic!("{job:?}")
    };
    reasons.iter().map(String::as_str).collect()
}

#[test]
fn a_confirmed_recording_match_moves_to_fetching_the_track() {
    let job = matched(&deps(isrc_match()), recording(), 3);
    assert_eq!(fetching(&job), (FetchScope::Track, None));
    assert!(job.state.source_job_id().is_none() && !job.state.holds_source_slot());
    let State::Fetching { chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(chosen.candidate.source_id, "t1");
    assert_eq!(chosen.recording_mbid.as_deref(), Some(REC));
    assert_eq!(job.due_at, 3);
}

#[test]
fn a_release_match_fetches_the_album_and_full_album_widens_human_recordings() {
    let job = matched(&deps(album_on(REL)), release(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));
    let mut d = deps(album_on(REL));
    d.settings.fetch_full_album = true;
    let job = matched(&d, recording(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));

    let mut d = deps(album_on(REL));
    d.settings.fetch_full_album = true;
    let id = auto_popular_request_id(&recording());
    let auto = enqueue_request(&d, &id, recording(), Requester::AutoFeed, 0);
    assert_eq!(block_on(auto), Ok(EnqueueOutcome::Queued));
    let job = block_on(match_target(&d, d.store.job(&id).unwrap(), 0)).unwrap();
    assert_eq!(fetching(&job), (FetchScope::Track, Some(REL)));
    let mut d = deps(isrc_match());
    d.settings.fetch_full_album = true;
    let job = matched(&d, recording(), 0);
    assert_eq!(fetching(&job), (FetchScope::Track, None));
}

#[test]
fn unsure_matches_wait_for_review_with_reasons() {
    let reasons = vec![ReviewReason::IsrcLengthMismatch];
    let unsure = MatchOutcome::NeedsReview { reasons };
    let job = matched(&deps(unsure), recording(), 0);
    assert_eq!(why(&job), ["isrc_length_mismatch"]);
    let other = MatchOutcome::RecordingMatch {
        recording_mbid: OTHER.into(),
        basis: MatchBasis::ArtistTitleLength,
    };
    let job = matched(&deps(other), recording(), 0);
    assert_eq!(why(&job), ["matched_other_mbid"]);
    let job = matched(&deps(isrc_match()), release(), 0);
    assert_eq!(why(&job), ["matched_other_mbid"]);
    let job = matched(&deps(album_on(OTHER)), release(), 0);
    assert_eq!(why(&job), ["matched_other_mbid"]);
}

#[test]
fn a_shared_isrc_resolves_only_when_the_requested_recording_carries_it() {
    let shared = || MatchOutcome::NeedsReview {
        reasons: vec![ReviewReason::IsrcAmbiguous],
    };
    let job = matched(&deps(shared()), recording(), 0);
    assert_eq!(why(&job), ["isrc_ambiguous"]);
    let mut d = deps(shared());
    d.mirror.carriers = vec![REC.into()];
    let job = matched(&d, recording(), 0);
    assert_eq!(fetching(&job), (FetchScope::Track, None));
    let mut d = deps(shared());
    d.mirror.carriers = vec![REC.into()];
    let job = matched(&d, release(), 0);
    assert_eq!(why(&job), ["isrc_ambiguous"]);
}

#[test]
fn review_lists_are_bounded_and_unknown_targets_fail() {
    let mut d = deps(isrc_match());
    d.source.results.clear();
    let job = matched(&d, recording(), 0);
    assert_eq!(why(&job), ["no_source_candidates"]);
    let mut d = deps(isrc_match());
    let hits = (0..20).map(|n| track(&format!("u{n}"), 1)).collect();
    d.source.results.insert("GBAAA0000001".into(), hits);
    let text = "Artist/Title".to_string();
    d.source.results.insert(text, vec![track("t1", 1)]);
    let job = matched(&d, recording(), 0);
    let State::NeedsReview { candidates, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(
        (candidates.len(), d.source.searches.borrow().len()),
        (20, 1)
    );

    let mut unknown = recording();
    unknown.mbid = OTHER.into();
    let job = matched(&deps(isrc_match()), unknown, 0);
    let reason = "target_not_in_mirror".to_string();
    assert_eq!(job.state, State::Failed { reason });
}

#[test]
fn search_errors_back_off_wait_or_fail() {
    let mut d = deps(isrc_match());
    d.settings.max_attempts = 99;
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Transport; 6];
    let mut job = matched(&d, recording(), 0);
    assert_eq!(job.state, State::Queued);
    assert_eq!((job.attempts, job.due_at), (1, 2 * POLL_SECS));
    assert_eq!(job.last_error.as_deref(), Some("source_unavailable"));
    for (attempts, due) in [(2, 240), (3, 480), (4, 960), (5, 1920), (6, 3600)] {
        job = block_on(match_target(&d, job, 0)).unwrap();
        assert_eq!((job.attempts, job.due_at), (attempts, due));
    }
    let retry_after_s = None;
    let cap = MusicSourceError::ConcurrencyCapReached { retry_after_s };
    d.source.errors.borrow_mut().push(cap);
    let job = block_on(match_target(&d, job, 0)).unwrap();
    assert_eq!((job.attempts, job.due_at), (6, POLL_SECS));

    let retry_after_s = Some(30);
    let limited = MusicSourceError::RateLimited { retry_after_s };
    let d = deps(isrc_match());
    *d.source.errors.borrow_mut() = vec![limited; 3];
    let mut job = matched(&d, recording(), 1_000);
    job.created_at = 1_000;
    assert_eq!((job.attempts, job.due_at), (0, 1_030));
    let job = block_on(match_target(&d, job, THROTTLE_DEADLINE_SECS)).unwrap();
    assert_eq!((job.state.as_str(), job.attempts), ("queued", 0));
    let job = block_on(match_target(&d, job, THROTTLE_DEADLINE_SECS + 1_000)).unwrap();
    let reason = "source_throttled".to_string();
    assert_eq!(job.state, State::Failed { reason });

    let d = deps(isrc_match());
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Unauthorized];
    let reason = "source_rejected".to_string();
    assert_eq!(matched(&d, recording(), 0).state, State::Failed { reason });
    let mut d = deps(isrc_match());
    d.settings.max_attempts = 1;
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Transport];
    let reason = "source_unavailable".to_string();
    assert_eq!(matched(&d, recording(), 0).state, State::Failed { reason });
}

#[test]
fn a_release_match_without_a_source_album_waits_for_review() {
    let mut d = deps(album_on(REL));
    let mut albumless = track("t1", 1);
    albumless.album_source_id = None;
    let isrc = "GBAAA0000001".to_string();
    d.source.results.insert(isrc, vec![albumless]);
    assert_eq!(why(&matched(&d, release(), 0)), ["no_source_album"]);
}

#[test]
fn a_barcode_hit_is_looked_up_again_when_its_evidence_changes() {
    let mut d = deps(MatchOutcome::NeedsReview { reasons: vec![] });
    d.mirror.hints.get_mut(REL).unwrap().barcodes = vec![UPC.into()];
    d.source.results.clear();
    let mut rich = track("t1", 1);
    rich.upc = Some(Upc::parse(UPC).unwrap());
    let mut sparse = rich.clone();
    sparse.disc_number = None;
    d.source.results.insert(UPC.into(), vec![sparse, rich]);
    let key = format!("t1@{UPC}/1");
    d.mirror.outcomes.insert(key, album_on(REL));
    let job = matched(&d, release(), 0);
    assert_eq!(fetching(&job), (FetchScope::Album, Some(REL)));
}
