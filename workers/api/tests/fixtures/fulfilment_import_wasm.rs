//! A Sonari delivery through the real handoff (check, placement, decode,
//! digest, upload, staging), the fulfilment upload path, the release that
//! publishes staged imports and the 0109 and 0121 statements, with
//! a synthetic S3 endpoint and a disposable database. Only the fingerprint is
//! a stand-in: most tones here are too short for the core's, so the caller
//! supplies a labelled one.
//! [`fulfilment_release_test`] runs whole requests through the real worker,
//! matching, review, mirror and job store too; only Sonari is in memory.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use futures_util::{
    lock::Mutex,
    stream::{self, LocalBoxStream, Stream, StreamExt},
};
use nntune_core::flac_import::FlacImporter;
use nntune_ingest::multipart::s3_completion::S3CompletionSender;
use nntune_music_source::{
    transport::HttpRequest, FileId, Isrc, JobFile, JobState, MusicSourceConfig, SignedLink,
    SourceId, SourceTrack, Upc,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_postgres::Client;
use wasm_bindgen::prelude::*;
use worker::js_sys::{Array, Uint8Array};
use worker::Env;

use crate::{
    handlers::{private_trial::registration::connect_stage_role, StoreError},
    ingest_session_auth::{Action, Grant},
    ingest_session_caller::{Authorization, CurrentAuthorization},
    ingest_session_key::CreateScope,
    ingest_session_request::Request,
    native_rest::{issue_credential, Pepper, Scope as AuthScope},
    postgres::{PgClient, PgConnect, PgQuery},
    request_fulfilment::{
        enqueue_request,
        import::Decoded,
        import_store::{self, Fingerprint, Scope},
        memory::MemorySource,
        placement::{place, At, Placement, Reference, Slot},
        publication,
        reference::{self, intake, PlacementGate, Recorded, NOT_READY},
        review, run_tick,
        runtime_ingest::{link_covers, publish, store_import, Tags, Uploader},
        service_admission::release_held,
        stored_import::{self, decoded, Imported},
        Checked, Download, Entry, FileProgress, FileStatus, FulfilmentDeps, FulfilmentSettings,
        FulfilmentStore, HandoffError, IngestHandoff, IngestSink, IngestStatus, PgFulfilmentStore,
        PgMirror, PulledFile, Regrant, Released, Requester, ReviewDecision, SinkFile,
        SourceHandoff, Staged, State, Target, TargetKind, VerifiedFile, POLL_SECS,
    },
    storage_digest_read::uuid_text,
    worker_entry::now_millis,
};

const WRITER: &str = "fulfilment_import_fixture_writer";
/// The disposable database's owner, which runs the job store and mirror
/// statements the fixture writer has no grant for.
const APP: (&str, &str) = ("FULFILMENT_FIXTURE_APP", "postgres");
/// The API login the intake runs on, with only what 0109 grants the API
/// runtime on new imports.
const API: (&str, &str) = ("FULFILMENT_FIXTURE_API", "fulfilment_import_fixture_api");
const BUCKET: &str = "completion-fixture-staging";
const SOURCE: &str = "https://source.fixture.test";

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn id(fill: u8) -> [u8; 16] {
    let mut bytes = [fill; 16];
    bytes[6] = 0x40;
    bytes[8] = 0x80;
    bytes
}

#[derive(Deserialize)]
struct Call {
    op: String,
    library: u8,
    owner: String,
    #[serde(default)]
    request: String,
    #[serde(default)]
    tags: Option<TagsIn>,
    /// Records a labelled stand-in fingerprint instead of the core's.
    #[serde(default)]
    fingerprint: bool,
    /// Submits with no placement, as a file placed by its tags and an
    /// owner's listen, or by a code, would be.
    #[serde(default)]
    unproven: bool,
    /// The private plan of originals, as the secret holds it.
    #[serde(default)]
    plan: String,
    /// A publication is in flight while the intake runs.
    #[serde(default)]
    claimed: bool,
    /// The body each download serves in turn; the last repeats.
    #[serde(default)]
    serve: Vec<usize>,
    #[serde(default)]
    run: Option<Run>,
    /// What a release publishes: each ticket at its position, with the
    /// import it staged.
    #[serde(default)]
    entries: Vec<EntryIn>,
    #[serde(default)]
    tickets: Vec<String>,
}

#[derive(Deserialize)]
struct EntryIn {
    ticket: String,
    disc: u32,
    track: u32,
    #[serde(default)]
    import: Option<String>,
    #[serde(default)]
    covers: Vec<u8>,
}

#[derive(Deserialize)]
struct TagsIn {
    release: String,
    recording: String,
    disc: i32,
    track: i32,
    title: String,
    artist: String,
    album: String,
}

struct Served {
    bodies: Vec<Vec<u8>>,
    opened: Cell<usize>,
}

impl Download for &Served {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, _: HttpRequest) -> Result<Self::Body, HandoffError> {
        let at = self.opened.replace(self.opened.get() + 1);
        let body = self.bodies[at.min(self.bodies.len() - 1)].clone();
        let parts: Vec<_> = body.chunks(65_536).map(|c| Ok(c.to_vec())).collect();
        Ok(stream::iter(parts).boxed_local())
    }
}

/// Where maintainers keep originals: `MASTERS/{n}` serves body `n` once
/// they are up, and is gone before.
struct Masters<'a> {
    bodies: &'a [Vec<u8>],
    up: Cell<bool>,
    opened: Cell<usize>,
}

const MASTERS: &str = "https://masters.fixture.test";

impl Download for &Masters<'_> {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        let gone = || HandoffError {
            retryable: true,
            code: "link_gone",
        };
        let n = request
            .url
            .strip_prefix(MASTERS)
            .and_then(|p| p.strip_prefix('/'));
        let n: usize = n.and_then(|n| n.parse().ok()).ok_or_else(gone)?;
        let body = self
            .bodies
            .get(n)
            .filter(|_| self.up.get())
            .ok_or_else(gone)?;
        self.opened.set(self.opened.get() + 1);
        let parts: Vec<_> = body.chunks(65_536).map(|c| Ok(c.to_vec())).collect();
        Ok(stream::iter(parts).boxed_local())
    }
}

/// A labelled stand-in, since most tones here are too short to fingerprint.
/// The placement gate as a call sets it: claimed, or idle.
struct Gate(bool);

impl PlacementGate for Gate {
    async fn idle(&self) -> bool {
        !self.0
    }

    async fn hold(&self, _: &impl PgQuery, _: &str) -> bool {
        !self.0
    }

    async fn settle(&self, _: &mut impl PgConnect) {}
}

fn stand_in() -> Fingerprint {
    Fingerprint {
        version: "test-stand-in/1".into(),
        bytes: b"not an acoustic fingerprint".to_vec(),
    }
}

fn outcome(outcome: &Result<Recorded, HandoffError>) -> Value {
    match outcome {
        Ok(recorded) => json!({ "Ok": matches!(recorded, Recorded::New) }),
        Err(e) => json!({ "Err": e.code }),
    }
}

fn outcomes(intake: &Result<Vec<Result<Recorded, HandoffError>>, HandoffError>) -> Value {
    match intake {
        Ok(outcomes) => outcomes.iter().map(outcome).collect(),
        Err(e) => json!({ "Err": e.code }),
    }
}

struct Fresh;

impl Regrant for Fresh {
    async fn regrant(
        &self,
        _: &PulledFile,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError> {
        Ok(link(now_unix()))
    }
}

fn link(now: u64) -> SignedLink {
    SignedLink {
        url: format!("{SOURCE}/v1/jobs/job-1/files/01.flac"),
        expires_at_unix: now + 900,
    }
}

struct Sink<'a, R, S> {
    uploader: Uploader<'a, R, S>,
    writer: Mutex<Client>,
    owner: &'a str,
    ids: ([u8; 16], [u8; 16]),
    text: (String, String),
    tags: Tags,
    /// Names each file's position as production does; without it every file
    /// is at `tags`. A release needs it.
    mirror: Option<&'a PgMirror<PgClient>>,
    /// The API login, which drops what a job no longer releases.
    api: Option<&'a Mutex<PgClient>>,
    fingerprint: Option<Fingerprint>,
    stored: RefCell<Option<Value>>,
    /// Each cover the last release linked: by import and picture type.
    linked: RefCell<Vec<(String, u8, Option<bool>)>>,
    /// Reports every ticket as still ingesting, so a run can change stored
    /// state between the files' check and their release.
    hold: Cell<bool>,
}

impl<R, S> Sink<'_, R, S> {
    /// The cron's gate: whether the writer may deliver new imports.
    async fn ready(&self) -> Value {
        let writer = self.writer.lock().await;
        match import_store::delivery_ready(&writer).await {
            Ok(ready) => json!(ready),
            Err(_) => json!("unconfirmed"),
        }
    }

    fn scope(&self) -> Scope<'_> {
        Scope {
            owner: self.owner,
            environment: &self.text.0,
            library: &self.text.1,
        }
    }

    async fn tags(&self, file: SinkFile<'_>) -> Result<Tags, HandoffError> {
        match self.mirror {
            Some(mirror) => mirror.fulfilment_tags(file).await,
            None => Ok(self.tags.clone()),
        }
    }
}

fn failed(code: &'static str) -> HandoffError {
    HandoffError {
        retryable: false,
        code,
    }
}

impl<R, S> IngestSink for &Sink<'_, R, S>
where
    R: AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
    S: Fn() -> Option<S3CompletionSender>,
{
    async fn ingest<B, O>(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        imported: &Imported,
        open: O,
    ) -> Result<Option<Staged>, HandoffError>
    where
        B: Stream<Item = Result<Vec<u8>, ()>>,
        O: AsyncFn() -> Result<B, HandoffError>,
    {
        let fingerprint =
            (self.fingerprint.as_ref()).ok_or(failed("fulfilment_fingerprint_unavailable"))?;
        let tags = self.tags(file).await?;
        let mut writer = self.writer.lock().await;
        let stored = store_import(
            &self.uploader,
            &mut writer,
            self.scope(),
            ticket,
            &tags,
            imported,
            fingerprint,
            open,
        )
        .await?;
        *self.stored.borrow_mut() = Some(json!({
            "import": stored.import, "object": stored.object, "uploaded": stored.uploaded,
            "covers": stored.covers,
        }));
        Ok(Some(Staged {
            import: stored.import,
            covers: stored.covers,
        }))
    }

    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        let writer = self.writer.lock().await;
        let (environment, library) = self.ids;
        let found = publication::published(&writer, ticket, self.owner, environment, library);
        let found = found.await.map_err(|_| failed("status"))?;
        let status = match self.hold.get() {
            true => IngestStatus::Pending,
            false => IngestStatus::Playable,
        };
        Ok(found.then_some(status))
    }

    async fn serving(&self, file: SinkFile<'_>) -> Result<Option<String>, HandoffError> {
        let tags = self.tags(file).await?;
        let writer = self.writer.lock().await;
        let (environment, library) = self.ids;
        let owner = (self.owner, environment, library);
        let serving = publication::serving(&writer, tags.track_row(), owner);
        serving.await.map_err(|_| failed("serving"))
    }

    async fn audio(&self, ticket: &str) -> Result<Option<Decoded>, HandoffError> {
        let writer = self.writer.lock().await;
        let (environment, library) = self.ids;
        let audio = publication::audio(&writer, ticket, self.owner, environment, library);
        audio.await.map_err(|_| failed("audio"))
    }

    /// The runtime's release without the placement gate: held tickets and
    /// staged imports go out in one transaction, confirmed against the mirror,
    /// then their covers link.
    async fn release(&self, release: &str, entries: &[Entry]) -> Result<(), HandoffError> {
        let mirror = self
            .mirror
            .ok_or(failed("fixture_release_needs_the_mirror"))?;
        let until = i64::try_from(self.uploader.upload_by).map_err(|_| failed("until"))?;
        let tickets: Vec<String> = entries.iter().map(|e| e.ticket.clone()).collect();
        let scope = self.scope();
        let mut writer = self.writer.lock().await;
        let released = release_held(&mut writer, None, self.owner, &tickets, async |tx| {
            publish(tx, None, scope, mirror, (release, entries), until).await
        })
        .await;
        (released.map_err(|()| failed("release"))?).ok_or(failed("fulfilment_proof_changed"))?;
        *self.linked.borrow_mut() = link_covers(&mut writer, scope, entries, until).await;
        Ok(())
    }

    async fn released(&self, release: &str, entries: &[Entry]) -> Result<Released, HandoffError> {
        let mut writer = self.writer.lock().await;
        let read = writer.transaction().await.map_err(|_| failed("released"))?;
        let released = publication::released(&read, self.scope(), release, entries).await;
        released.map_err(|()| failed("released"))
    }

    /// Stands for a file still being stored while `hold` is set.
    async fn staged(&self, import: &str) -> Result<Option<Decoded>, HandoffError> {
        if self.hold.get() {
            return Err(HandoffError {
                retryable: true,
                code: "fixture_held",
            });
        }
        let writer = self.writer.lock().await;
        let audio = import_store::staged_audio(&*writer, self.scope(), import).await;
        audio.map_err(|_| failed("staged"))
    }

    async fn unstage(&self, tickets: &[String]) -> Result<(), HandoffError> {
        let api = self.api.ok_or(failed("fixture_unstage_needs_the_api"))?;
        let unstaged = import_store::unstage(&*api.lock().await, self.scope(), tickets).await;
        unstaged.map(drop).map_err(|_| failed("unstage"))
    }

    async fn link_covers(&self, entries: &[Entry]) {
        let Ok(until) = i64::try_from(self.uploader.upload_by) else {
            return;
        };
        let mut writer = self.writer.lock().await;
        *self.linked.borrow_mut() = link_covers(&mut writer, self.scope(), entries, until).await;
    }

    async fn approved(&self, release: &str) -> Result<Vec<Reference>, HandoffError> {
        let writer = self.writer.lock().await;
        let approved = import_store::approved(&writer, self.scope(), release).await;
        approved.map_err(|_| failed("approved"))
    }
}

/// Publishes an import held at its position under `ticket`, as new imports
/// were before they were staged: the 0109 statements, then the hold.
async fn hold_legacy(
    writer: &mut Client,
    scope: Scope<'_>,
    ticket: &str,
    import: &str,
    tags: &Tags,
    until: i64,
) -> Result<(), tokio_postgres::Error> {
    use tokio_postgres::{types::Type, IsolationLevel};
    let tx = (writer.build_transaction())
        .isolation_level(IsolationLevel::ReadCommitted)
        .start()
        .await?;
    let seq: i64 = (tx.query_typed_one(
        "INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, status)
         VALUES ($1, $2, $1, 'done') RETURNING accepted_seq",
        &[(&ticket, Type::TEXT), (&scope.owner, Type::TEXT)],
    ))
    .await?
    .get(0);
    let position: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 3] = [
        (&tags.release, Type::TEXT),
        (&tags.disc, Type::INT4),
        (&tags.track, Type::INT4),
    ];
    tx.execute_typed(
        "INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, title)
         VALUES ($1::text::uuid, $2, $3, $4::text::uuid, $5)
         ON CONFLICT (release_id, medium_no, track_no) DO NOTHING",
        &[
            position[0].clone(),
            position[1].clone(),
            position[2].clone(),
            (&tags.recording, Type::TEXT),
            (&tags.title, Type::TEXT),
        ],
    )
    .await?;
    let track: String = (tx.query_typed_one(
        "SELECT id::text FROM public.tracks
         WHERE (release_id, medium_no, track_no) = ($1::text::uuid, $2, $3) FOR NO KEY UPDATE",
        &position,
    ))
    .await?
    .get(0);
    let object: String = (tx.query_typed_one(
        "SELECT public.flac_import_publish($1, $2::text::uuid, $3::text::uuid,
             to_timestamp($4::bigint::double precision))::text",
        &[
            (&scope.owner, Type::TEXT),
            (&import, Type::TEXT),
            (&track, Type::TEXT),
            (&until, Type::INT8),
        ],
    ))
    .await?
    .get(0);
    tx.execute_typed(
        "INSERT INTO public.catalogue_s3_sources (track_id, source_job_id, accepted_seq, object_id)
         VALUES ($1::text::uuid, $2, $3, $4::text::uuid)",
        &[
            (&track, Type::TEXT),
            (&ticket, Type::TEXT),
            (&seq, Type::INT8),
            (&object, Type::TEXT),
        ],
    )
    .await?;
    tx.execute_typed(
        "UPDATE public.catalogue_s3_sources SET accepted_seq = -accepted_seq
         WHERE track_id = $1::text::uuid AND source_job_id = $2 AND accepted_seq > 0",
        &[(&track, Type::TEXT), (&ticket, Type::TEXT)],
    )
    .await?;
    tx.commit().await
}

/// One call of the harness. `bodies` are what each download serves in turn.
#[wasm_bindgen]
pub async fn fulfilment_import_test(
    env: JsValue,
    call: String,
    bodies: Array,
) -> Result<String, JsValue> {
    let env: Env = env.unchecked_into();
    let call: Call = serde_json::from_str(&call).map_err(|e| JsValue::from_str(&e.to_string()))?;
    let writer = connect_stage_role(&env, "COMPLETION_FIXTURE_DB", WRITER)
        .await
        .map_err(|_| JsValue::from_str("writer connection refused"))?;
    let now = now_millis() / 1000;
    let pepper = Pepper {
        version: 1,
        bytes: b"synthetic fulfilment import pepper",
    };
    let issued = issue_credential(&call.owner, &[AuthScope::IngestSubmit], 600, now, &pepper)
        .map_err(|_| JsValue::from_str("credential"))?;
    let scope = CreateScope {
        environment: id(61 + call.library),
        library: id(71 + call.library),
        configuration: id(51),
        root_version: id(52),
    };
    let grant = Grant {
        credential_id: issued.record.id.clone(),
        environment: uuid_text(scope.environment),
        library_id: uuid_text(scope.library),
        actions: vec![Action::Create, Action::Upload],
    };
    let auth = Authorization {
        record: &issued.record,
        bearer: &issued.display_once,
        peppers: &[pepper],
        grant: &grant,
    };
    let reload = async |_: &str| {
        Ok::<_, StoreError>(Some(CurrentAuthorization {
            record: issued.record.clone(),
            grant: grant.clone(),
        }))
    };
    let sender = || {
        S3CompletionSender::new(
            id(51),
            BUCKET.into(),
            "https://fixture.test:8443",
            "fixture-region".into(),
            "FIXTUREACCESS".into(),
            "fixture-secret".into(),
        )
        .ok()
    };
    let root = [3; 32];
    let ids = (scope.environment, scope.library);
    let uploader = Uploader {
        auth,
        scope,
        sender,
        root: &root,
        bucket: BUCKET,
        reload,
        retain_until: now as i64 + 86_400,
        upload_by: now + 600,
    };
    let bodies: Vec<Vec<u8>> = bodies
        .iter()
        .map(|body| body.unchecked_into::<Uint8Array>().to_vec())
        .collect();
    let tags = call.tags.map(|t| Tags {
        release: t.release,
        recording: t.recording,
        disc: t.disc,
        track: t.track,
        title: t.title,
        artist: t.artist,
        album: t.album,
    });
    let app = match call.op.as_str() {
        "request" | "reference" | "ready" | "release" | "unstage" => {
            Some(App::connect(&env).await?)
        }
        _ => None,
    };
    let mirror = (app.as_ref()).filter(|_| matches!(call.op.as_str(), "request" | "release"));
    let sink = &Sink {
        mirror: mirror.map(|app| &app.mirror),
        api: app.as_ref().map(|app| &app.api),
        linked: RefCell::new(Vec::new()),
        uploader,
        writer: Mutex::new(writer),
        owner: &call.owner,
        ids,
        text: (uuid_text(ids.0), uuid_text(ids.1)),
        tags: tags.unwrap_or(Tags {
            release: String::new(),
            recording: String::new(),
            disc: 1,
            track: 1,
            title: String::new(),
            artist: String::new(),
            album: String::new(),
        }),
        fingerprint: call.fingerprint.then(stand_in),
        stored: RefCell::new(None),
        hold: Cell::new(false),
    };
    let out = match call.op.as_str() {
        "submit" => {
            let order = if call.serve.is_empty() {
                vec![0]
            } else {
                call.serve
            };
            let served = order.iter().map(|&i| bodies[i].clone()).collect();
            submit(sink, &call.request, call.unproven, served).await
        }
        // Originals from a channel independent of the source, through the
        // intake the cron runs into the store.
        "reference" => {
            let Some(app) = &app else {
                return Err(JsValue::from_str("reference needs the app"));
            };
            let Some(masters) = reference::plan(&call.plan) else {
                return Ok(json!({ "plan": "invalid" }).to_string());
            };
            let hosted = Masters {
                bodies: &bodies,
                up: Cell::new(true),
                opened: Cell::new(0),
            };
            let fingerprinted = sink.fingerprint.is_some();
            let outcome = intake(
                &mut *app.api.lock().await,
                &app.mirror,
                sink.scope(),
                &masters,
                &&hosted,
                |_| fingerprinted.then(stand_in),
                &Gate(call.claimed),
            )
            .await;
            json!({ "references": outcomes(&outcome), "opened": hosted.opened.get() })
        }
        // What each login may do with new imports, as the cron checks it.
        "ready" => {
            let Some(app) = &app else {
                return Err(JsValue::from_str("ready needs the app"));
            };
            let intake = match import_store::intake_ready(&*app.api.lock().await).await {
                Ok(ready) => json!(ready),
                Err(_) => json!("unconfirmed"),
            };
            json!({ "delivery": sink.ready().await, "intake": intake })
        }
        // Publishes a file held at the tagged position with no proof, the way
        // an owner's album upload held its files before imports were staged:
        // a position held before the upgrade.
        "hold" => {
            let Some(fingerprint) = &sink.fingerprint else {
                return Err(JsValue::from_str("hold needs a fingerprint"));
            };
            let body = bodies[0].clone();
            let received = VerifiedFile {
                bytes: body.len() as u64,
                sha256: hex(&Sha256::digest(&body)),
            };
            let open = async || Ok::<_, HandoffError>(stream::iter([Ok::<_, ()>(body.clone())]));
            let held = async {
                let import = stored_import::import(open().await?, &received).await?;
                let stored = stored_import::stored_digest(open().await?, &import.storage).await?;
                let imported = Imported {
                    received: received.clone(),
                    import,
                    stored,
                    proof: None,
                };
                let ticket = format!("owner-{}", call.request);
                let mut writer = sink.writer.lock().await;
                let scope = sink.scope();
                let stored = store_import(
                    &sink.uploader,
                    &mut writer,
                    scope,
                    &ticket,
                    &sink.tags,
                    &imported,
                    fingerprint,
                    open,
                )
                .await?;
                let until = i64::try_from(sink.uploader.upload_by).map_err(|_| failed("until"))?;
                (hold_legacy(
                    &mut writer,
                    scope,
                    &ticket,
                    &stored.import,
                    &sink.tags,
                    until,
                )
                .await)
                    .map_err(|_| failed("fixture_hold_refused"))?;
                Ok::<_, HandoffError>(ticket)
            };
            json!({ "held": held.await.map_err(|e| e.code) })
        }
        // Drops what these tickets staged, on the API login, as cleanup does.
        "unstage" => {
            let Some(app) = &app else {
                return Err(JsValue::from_str("unstage needs the app"));
            };
            let unstaged =
                import_store::unstage(&*app.api.lock().await, sink.scope(), &call.tickets).await;
            json!({ "unstaged": unstaged.map_err(|_| "unconfirmed") })
        }
        "request" => {
            let (Some(app), Some(run)) = (&app, call.run) else {
                return Err(JsValue::from_str("request needs the app and a run"));
            };
            run_request(sink, app, &call.request, run, bodies).await
        }
        "release" => {
            let entries: Vec<Entry> = (call.entries.into_iter())
                .map(|e| Entry {
                    ticket: e.ticket,
                    at: (e.disc, e.track),
                    staged: e.import.map(|import| Staged {
                        import,
                        covers: e.covers,
                    }),
                })
                .collect();
            let released = sink.release(&sink.tags.release, &entries).await;
            json!({
                "released": released.is_ok(), "error": released.err().map(|e| e.code),
                "covers": sink.linked.borrow().iter().map(|(_, cover, linked)| json!([cover, linked]))
                    .collect::<Vec<_>>(),
            })
        }
        "approved" => {
            let approved = sink.approved(&sink.tags.release).await;
            json!({ "approved": approved.map(|a| a.len()).map_err(|e| e.code) })
        }
        // An image through the fulfilment upload path, as a cover would go.
        "upload" => {
            let body = bodies[0].clone();
            let request = Request {
                file_bytes: body.len() as u64,
                content_sha256: Sha256::digest(&body).into(),
                title: "cover",
                artist: "fixture",
                album: None,
            };
            let mut writer = sink.writer.lock().await;
            let job = format!("upload-{}", call.request);
            let body = stream::iter([Ok::<_, ()>(body)]);
            let upload = (sink.uploader).upload(&mut writer, &job, &request, body);
            json!({ "uploaded": upload.await.map_err(|e| e.code) })
        }
        other => return Err(JsValue::from_str(&format!("unknown op {other}"))),
    };
    Ok(out.to_string())
}

async fn submit<R, S>(
    sink: &Sink<'_, R, S>,
    request: &str,
    unproven: bool,
    bodies: Vec<Vec<u8>>,
) -> Value
where
    R: AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
    S: Fn() -> Option<S3CompletionSender>,
{
    let Ok(config) = MusicSourceConfig::from_settings(SOURCE, "k-1") else {
        return json!({ "error": "source configuration" });
    };
    let served = Served {
        opened: Cell::new(0),
        bodies,
    };
    let now = || now_millis() / 1000;
    let handoff = SourceHandoff {
        config,
        download: &served,
        regrant: Fresh,
        sink,
        now_unix: now,
    };
    let tags = &sink.tags;
    let at: At = (tags.disc as u32, tags.track as u32);
    let mut pulled = PulledFile {
        request_id: request.into(),
        source_job_id: "sj-fixture".into(),
        link: link(now()),
        file: FileProgress {
            file_id: format!("{request}-file"),
            isrc: None,
            disc_number: Some(at.0),
            track_number: Some(at.1),
            bytes: Some(served.bodies[0].len() as u64),
            sha256: None,
            recording_mbid: Some(tags.recording.clone()),
            ticket: None,
            status: FileStatus::Pending,
            checked: false,
            proof: None,
            staged: None,
        },
        release_mbid: Some(tags.release.clone()),
    };
    let started = now_millis();
    let checked = handoff.check_heard(&pulled).await;
    let check_ms = now_millis() - started;
    let (verified, delivered) = match checked {
        Ok(Checked::Heard(verified, delivered)) => (verified, delivered),
        Ok(Checked::Serving(ticket)) => return json!({ "serving": ticket }),
        Err(e) => return json!({ "error": e.code, "stage": "check" }),
    };
    let approved = match handoff.approved(&tags.release).await {
        Ok(approved) => approved,
        Err(e) => return json!({ "error": e.code, "stage": "approved" }),
    };
    let here = Reference::audio_at(&approved, at, &tags.recording);
    let slot = Slot {
        at,
        recording: tags.recording.clone(),
        title: tags.title.clone(),
        printed: None,
        length_ms: None,
        approved: here,
    };
    // These files claim no ISRC or barcode, so the mirror has none to refuse.
    let proof = match place(&tags.release, &[slot], &[], at, &delivered) {
        _ if unproven => None,
        Placement::Place(proof) => Some(proof),
        other => {
            return json!({
                "placement": format!("{other:?}"), "approved_here": here.is_some(), "opened": served.opened.get(),
            })
        }
    };
    pulled.file.checked = true;
    pulled.file.sha256 = Some(verified.sha256.clone());
    let placement = if proof.is_some() { "Place" } else { "none" };
    pulled.file.proof = proof;
    let started = now_millis();
    let submitted = handoff.submit(&pulled).await;
    let submit_ms = now_millis() - started;
    json!({
        "placement": placement,
        "approved_here": here.is_some(),
        "ticket": submitted.as_ref().ok().map(|(ticket, _)| ticket),
        "staged": submitted.as_ref().ok().map(|(_, staged)| staged),
        "error": submitted.as_ref().err().map(|e| (e.code, e.retryable)),
        "stored": sink.stored.borrow().clone(),
        "heard": verified.sha256,
        "opened": served.opened.get(),
        "ms": { "check": check_ms, "submit": submit_ms },
    })
}

/// The job store and mirror statements, on the disposable database's owner,
/// and the intake's, on the API login.
struct App {
    mirror: PgMirror<PgClient>,
    store: PgFulfilmentStore<PgClient>,
    raw: Client,
    api: Mutex<PgClient>,
}

impl App {
    async fn connect(env: &Env) -> Result<Self, JsValue> {
        let connect = async |(binding, role): (&str, &str)| {
            connect_stage_role(env, binding, role)
                .await
                .map_err(|_| JsValue::from_str("app connection refused"))
        };
        Ok(Self {
            mirror: PgMirror::new(PgClient::new(connect(APP).await?)),
            store: PgFulfilmentStore::new(PgClient::new(connect(APP).await?)),
            raw: connect(APP).await?,
            api: Mutex::new(PgClient::new(connect(API).await?)),
        })
    }
}

/// One request through matching, the owner's review, Sonari's delivery,
/// the check and placement, publication, release and completion.
#[derive(Deserialize)]
struct Run {
    release: String,
    album: Album,
    files: Vec<Delivery>,
    /// The owner confirms the album when asked to review.
    #[serde(default)]
    confirm: bool,
    /// Statements run once, when the job first waits on ingest.
    #[serde(default)]
    tamper: Option<String>,
    /// The private plan of originals the intake reads before every tick.
    #[serde(default)]
    plan: Option<String>,
    /// The tick from which the plan's originals are up.
    #[serde(default)]
    masters_from: i64,
}

/// What Sonari lists, found by each code, the barcode and artist / album.
#[derive(Deserialize)]
struct Album {
    id: String,
    #[serde(default)]
    upc: Option<String>,
    artist: String,
    name: String,
    tracks: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    disc: u32,
    track: u32,
    title: String,
    #[serde(default)]
    duration_ms: Option<u32>,
    #[serde(default)]
    isrc: Option<String>,
}

/// One file of Sonari's completed job: its claimed position and code, and
/// the body it serves.
#[derive(Deserialize)]
struct Delivery {
    id: String,
    disc: u32,
    track: u32,
    #[serde(default)]
    isrc: Option<String>,
    body: usize,
}

const LISTED: &str = "https://source.invalid";

struct Shelf {
    bodies: BTreeMap<String, Vec<u8>>,
}

impl Download for &Shelf {
    type Body = LocalBoxStream<'static, Result<Vec<u8>, ()>>;
    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        let path = request.url.split('?').next().unwrap_or_default();
        let file = path.rsplit('/').next().unwrap_or_default();
        let body = (self.bodies.get(file).cloned()).ok_or(failed("fixture_file_unknown"))?;
        let parts: Vec<_> = body.chunks(65_536).map(|c| Ok(c.to_vec())).collect();
        Ok(stream::iter(parts).boxed_local())
    }
}

struct Relink;

impl Regrant for Relink {
    async fn regrant(
        &self,
        file: &PulledFile,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, HandoffError> {
        Ok(SignedLink {
            url: format!(
                "{LISTED}/{}/{}?sig=fixture",
                file.source_job_id, file.file.file_id
            ),
            expires_at_unix: now_unix() + 900,
        })
    }
}

struct Desk<'a, I> {
    settings: FulfilmentSettings,
    source: MemorySource,
    app: &'a App,
    ingest: I,
}

impl<I: IngestHandoff> FulfilmentDeps for Desk<'_, I> {
    type Source = MemorySource;
    type Store = PgFulfilmentStore<PgClient>;
    type Mirror = PgMirror<PgClient>;
    type Ingest = I;
    fn settings(&self) -> &FulfilmentSettings {
        &self.settings
    }
    fn source(&self) -> &MemorySource {
        &self.source
    }
    fn store(&self) -> &Self::Store {
        &self.app.store
    }
    fn mirror(&self) -> &Self::Mirror {
        &self.app.mirror
    }
    fn ingest(&self) -> &I {
        &self.ingest
    }
    async fn delay(&self, _: u64) {
        std::future::pending().await
    }
}

fn state_name(state: &State) -> String {
    match state {
        State::Failed { reason } => format!("failed:{reason}"),
        other => other.as_str().to_owned(),
    }
}

fn listed_source(run: &Run, now: u64) -> Option<MemorySource> {
    // The worker's clock advances a minute a tick; each link outlives the run.
    let mut source = MemorySource {
        link_expiry: Some(now + 900),
        ..MemorySource::default()
    };
    let album = &run.album;
    for t in &album.tracks {
        let track = SourceTrack {
            source_id: SourceId::parse(&format!("{}-{}-{}", album.id, t.disc, t.track)).ok()?,
            album_source_id: Some(SourceId::parse(&album.id).ok()?),
            isrc: t.isrc.as_deref().map(Isrc::parse).transpose().ok()?,
            upc: album.upc.as_deref().map(Upc::parse).transpose().ok()?,
            artist: album.artist.clone(),
            title: t.title.clone(),
            album: Some(album.name.clone()),
            disc_number: Some(t.disc),
            track_number: Some(t.track),
            duration_ms: t.duration_ms,
        };
        let mut keys = vec![format!("{}/{}", album.artist, album.name)];
        keys.extend(album.upc.clone());
        keys.extend(t.isrc.clone());
        for key in keys {
            source.results.entry(key).or_default().push(track.clone());
        }
    }
    Some(source)
}

async fn run_request<R, S>(
    sink: &Sink<'_, R, S>,
    app: &App,
    request: &str,
    run: Run,
    bodies: Vec<Vec<u8>>,
) -> Value
where
    R: AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
    S: Fn() -> Option<S3CompletionSender>,
{
    let now = now_millis() / 1000;
    let (Some(source), Ok(config)) = (
        listed_source(&run, now),
        MusicSourceConfig::from_settings(LISTED, "k-1"),
    ) else {
        return json!({ "error": "fixture listing" });
    };
    let masters = match run.plan.as_deref().map(reference::plan) {
        Some(None) => return json!({ "error": "plan invalid" }),
        plan => plan.flatten(),
    };
    let hosted = Masters {
        bodies: &bodies,
        up: Cell::new(false),
        opened: Cell::new(0),
    };
    let mut files = Vec::new();
    let mut shelf = Shelf {
        bodies: BTreeMap::new(),
    };
    for f in &run.files {
        let Some(body) = bodies.get(f.body) else {
            return json!({ "error": "fixture body" });
        };
        let (Ok(file_id), Ok(isrc)) = (
            FileId::parse(&f.id),
            f.isrc.as_deref().map(Isrc::parse).transpose(),
        ) else {
            return json!({ "error": "fixture file" });
        };
        shelf.bodies.insert(f.id.clone(), body.clone());
        files.push(JobFile {
            file_id,
            isrc,
            upc: None,
            disc_number: Some(f.disc),
            track_number: Some(f.track),
            duration_ms: None,
            bytes: Some(body.len() as u64),
            sha256: None,
        });
    }
    let desk = Desk {
        settings: FulfilmentSettings {
            enabled: true,
            start_imports: true,
            max_simultaneous: u32::MAX,
            ..FulfilmentSettings::default()
        },
        source,
        app,
        ingest: SourceHandoff {
            config,
            download: &shelf,
            regrant: Relink,
            sink,
            now_unix: || now_millis() / 1000,
        },
    };
    let target = Target {
        kind: TargetKind::Release,
        mbid: run.release.clone(),
    };
    let t0 = now as i64;
    let queued = enqueue_request(&desk, request, target, Requester::SuperAdmin, t0).await;
    let mut trail = Vec::new();
    let mut tamper = run.tamper;
    let mut tampered = false;
    sink.hold.set(tamper.is_some());
    // What a tamper must change: the job's stored proofs or the references.
    let state = format!(
        "SELECT md5(coalesce((SELECT job::text FROM public.fulfilment_jobs WHERE request_id = '{request}'), '')
           || (SELECT count(*) FROM public.flac_imports WHERE metadata ? 'reference')::text)"
    );
    let digest = async || {
        let row = desk.app.raw.query_one(&state, &[]).await.ok()?;
        row.try_get::<_, String>(0).ok()
    };
    let mut error = None;
    let get = async || desk.app.store.get(request).await;
    for step in 0..14 {
        let t = t0 + step * POLL_SECS;
        // The cron's own order: nothing until the writer may deliver new
        // imports, then the intake on the API login, then the tick.
        if sink.ready().await != json!(true) {
            let name = NOT_READY.to_owned();
            if trail.last() != Some(&name) {
                trail.push(name);
            }
            continue;
        }
        if let Some(masters) = &masters {
            hosted.up.set(step >= run.masters_from);
            let fingerprinted = sink.fingerprint.is_some();
            let scope = sink.scope();
            let outcome = intake(
                &mut *app.api.lock().await,
                &app.mirror,
                scope,
                masters,
                &&hosted,
                |_| fingerprinted.then(stand_in),
                &Gate(false),
            )
            .await;
            let name = format!("intake {}", outcomes(&outcome));
            if trail.last() != Some(&name) {
                trail.push(name);
            }
        }
        let job = match run_tick(&desk, t).await {
            Ok(_) => get().await,
            Err(e) => Err(e),
        };
        let job = match job {
            Ok(Some(job)) => job,
            other => {
                error = Some(format!("{other:?}"));
                break;
            }
        };
        let name = state_name(&job.state);
        if trail.last() != Some(&name) {
            trail.push(name);
        }
        match &job.state {
            State::NeedsReview { candidates, .. } if run.confirm => {
                let album = Some(run.album.id.as_str());
                let Some(c) = candidates
                    .iter()
                    .find(|c| c.album_source_id.as_deref() == album)
                else {
                    break;
                };
                let decision = ReviewDecision::Approve {
                    source_id: c.source_id.clone(),
                };
                let reviewed = review(&desk, request, decision, job.version, t).await;
                trail.push(format!("owner confirmed: {reviewed:?}"));
            }
            State::NeedsReview { .. } | State::Playable | State::Failed { .. } => break,
            State::Ingesting { .. } => {
                if let Some(sql) = tamper.take() {
                    let before = digest().await;
                    let applied = desk.app.raw.batch_execute(&sql).await.is_ok();
                    tampered = applied && before.is_some() && digest().await != before;
                    sink.hold.set(false);
                }
            }
            _ => {}
        }
        let mut jobs = desk.source.jobs.borrow_mut();
        if let Some(fetched) = jobs.get_mut(&format!("sj-{request}")) {
            if !matches!(fetched.state, JobState::Completed { .. }) {
                fetched.state = JobState::Completed {
                    files: files.clone(),
                };
            }
        }
    }
    let job = get().await.ok().flatten();
    let files: Vec<Value> = match job.as_ref().map(|j| &j.state) {
        Some(State::Pulling { files, .. } | State::Ingesting { files, .. }) => (files.iter())
            .map(|f| json!({ "id": f.file_id, "proof": f.proof.is_some(), "ticket": f.ticket }))
            .collect(),
        _ => Vec::new(),
    };
    json!({
        "queued": format!("{queued:?}"), "trail": trail, "tampered": tampered, "error": error,
        "state": job.as_ref().map(|j| state_name(&j.state)), "files": files,
        "opened": desk.source.links.borrow().len(), "masters_opened": hosted.opened.get(),
    })
}

/// The stored FLAC a received file becomes, with the plaintext range each
/// listed millisecond seeks to and the exact audio key.
#[wasm_bindgen]
pub fn fulfilment_stored_flac(received: &[u8], seeks: Vec<u64>) -> Result<Array, JsValue> {
    let mut importer = FlacImporter::new();
    importer
        .push(received)
        .map_err(|e| JsValue::from_str(&format!("{e:?}")))?;
    let import = importer
        .finish()
        .map_err(|e| JsValue::from_str(&format!("{e:?}")))?;
    let plan = &import.storage;
    let audio = plan.source_audio();
    let stored = [
        plan.preamble(),
        &received[audio.start as usize..audio.end as usize],
    ]
    .concat();
    let ranges: Vec<_> = (seeks.iter())
        .map(|&ms| {
            plan.seek()
                .plaintext_range(ms..ms + 1)
                .map(|r| [r.start, r.end])
        })
        .collect();
    let decoded: Decoded = decoded(&import.audio);
    let meta = json!({
        "key": import.audio.key(), "duration_ms": plan.seek().duration_ms(),
        "ranges": ranges, "channel_mask": decoded.channel_mask,
        "pictures": import.source.pictures.len(),
    });
    let out = Array::new();
    out.push(&Uint8Array::from(stored.as_slice()));
    out.push(&JsValue::from_str(&meta.to_string()));
    Ok(out)
}
