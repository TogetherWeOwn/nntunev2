use nntune_music_source::{FetchKind, FileId, JobFile, JobState, MatchOutcome};

use super::fixtures::{block_on, deps, enqueue, isrc, isrc_match, recording, Deps, REC, REL};
use super::*;

pub(super) fn album_match() -> MatchOutcome {
    MatchOutcome::Match {
        release_mbid: REL.into(),
        recording_mbid: REC.into(),
        medium_no: 1,
        track_no: 1,
    }
}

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
    let d = deps(isrc_match());
    enqueue(&d, "r1", recording());
    block_on(run_tick(&d, 0)).unwrap();
    let job = d.store.job("r1").unwrap();
    assert!(
        matches!(
            job.state,
            State::Fetching {
                source_job_id: Some(_),
                ..
            }
        ),
        "{job:?}"
    );
    assert_eq!(job.due_at, POLL_SECS);
    assert_eq!(
        started_kinds(&d),
        vec![(FetchKind::Track, "t1".to_string())]
    );
    assert_eq!(d.source.started.borrow()[0].client_ref.as_str(), "r1");

    complete(&d, "r1", vec![file("f1", 1)]);
    assert_eq!(block_on(on_source_callback(&d, "sj-r1", 5)), Ok(true));
    block_on(run_tick(&d, 5)).unwrap();
    assert_eq!(d.store.job("r1").unwrap().state, State::Playable);
    assert_eq!(d.store.fulfilled(), vec!["r1".to_string()]);
    assert_eq!(d.store.notices(), vec!["r1".to_string()]);
    let submitted = d.ingest.submitted.borrow();
    assert_eq!(submitted.len(), 1);
    assert_eq!(submitted[0].file.recording_mbid.as_deref(), Some(REC));
    assert_eq!(
        submitted[0].file.sha256.as_deref(),
        Some("ab".repeat(32).as_str())
    );
    assert!(!format!("{:?}", submitted[0].link).contains("secret-token"));
}
