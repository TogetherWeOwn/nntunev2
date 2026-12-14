use nntune_music_source::{FetchKind, MatchBasis, MatchOutcome, MusicSourceError, ReviewReason};

use super::fixtures::{block_on, confirmed_match, deps, enqueue, recording, REC};
use super::live;
use super::worker_tests::{complete, file};
use super::*;

const OTHER: &str = "33333333-3333-4333-8333-333333333333";
const CALLBACK: &str = "https://app.example.com/cb";

fn confirmed(d: &Deps) -> Chosen {
    match block_on(match_live(d, REC, 0)).unwrap() {
        LiveMatch::Confirmed(chosen) => *chosen,
        other => panic!("{other:?}"),
    }
}

fn start(d: &Deps, id: &str, chosen: Chosen, now: i64) -> LiveStart {
    let callback = Some(CALLBACK.to_string());
    block_on(start_live(
        &d.source, &d.store, callback, id, REC, chosen, now,
    ))
    .unwrap()
}

use super::fixtures::Deps;

#[test]
fn a_live_request_fetches_one_track_now_and_the_normal_tick_finishes_it() {
    let d = deps(confirmed_match());
    let chosen = confirmed(&d);
    assert_eq!(start(&d, "r1", chosen, 10), LiveStart::Started);
    let sent = d.source.started.borrow();
    assert_eq!(sent.len(), 1);
    let first = &sent[0];
    let wanted = (FetchKind::Track, "t1", "r1", Some(CALLBACK), true);
    let got = (
        first.kind,
        first.source_id.as_str(),
        first.client_ref.as_str(),
    );
    assert_eq!(got, (wanted.0, wanted.1, wanted.2));
    assert_eq!(
        (first.callback_url.as_deref(), first.live),
        (wanted.3, wanted.4)
    );
    drop(sent);
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.priority, LIVE_PRIORITY);
    assert_eq!(job.state.source_job_id(), Some("sj-r1"));
    assert!(job.state.holds_source_slot());
    assert_eq!(job.due_at, 10 + POLL_SECS);

    complete(&d, "r1", vec![file("f1", 1)]);
    assert_eq!(block_on(on_source_callback(&d, "sj-r1", 20)), Ok(true));
    block_on(run_tick(&d, 20)).unwrap();
    block_on(run_tick(&d, 20)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.ingest.submitted.borrow().len(), 1);
    assert_eq!(d.store.fulfilled(), vec!["r1".to_string()]);
    assert_eq!(d.source.started.borrow().len(), 1, "one download");
}

#[test]
fn a_candidate_that_is_not_this_recording_is_never_fetched_or_ingested() {
    let wrong = [
        MatchOutcome::RecordingMatch {
            recording_mbid: OTHER.into(),
            basis: MatchBasis::Isrc,
        },
        MatchOutcome::NeedsReview {
            reasons: vec![ReviewReason::NoCandidate],
        },
    ];
    for outcome in wrong {
        let d = deps(outcome);
        assert_eq!(
            block_on(match_live(&d, REC, 0)),
            Ok(LiveMatch::NotAvailable)
        );
        block_on(run_tick(&d, 0)).unwrap();
        assert!(d.source.started.borrow().is_empty());
    }
    let mut d = deps(confirmed_match());
    d.source.results.clear();
    assert_eq!(
        block_on(match_live(&d, REC, 0)),
        Ok(LiveMatch::NotAvailable)
    );
    d.mirror.hints.clear();
    assert_eq!(
        block_on(match_live(&d, REC, 0)),
        Ok(LiveMatch::NotAvailable)
    );
    assert!(d.source.started.borrow().is_empty());
    let d = deps(confirmed_match());
    d.source.errors.borrow_mut().push(MusicSourceError::Timeout);
    assert_eq!(block_on(match_live(&d, REC, 0)), Ok(LiveMatch::SourceDown));
}

#[test]
fn a_request_joining_a_job_never_sends_a_second_start() {
    let d = deps(confirmed_match());
    enqueue(&d, "r0", recording());
    let chosen = confirmed(&d);
    assert_eq!(start(&d, "r1", chosen.clone(), 5), LiveStart::Started);
    assert!(d.store.job("r1").is_none());
    assert_eq!(d.store.job("r0").unwrap().priority, LIVE_PRIORITY);
    assert!(d.source.started.borrow().is_empty(), "the tick starts it");

    let live = deps(confirmed_match());
    assert_eq!(start(&live, "r1", chosen.clone(), 5), LiveStart::Started);
    assert_eq!(start(&live, "r2", chosen.clone(), 6), LiveStart::Started);
    assert_eq!(start(&live, "r1", chosen, 7), LiveStart::Started);
    assert_eq!(live.source.started.borrow().len(), 1, "one start in all");
    assert_eq!(live.source.jobs.borrow().len(), 1);
}

#[test]
fn a_start_whose_outcome_is_lost_is_failed_by_the_tick_not_resent() {
    let d = deps(confirmed_match());
    let chosen = confirmed(&d);
    assert_eq!(
        block_on(d.store.insert(&live::fresh("r1", REC, chosen, 0))),
        Ok(true)
    );
    block_on(run_tick(&d, 700)).unwrap();
    let State::Failed { reason } = d.store.job("r1").unwrap().state else {
        panic!("not failed")
    };
    assert_eq!(reason, "source_start_unconfirmed");
    assert!(d.source.started.borrow().is_empty());
}

#[test]
fn a_refused_start_fails_the_job_instead_of_leaving_it_to_run_unlive() {
    let d = deps(confirmed_match());
    let chosen = confirmed(&d);
    let refused = MusicSourceError::RateLimited {
        retry_after_s: None,
    };
    d.source.start_errors.borrow_mut().push(refused);
    assert_eq!(start(&d, "r1", chosen, 0), LiveStart::SourceDown);
    let State::Failed { reason } = d.store.job("r1").unwrap().state else {
        panic!("not failed")
    };
    assert_eq!(reason, "source_start_failed");
    assert!(d.source.started.borrow().is_empty());

    let chosen = confirmed(&d);
    d.source
        .start_errors
        .borrow_mut()
        .push(MusicSourceError::NotFound);
    assert_eq!(start(&d, "r2", chosen, 0), LiveStart::NotAvailable);
    let State::Failed { reason } = d.store.job("r2").unwrap().state else {
        panic!("not failed")
    };
    assert_eq!(reason, "source_not_found");
}
