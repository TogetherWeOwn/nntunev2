use std::cell::{Cell, RefCell};
use std::{collections::BTreeMap, rc::Rc};

use nntune_music_source::record::MemoryRecord;
use nntune_music_source::transport::{HttpRequest, HttpResponse, Method, TransportError};
use nntune_music_source::{FetchKind, FetchRequest, HttpMusicSource, HttpTransport, JobState};
use nntune_music_source::{MusicSource, MusicSourceConfig, SourceId};
use nntune_test_music_source::{MusicSourceStub, Request, StubConfig};
use serde_json::json;

use super::{fixtures::block_on, *};

pub(super) const BASE: &str = "https://source.test";
pub(super) const KEY: &str = "nntune-service-key";
pub(super) const T0: u64 = 1_800_000_000;

#[derive(Clone)]
pub(super) struct Wire {
    pub stub: Rc<MusicSourceStub>,
    pub now: Rc<Cell<u64>>,
    pub lag: Rc<Cell<u64>>,
    pub record: Rc<MemoryRecord>,
    /// A restore of the source's ledger ended the first job.
    pub undone: Rc<Cell<bool>>,
    /// The source takes the next job, and its reply never arrives.
    pub lose_reply: Rc<Cell<bool>>,
    /// Only the route that opens starts fails.
    pub starts_down: Rc<Cell<bool>>,
    /// When the job of each used start ends.
    ends: Rc<RefCell<BTreeMap<String, u64>>>,
    runs_for: u64,
}

pub(super) type StubSource = HttpMusicSource<Wire, Rc<MemoryRecord>>;

impl Wire {
    pub(super) fn new(link_ttl_secs: u64) -> Self {
        let mut config = StubConfig::with_default_catalogue(KEY);
        (config.base_url, config.link_ttl_secs) = (BASE.into(), link_ttl_secs);
        Self::over(config)
    }

    pub(super) fn over(config: StubConfig) -> Self {
        let runs_for = config.complete_after_secs;
        let stub = Rc::new(MusicSourceStub::new(config));
        let (now, lag) = (Rc::new(Cell::new(T0)), Rc::default());
        let record = Rc::new(MemoryRecord::from_the_first());
        record.now.set(T0 as i64);
        Self {
            stub,
            now,
            lag,
            record,
            undone: Rc::default(),
            lose_reply: Rc::default(),
            starts_down: Rc::default(),
            ends: Rc::default(),
            runs_for,
        }
    }

    pub(super) fn source(&self, key: &str) -> StubSource {
        let config = MusicSourceConfig::from_settings(BASE, key).unwrap();
        HttpMusicSource::new(config, self.clone()).recorded_in(self.record.clone())
    }

    /// The start routes, which the stub does not have. A start's job is the stub's.
    /// Sonari closes a start only for a key of its own label, and only once its job is over.
    fn starts(&self, request: &mut HttpRequest) -> Option<HttpResponse> {
        let own = format!("Bearer {KEY}");
        let owns = request.headers.iter().any(|(_, value)| *value == own);
        let label = if owns { "nntune" } else { "another" };
        let (status, body) = match (request.method, request.url.strip_prefix(BASE)?) {
            (Method::Get, "/v1/keys/self") => (
                200,
                json!({"label": label, "max_jobs_in_flight": 1, "jobs_without_start": 0}),
            ),
            (Method::Post, "/v1/starts") if self.starts_down.get() => (503, json!({})),
            (Method::Post, "/v1/starts") => {
                let id = self.record.lines.borrow().len();
                (201, json!({"id": format!("start-{id}")}))
            }
            (Method::Delete, _) if !owns => (404, json!({"error": {"code": "not_found"}})),
            (Method::Delete, path) => {
                let ends = self.ends.borrow().get(path).copied();
                let runs = !self.undone.get() && ends.is_some_and(|end| self.now.get() < end);
                let state = if runs { "running" } else { "closed" };
                (200, json!({ "state": state }))
            }
            (Method::Post, path) if path.starts_with("/v1/starts/") => {
                let end = self.now.get() + self.runs_for;
                self.ends.borrow_mut().insert(path.to_owned(), end);
                request.url = format!("{BASE}/v1/jobs");
                return None;
            }
            _ => return None,
        };
        Some(HttpResponse {
            status,
            headers: vec![],
            body: body.to_string().into(),
        })
    }

    pub(super) fn call(&self, mut request: HttpRequest) -> HttpResponse {
        if let Some(answer) = self.starts(&mut request) {
            return answer;
        }
        let request = Request {
            method: ["GET", "POST"][usize::from(request.method == Method::Post)].into(),
            url: request.url,
            headers: request.headers,
            body: request.body.unwrap_or_default(),
        };
        self.now.set(self.now.get() + self.lag.get());
        let mut response = self.stub.handle(&request, self.now.get());
        if self.undone.get() && request.method == "GET" && request.url.ends_with("/v1/jobs/job-1") {
            let mut job: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
            job["status"] = "cancelled".into();
            job["failure_reason"] = "ledger_restored".into();
            response.body = job.to_string().into();
        }
        HttpResponse {
            status: response.status,
            headers: response.headers,
            body: response.body,
        }
    }
}

impl HttpTransport for Wire {
    async fn send(&self, request: HttpRequest, _ms: u32) -> Result<HttpResponse, TransportError> {
        let starts_job = request.method == Method::Post && request.body.is_some();
        let answer = self.call(request);
        match starts_job && self.lose_reply.take() {
            true => Err(TransportError::Timeout),
            false => Ok(answer),
        }
    }
    async fn sleep_ms(&self, _ms: u32) {}
}

pub(super) fn pulled(wire: &Wire) -> PulledFile {
    let source = wire.source(KEY);
    let fetch = FetchRequest {
        kind: FetchKind::Track,
        source_id: SourceId::parse("trk-3").unwrap(),
        client_ref: SourceId::parse("r1").unwrap(),
        callback_url: None,
        live: false,
    };
    let start = block_on(source.open_start(1)).unwrap();
    let job = block_on(source.start_as(&fetch, start.as_ref()));
    let job_id = job.unwrap().job_id;
    wire.now.set(T0 + 60);
    let JobState::Completed { files } = block_on(source.job_status(&job_id)).unwrap().state else {
        panic!("stub job not done");
    };
    let link = block_on(source.signed_link(&job_id, &files[0].file_id, &|| wire.now.get()));
    let file = json!({ "file_id": files[0].file_id.as_str(), "bytes": files[0].bytes, "status": "pending" });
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
    let wire = Wire::new(45);
    let mut file = pulled(&wire);
    let regrant = SourceRegrant(wire.source(KEY));
    let clock = || wire.now.get();
    wire.now.set(T0 + 600);
    let fresh = block_on(regrant.regrant(&file, &clock)).unwrap();
    assert!(fresh.is_usable(clock()) && fresh.url.starts_with(BASE));
    assert!(fresh.expires_at_unix > file.link.expires_at_unix);
    let lapsed = || clock() + 45;
    let err = block_on(regrant.regrant(&file, &lapsed)).unwrap_err();
    assert_eq!((err.retryable, err.code), (true, "link_expired"));
    let overlong = || clock() - 1_000;
    let err = block_on(regrant.regrant(&file, &overlong)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "link_unusable"));
    let revoked = SourceRegrant(wire.source("revoked-key"));
    let err = block_on(revoked.regrant(&file, &clock)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "source_unauthorized"));
    file.file.file_id = "99-99.flac".into();
    let err = block_on(regrant.regrant(&file, &clock)).unwrap_err();
    assert_eq!((err.retryable, err.code), (false, "source_file_gone"));
    file.source_job_id = "not a job".into();
    let err = block_on(regrant.regrant(&file, &clock)).unwrap_err();
    assert_eq!(err.code, "invalid_source_id");
}

#[test]
fn a_slow_listing_uses_the_receipt_clock() {
    let wire = Wire::new(900);
    let file = pulled(&wire);
    wire.lag.set(100);
    let regrant = SourceRegrant(wire.source(KEY));
    let link = block_on(regrant.regrant(&file, &|| wire.now.get())).unwrap();
    assert_eq!(link.expires_at_unix, T0 + 60 + 100 + 900);
}
