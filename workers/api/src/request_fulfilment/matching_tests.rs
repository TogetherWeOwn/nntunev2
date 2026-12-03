use nntune_music_source::{MatchBasis, MatchOutcome, MusicSourceError, ReviewReason, SourceTrack};

use super::fixtures::{block_on, deps, enqueue, isrc_match, recording, track, Deps, REC, REL};
use super::matching::match_target;
use super::*;

const OTHER: &str = "33333333-3333-4333-8333-333333333333";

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

fn album_match() -> MatchOutcome {
    MatchOutcome::Match {
        release_mbid: REL.into(),
        recording_mbid: REC.into(),
        medium_no: 1,
        track_no: 1,
    }
}

#[test]
fn a_confirmed_recording_match_moves_to_fetching_the_track() {
    let job = matched(&deps(isrc_match()), recording(), 3);
    let State::Fetching {
        scope,
        chosen,
        slot_reserved: false,
        source_job_id: None,
    } = &job.state
    else {
        panic!("{job:?}")
    };
    assert_eq!(*scope, FetchScope::Track);
    assert_eq!(chosen.candidate.source_id, "t1");
    let mbids = (
        chosen.recording_mbid.as_deref(),
        chosen.release_mbid.as_deref(),
    );
    assert_eq!(mbids, (Some(REC), None));
    assert_eq!(job.due_at, 3);
}

#[test]
fn a_release_match_fetches_the_album_and_full_album_widens_recordings() {
    let job = matched(&deps(album_match()), release(), 0);
    let State::Fetching { scope, .. } = job.state else {
        panic!("{job:?}")
    };
    assert_eq!(scope, FetchScope::Album);

    let mut d = deps(album_match());
    d.settings.fetch_full_album = true;
    let job = matched(&d, recording(), 0);
    let State::Fetching { scope, chosen, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(
        (*scope, chosen.release_mbid.as_deref()),
        (FetchScope::Album, Some(REL))
    );
}

#[test]
fn unsure_matches_wait_for_review_with_reasons_and_candidates() {
    let unsure = MatchOutcome::NeedsReview {
        reasons: vec![ReviewReason::IsrcLengthMismatch],
    };
    let job = matched(&deps(unsure), recording(), 0);
    let State::NeedsReview {
        reasons,
        candidates,
    } = &job.state
    else {
        panic!("{job:?}")
    };
    assert_eq!(reasons, &vec!["isrc_length_mismatch".to_string()]);
    assert_eq!(candidates.len(), 1);

    let other = MatchOutcome::RecordingMatch {
        recording_mbid: OTHER.into(),
        basis: MatchBasis::ArtistTitleLength,
    };
    let job = matched(&deps(other), recording(), 0);
    let State::NeedsReview { reasons, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(reasons, &vec!["matched_other_mbid".to_string()]);

    // A release needs a release-level match; a recording match is unsure.
    let job = matched(&deps(isrc_match()), release(), 0);
    assert!(matches!(job.state, State::NeedsReview { .. }), "{job:?}");
}

#[test]
fn no_candidates_wait_for_review_and_unknown_targets_fail() {
    let mut d = deps(isrc_match());
    d.source.results.clear();
    let job = matched(&d, recording(), 0);
    let State::NeedsReview {
        reasons,
        candidates,
    } = &job.state
    else {
        panic!("{job:?}")
    };
    assert_eq!(
        (reasons.clone(), candidates.len()),
        (vec!["no_source_candidates".to_string()], 0)
    );

    let unknown = Target {
        kind: TargetKind::Recording,
        mbid: OTHER.into(),
    };
    let job = matched(&deps(isrc_match()), unknown, 0);
    let reason = "target_not_in_mirror".to_string();
    assert_eq!(job.state, State::Failed { reason });
}

#[test]
fn search_errors_back_off_wait_or_fail() {
    let d = deps(isrc_match());
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Transport];
    let job = matched(&d, recording(), 0);
    assert_eq!(
        (job.state.as_str(), job.attempts, job.due_at),
        ("queued", 1, 2 * POLL_SECS)
    );
    assert_eq!(job.last_error.as_deref(), Some("source_unavailable"));

    let d = deps(isrc_match());
    *d.source.errors.borrow_mut() = vec![MusicSourceError::RateLimited {
        retry_after_s: Some(30),
    }];
    let job = matched(&d, recording(), 0);
    assert_eq!((job.attempts, job.due_at), (0, 30));

    let d = deps(isrc_match());
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Unauthorized];
    let job = matched(&d, recording(), 0);
    let reason = "source_rejected".to_string();
    assert_eq!(job.state, State::Failed { reason });
}

#[test]
fn retries_stop_after_max_attempts() {
    let mut d = deps(isrc_match());
    d.settings.max_attempts = 2;
    *d.source.errors.borrow_mut() = vec![MusicSourceError::Transport; 2];
    let job = matched(&d, recording(), 0);
    assert_eq!(job.attempts, 1);
    let job = block_on(match_target(&d, job, 1)).unwrap();
    let reason = "source_unavailable".to_string();
    assert_eq!((job.state, job.attempts), (State::Failed { reason }, 0));
}

#[test]
fn a_release_match_without_a_source_album_waits_for_review() {
    let mut d = deps(album_match());
    let albumless = SourceTrack {
        album_source_id: None,
        ..track("t1", 1)
    };
    d.source
        .results
        .insert("GBAAA0000001".into(), vec![albumless]);
    let job = matched(&d, release(), 0);
    let State::NeedsReview { reasons, .. } = &job.state else {
        panic!("{job:?}")
    };
    assert_eq!(reasons, &vec!["no_source_album".to_string()]);
}
