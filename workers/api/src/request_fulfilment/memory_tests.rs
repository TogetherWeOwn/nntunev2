use std::future::Future;

use futures_util::FutureExt;
use nntune_music_source::{
    wire::WireJob, FetchJob, FetchKind, FetchRequest, FileId, JobState, MusicSource,
    MusicSourceError, SourceId,
};

use super::memory::{FakeIngest, MemorySource, MemoryStore};
use super::*;

fn now<F: Future>(future: F) -> F::Output {
    future.now_or_never().expect("fakes never pend")
}

fn job(id: &str, origin: &str) -> FulfilmentJob {
    let json = format!(
        r#"{{"request_id":"{id}","target":{{"kind":"recording","mbid":"{id}"}},
        "origin":"{origin}","state":{{"state":"queued"}},"attempts":0,"due_at":0,
        "created_at":0,"updated_at":0,"version":0,"last_error":null}}"#
    );
    serde_json::from_str(&json).unwrap()
}

#[test]
fn memory_store_saves_by_compare_and_set_and_notifies_humans_only() {
    let store = MemoryStore::default();
    for origin in ["human", "auto-popular"] {
        let queued = job(origin, origin);
        assert_eq!(now(store.insert(&queued)), Ok(true));
        let playable = FulfilmentJob {
            state: State::Playable,
            ..queued
        };
        assert_eq!(now(store.save(&playable, 7)), Ok(false));
        assert_eq!(now(store.save(&playable, 0)), Ok(true));
        assert_eq!(store.job(origin).unwrap().version, 1);
    }
    assert_eq!(store.fulfilled(), vec!["human".to_string()]);
    assert_eq!(store.notices(), vec!["human".to_string()]);
}

#[test]
fn fakes_replay_idempotently_and_refuse_what_their_contracts_refuse() {
    let source = MemorySource::default();
    let id = |s: &str| SourceId::parse(s).unwrap();
    let start = |kind, track| FetchRequest {
        kind,
        source_id: id(track),
        client_ref: id("r1"),
        callback_url: None,
        live: false,
    };
    let first = now(source.start_fetch(&start(FetchKind::Track, "t1"))).unwrap();
    let (f1, f2) = (FileId::parse("f1").unwrap(), FileId::parse("f2").unwrap());
    let clock = || 1_000;
    let unfinished = now(source.signed_link(&first.job_id, &f1, &clock));
    assert_eq!(unfinished, Err(MusicSourceError::NotFound));
    let wire = r#"{"id":"sj-r1","type":"track","catalog_id":"t1","status":"done",
        "tracks":[{"status":"done","file":"f1","bytes":1}]}"#;
    let done = FetchJob::try_from(serde_json::from_str::<WireJob>(wire).unwrap()).unwrap();
    source.jobs.borrow_mut().insert("sj-r1".into(), done);
    let replay = now(source.start_fetch(&start(FetchKind::Track, "t1"))).unwrap();
    assert!(matches!(replay.state, JobState::Completed { .. }));
    for (kind, track) in [(FetchKind::Album, "t1"), (FetchKind::Track, "t2")] {
        let conflict = now(source.start_fetch(&start(kind, track)));
        let refused = MusicSourceError::BadResponse("job does not match the request");
        assert_eq!(conflict, Err(refused));
    }
    let unlisted = now(source.signed_link(&first.job_id, &f2, &clock));
    assert_eq!(unlisted, Err(MusicSourceError::NotFound));
    let link = now(source.signed_link(&first.job_id, &f1, &clock)).unwrap();
    assert!(link.is_usable(1_000));

    let ingest = FakeIngest::default();
    let file: FileProgress = serde_json::from_str(
        r#"{"file_id":"f1","bytes":1,"status":"pending",
        "sha256":"abababababababababababababababababababababababababababababababab"}"#,
    )
    .unwrap();
    let mut pulled = PulledFile {
        request_id: "r1".into(),
        source_job_id: "sj-r1".into(),
        link,
        file,
        release_mbid: None,
    };
    let unproven = now(ingest.submit(&pulled)).unwrap_err().code;
    assert_eq!(unproven, "fulfilment_proof_missing");
    let audio = super::fixtures::audio_of("f1");
    pulled.file.proof = Some(super::fixtures::proof(super::fixtures::REL, (1, 1), audio));
    let (ticket, staged) = now(ingest.submit(&pulled)).unwrap();
    assert_eq!(staged, None);
    assert_eq!(now(ingest.submit(&pulled)), Ok((ticket.clone(), None)));
    assert_eq!(ingest.submitted.borrow().len(), 1);
    assert_eq!(now(ingest.poll(&ticket)), Ok(IngestStatus::Playable));
    assert_eq!(now(ingest.poll("nope")).unwrap_err().code, "unknown_ticket");
    let fresh = FakeIngest::default();
    let mut undigested = pulled.clone();
    undigested.file.sha256 = None;
    assert!(now(fresh.submit(&undigested)).is_ok());
    assert_eq!(fresh.submitted.borrow().len(), 1);
    for (bytes, sha256) in [(None, Some("ab".repeat(32))), (Some(1), Some("ab".into()))] {
        let mut bare = pulled.clone();
        (bare.file.bytes, bare.file.sha256) = (bytes, sha256);
        let code = now(ingest.submit(&bare)).unwrap_err().code;
        assert_eq!(code, "unverifiable_file");
    }
}
