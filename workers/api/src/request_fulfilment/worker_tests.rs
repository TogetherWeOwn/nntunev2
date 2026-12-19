use nntune_music_source::{FetchKind, FileId, JobFile, JobState, MatchOutcome, Upc};

use super::fixtures::{block_on, confirmed_match, deps, enqueue, isrc, recording, Deps, REC, REL};
use super::matching_tests::album_on;
use super::*;

pub(super) fn file(id: &str, track_no: u32) -> JobFile {
    JobFile {
        file_id: FileId::parse(id).unwrap(),
        isrc: Some(isrc(track_no)),
        upc: None,
        disc_number: Some(1),
        track_number: Some(track_no),
        duration_ms: Some(200_000),
        bytes: Some(1024),
        sha256: Some("ab".repeat(32)),
    }
}

pub(super) fn started_kinds(d: &Deps) -> Vec<(FetchKind, String)> {
    d.source
        .started
        .borrow()
        .iter()
        .map(|r| (r.kind, r.source_id.to_string()))
        .collect()
}

pub(super) fn complete(d: &Deps, request_id: &str, files: Vec<JobFile>) {
    let mut jobs = d.source.jobs.borrow_mut();
    jobs.get_mut(&format!("sj-{request_id}")).unwrap().state = JobState::Completed { files };
}

#[test]
fn a_confirmed_match_runs_through_to_playable_and_notifies() {
    let d = deps(confirmed_match());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert!(job.state.source_job_id().is_some(), "{job:?}");
    assert_eq!(job.due_at, POLL_SECS);
    let album = vec![(FetchKind::Album, "alb-1".to_string())];
    assert_eq!(started_kinds(&d), album);
    assert_eq!(d.source.started.borrow()[0].client_ref.as_str(), "r1");
    complete(&d, "r1", vec![file("f1", 1)]);
    assert_eq!(block_on(on_source_callback(&d, "sj-r1", 5)), Ok(true));
    // First the file is checked, then it is published, then it plays.
    block_on(run_tick(&d, 5)).unwrap();
    assert!(d.ingest.submitted.borrow().is_empty());
    assert_eq!(d.ingest.checked.borrow().len(), 1);
    block_on(run_tick(&d, 5)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.store.fulfilled(), vec!["r1".to_string()]);
    assert_eq!(d.store.notices(), vec!["r1".to_string()]);
    let submitted = d.ingest.submitted.borrow();
    assert_eq!(submitted.len(), 1);
    assert_eq!(submitted[0].file.recording_mbid.as_deref(), Some(REC));
    let sha = "ab".repeat(32);
    assert_eq!(submitted[0].file.sha256.as_deref(), Some(sha.as_str()));
    assert!(!format!("{:?}", submitted[0].link).contains("secret-token"));
}

/// Release `REL`, confirmed by the mirror's barcode alone: the source's `t1`
/// carries a code the mirror gives `REL`, and nothing else names the release.
fn decided_by_barcode() -> Deps {
    let mut d = deps(MatchOutcome::NeedsReview { reasons: vec![] });
    let mut t1 = d.source.results["GBAAA0000001"][0].clone();
    t1.upc = Some(Upc::parse("012345678905").unwrap());
    d.source.results.insert("GBAAA0000001".into(), vec![t1]);
    d.mirror.barcodes.insert("t1".into(), album_on(REL));
    let target = Target {
        kind: TargetKind::Release,
        mbid: REL.into(),
    };
    enqueue(&d, "r1", target);
    block_on(run_tick(&d, 0)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert!(
        matches!(&job.state, State::Fetching { chosen, .. } if chosen.by_barcode),
        "{job:?}"
    );
    complete(&d, "r1", vec![file("f1", 1)]);
    d
}

#[test]
fn a_match_the_barcode_decided_is_dropped_once_the_barcode_stops_deciding_it() {
    let dropped = |d: &Deps| d.store.job("r1").unwrap().state.as_str() == "failed";

    // The code moves before the files arrive: nothing is downloaded.
    let mut d = decided_by_barcode();
    d.mirror.barcodes.clear();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    assert!(dropped(&d));
    assert!(d.ingest.checked.borrow().is_empty());

    // The code moves after the files are submitted: nothing is released.
    let mut d = decided_by_barcode();
    d.ingest.pending = vec!["f1".into()];
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    block_on(run_tick(&d, POLL_SECS)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert!(matches!(job.state, State::Ingesting { .. }), "{job:?}");
    d.mirror.barcodes.clear();
    d.ingest.pending.clear();
    block_on(run_tick(&d, 2 * POLL_SECS)).unwrap();
    assert!(dropped(&d));
    assert_eq!(d.ingest.submitted.borrow().len(), 1);
    assert!(d.ingest.released.borrow().is_empty());

    // Nothing moved: the same match plays.
    let d = decided_by_barcode();
    for now in [POLL_SECS, POLL_SECS, 2 * POLL_SECS] {
        block_on(run_tick(&d, now)).unwrap();
    }
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
}

/// Codes, tags and verified bytes all travel with swapped audio, so files
/// that carry codes fill a position only as the exact reference there.
#[test]
fn files_with_codes_publish_only_the_exact_reference_at_each_position() {
    use super::fixtures::audio_of;
    let not_heard = State::Failed {
        reason: "not_on_source".into(),
    };
    let swapped = State::Failed {
        reason: "album_tracklist_mismatch".into(),
    };
    // (case, setup, end state, files published)
    type Case = (&'static str, fn(&mut Deps), State, usize);
    let cases: [Case; 4] = [
        ("each file its reference", |_| {}, State::Playable, 2),
        (
            "swapped under copied codes and tags",
            |d| {
                d.ingest.decoded.insert("f1".into(), audio_of("f2"));
                d.ingest.decoded.insert("f2".into(), audio_of("f1"));
            },
            swapped,
            0,
        ),
        (
            "no reference at 1-2",
            |d| {
                d.ingest
                    .approved
                    .get_mut(REL)
                    .unwrap()
                    .retain(|r| r.at != (1, 2))
            },
            not_heard.clone(),
            0,
        ),
        (
            "held at 1-2 with other audio",
            |d| {
                d.ingest.held.insert("f2".into(), "mf-f2".into());
                d.ingest
                    .decoded
                    .insert("f2".into(), audio_of("an owner's file"));
            },
            not_heard,
            0,
        ),
    ];
    for (case, setup, want, published) in cases {
        let mut d = deps(confirmed_match());
        setup(&mut d);
        enqueue(&d, "r1", recording());
        block_on(run_tick(&d, 0)).unwrap();
        complete(&d, "r1", vec![file("f1", 1), file("f2", 2)]);
        for at in 1..4 {
            block_on(run_tick(&d, at * POLL_SECS)).unwrap();
        }
        assert_eq!(d.store.job("r1").unwrap().state, want, "{case}");
        assert_eq!(d.ingest.submitted.borrow().len(), published, "{case}");
        let released = d.ingest.released.borrow().len();
        assert_eq!(released, published, "{case}");
        assert_eq!(
            d.store.notices().len(),
            usize::from(published > 0),
            "{case}"
        );
    }
}
