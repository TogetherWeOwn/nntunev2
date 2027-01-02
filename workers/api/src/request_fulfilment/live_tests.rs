use nntune_music_source::record::Line;
use nntune_music_source::{FetchKind, MatchBasis, MatchOutcome, MusicSourceError, ReviewReason};
use nntune_music_source::{HttpMusicSource, MusicSource, MusicSourceConfig};

use super::fixtures::{block_on, confirmed_match, deps, enqueue, recording, REC};
use super::live;
use super::live_stub_tests::{Wire, BASE, KEY, T0};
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
        &d.source, &d.store, callback, id, REC, chosen, now, 4,
    ))
    .unwrap()
}

use super::fixtures::Deps;

#[test]
fn play_now_brings_in_the_whole_confirmed_release_and_publishes_it_together() {
    let d = deps(confirmed_match());
    let chosen = confirmed(&d);
    assert_eq!(start(&d, "r1", chosen, 10), LiveStart::Started);
    let sent = d.source.started.borrow();
    let first = &sent[0];
    let got = (
        first.kind,
        first.source_id.as_str(),
        first.client_ref.as_str(),
    );
    assert_eq!(got, (FetchKind::Album, "alb-1", "r1"));
    assert_eq!(
        (first.callback_url.as_deref(), first.live),
        (Some(CALLBACK), false)
    );
    drop(sent);
    let job = d.store.job("r1").unwrap();
    assert_eq!(job.priority, LIVE_PRIORITY);
    assert!(job.state.holds_source_slot());

    // The requested song arrives first; the rest of the release is held back.
    d.ingest.reserved.borrow_mut().push("f2".into());
    complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
    assert_eq!(block_on(on_source_callback(&d, "sj-r1", 20)), Ok(true));
    let mut at = 20;
    while d.ingest.submitted.borrow().is_empty() {
        block_on(run_tick(&d, at)).unwrap();
        at += 1;
        assert!(at < 30, "{:?}", d.store.job("r1").unwrap().state);
    }
    block_on(run_tick(&d, at)).unwrap();
    assert_eq!(d.ingest.submitted.borrow().len(), 1);
    assert!(
        d.ingest.released.borrow().is_empty(),
        "no single track plays"
    );
    assert!(d.store.fulfilled().is_empty());

    d.ingest.reserved.borrow_mut().clear();
    while d.store.job("r1").unwrap().state != State::Playable {
        at += POLL_SECS;
        block_on(run_tick(&d, at)).unwrap();
        assert!(at < 2 * 3600, "{:?}", d.store.job("r1").unwrap().state);
    }
    assert_eq!(*d.ingest.released.borrow(), ["r1:f1", "r1:f2"]);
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

/// Play now at a source with starts, and whether its request then waits for a slot.
fn play_at(source: &impl MusicSource, limit: u32) -> (LiveStart, bool) {
    let d = deps(confirmed_match());
    let (chosen, now) = (confirmed(&d), T0 as i64);
    let play = start_live(source, &d.store, None, "r1", REC, chosen, now, limit);
    let outcome = block_on(play).unwrap();
    let waits = !matches!(d.store.job("r1").unwrap().state, State::Failed { .. });
    (outcome, waits)
}

#[test]
fn play_now_is_refused_when_no_start_can_open_and_waits_only_for_a_taken_slot() {
    let refused = (LiveStart::SourceDown, false);
    let unrecorded = Wire::new(900);
    let config = MusicSourceConfig::from_settings(BASE, KEY).unwrap();
    let source = HttpMusicSource::new(config, unrecorded.clone());
    assert_eq!(play_at(&source, 1), refused, "no record is bound");
    let other_cap = Wire::new(900);
    assert_eq!(play_at(&other_cap.source(KEY), 2), refused, "another cap");
    let down = Wire::new(900);
    down.starts_down.set(true);
    assert_eq!(play_at(&down.source(KEY), 1), refused, "no start route");
    let restored = Wire::new(900);
    let (at, restore, cutoff) = (T0 as i64, T0 as i64, T0 as i64);
    let line = Line::Restored {
        at,
        restore,
        cutoff,
    };
    restored.record.lines.borrow_mut().push(line);
    assert_eq!(play_at(&restored.source(KEY), 1), refused, "a restore");

    let full = Wire::new(900);
    let source = full.source(KEY);
    assert!(block_on(source.open_start(1)).unwrap().is_some());
    assert_eq!(play_at(&source, 1), (LiveStart::Started, true));
    for wire in [unrecorded, other_cap, down, restored, full] {
        assert!(wire.stub.seen().is_empty(), "no job was asked for");
    }
}

#[test]
fn a_refused_play_now_leaves_a_shared_request_to_the_cron() {
    let d = deps(confirmed_match());
    let wire = Wire::new(900);
    wire.starts_down.set(true);
    let (chosen, now) = (confirmed(&d), T0 as i64);
    let source = wire.source(KEY);
    let play = start_live(&source, &d.store, None, "r1", REC, chosen, now, 1);
    assert_eq!(block_on(play), Ok(LiveStart::SourceDown));
    // Another member still waits for the same request, and the source works again.
    block_on(run_tick(&d, now + POLL_SECS)).unwrap();
    assert!(d.store.job("r1").unwrap().state.source_job_id().is_some());
}

#[test]
fn live_joins_a_tick_that_started_between_insert_and_reload() {
    use std::future::Future;
    use std::task::{Context, Waker};

    let mut d = deps(confirmed_match());
    d.store.reload = Some(Default::default());
    let chosen = confirmed(&d);
    let mut play = std::pin::pin!(start_live(
        &d.source, &d.store, None, "r1", REC, chosen, 10, 4
    ));
    assert!(play
        .as_mut()
        .poll(&mut Context::from_waker(Waker::noop()))
        .is_pending());
    block_on(run_tick(&d, 10)).unwrap();
    let claimed = d.store.job("r1").unwrap();
    assert!(claimed.state.source_job_id().is_some());
    assert_eq!(block_on(play), Ok(LiveStart::Started));
    assert_eq!(d.source.started.borrow().len(), 1);
    assert_eq!(d.store.job("r1").unwrap().version, claimed.version);
}
