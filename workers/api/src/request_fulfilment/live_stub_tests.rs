//! The regrant against the in-process source stub (wire contract v2): the
//! HTTP client over its job and file-listing routes.

use std::cell::Cell;
use std::rc::Rc;

use nntune_music_source::transport::{HttpRequest, HttpResponse, Method, TransportError};
use nntune_music_source::{FetchKind, FetchRequest, HttpMusicSource, HttpTransport, JobState};
use nntune_music_source::{MusicSource, MusicSourceConfig, SourceId};
use nntune_test_music_source::{MusicSourceStub, Request, StubConfig};
use serde_json::json;

use super::fixtures::block_on;
use super::*;

pub(super) const BASE: &str = "https://source.test";
pub(super) const KEY: &str = "nntune-service-key";
pub(super) const T0: u64 = 1_800_000_000;

/// The stub as the client's transport, on a shared clock.
#[derive(Clone)]
pub(super) struct Wire {
    pub stub: Rc<MusicSourceStub>,
    pub now: Rc<Cell<u64>>,
    /// Seconds each call takes.
    pub lag: Rc<Cell<u64>>,
}

impl Wire {
    pub(super) fn new() -> Self {
        let mut config = StubConfig::with_default_catalogue(KEY);
        config.base_url = BASE.into();
        let stub = Rc::new(MusicSourceStub::new(config));
        let (now, lag) = (Rc::new(Cell::new(T0)), Rc::default());
        Self { stub, now, lag }
    }

    pub(super) fn source(&self, key: &str) -> HttpMusicSource<Wire> {
        let config = MusicSourceConfig::from_settings(BASE, key).unwrap();
        HttpMusicSource::new(config, self.clone())
    }

    /// With a `timeout_ms` per listing attempt.
    fn regrant(&self, key: &str, timeout_ms: u32) -> SourceRegrant<HttpMusicSource<Wire>> {
        let config = MusicSourceConfig::from_settings(BASE, key)
            .unwrap()
            .with_limits(timeout_ms, 1, 1);
        SourceRegrant::new(HttpMusicSource::new(config.clone(), self.clone()), &config)
    }

    pub(super) fn call(&self, request: HttpRequest) -> HttpResponse {
        let request = Request {
            method: ["GET", "POST"][usize::from(request.method == Method::Post)].into(),
            url: request.url,
            headers: request.headers,
            body: request.body.unwrap_or_default(),
        };
        self.now.set(self.now.get() + self.lag.get());
        let r = self.stub.handle(&request, self.now.get());
        let (status, headers, body) = (r.status, r.headers, r.body);
        HttpResponse {
            status,
            headers,
            body,
        }
    }
}

impl HttpTransport for Wire {
    async fn send(&self, request: HttpRequest, _ms: u32) -> Result<HttpResponse, TransportError> {
        Ok(self.call(request))
    }
    async fn sleep_ms(&self, _ms: u32) {}
}

fn pulled(wire: &Wire) -> PulledFile {
    let source = wire.source(KEY);
    let fetch = FetchRequest {
        kind: FetchKind::Track,
        source_id: SourceId::parse("trk-3").unwrap(),
        client_ref: SourceId::parse("r1").unwrap(),
        callback_url: None,
    };
    let job_id = block_on(source.start_fetch(&fetch)).unwrap().job_id;
    wire.now.set(T0 + 60);
    let JobState::Completed { files } = block_on(source.job_status(&job_id)).unwrap().state else {
        panic!("stub job not done");
    };
    let link = block_on(source.signed_link(&job_id, &files[0].file_id, T0 + 60));
    let (file_id, bytes) = (files[0].file_id.as_str(), files[0].bytes);
    let file = json!({ "file_id": file_id, "bytes": bytes, "status": "pending" });
    PulledFile {
        request_id: "r1".into(),
        source_job_id: job_id.to_string(),
        link: link.unwrap(),
        file: serde_json::from_value(file).unwrap(),
        release_mbid: None,
    }
}

#[test]
fn a_regrant_is_a_fresh_link_from_the_listing_or_a_fixed_refusal() {
    let wire = Wire::new();
    let mut file = pulled(&wire);
    let regrant = wire.regrant(KEY, 15_000);
    wire.now.set(T0 + 600);
    let fresh = block_on(regrant.regrant(&file, T0 + 600)).unwrap();
    assert!(fresh.is_usable(T0 + 600) && fresh.url.starts_with(BASE));
    assert!(fresh.expires_at_unix > file.link.expires_at_unix);
    // A listing that answers 100 s after it was sent (the client's
    // lifetime check runs on the request-start clock).
    wire.lag.set(100);
    let slow = block_on(wire.regrant(KEY, 120_000).regrant(&file, T0 + 600));
    assert!(slow.unwrap().is_usable(T0 + 700));
    wire.lag.set(0);
    let err = block_on(wire.regrant("revoked-key", 15_000).regrant(&file, T0 + 600)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "source_unauthorized"));
    file.file.file_id = "99-99.flac".into();
    let err = block_on(regrant.regrant(&file, T0 + 600)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "source_file_gone"));
    file.source_job_id = "not a job".into();
    let err = block_on(regrant.regrant(&file, T0 + 600)).unwrap_err();
    assert_eq!(err.code, "invalid_source_id");
}
