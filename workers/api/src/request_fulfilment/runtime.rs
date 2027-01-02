use std::collections::BTreeMap;
use std::time::Duration;

use futures_util::Stream;
use futures_util::StreamExt;
use nntune_music_source::transport::HttpRequest;
use nntune_music_source::{
    callback::sonari_completion, ApiKey, FetchJob, FetchRequest, FileId, HttpMusicSource, JobId,
    MusicSource, MusicSourceConfig, MusicSourceError, SearchQuery, SignedLink, SourceTrack,
    StartId,
};
use serde::Deserialize;
use worker::{Env, Method, Request, Response};

use crate::{
    ingest_session_stage_policy::worker::secret,
    music_source_runtime::{
        closing_source, source_config_from_env, SourceRoute, SourceTransport, SourceUnavailable,
        FLAG_VAR, SOURCE_BINDING,
    },
    postgres::PgClient,
    private_listening::PrivateListening,
    worker_entry::{
        collect_worker_body, connect_fulfilment, connect_fulfilment_app, CollectedBody,
    },
};

use super::deps::MatchDeps;
use super::fair_share::SourceBudget;
use super::test_tone_source::{self, TestToneSource};
use super::{
    enqueue_request,
    pull::retry,
    queue::make_source_job_due,
    run_tick_scheduled,
    runtime_ingest::{clock, connect_writer, ProgrammaticSink},
    service_admission::admit_recording,
    source_record::{self, WorkerRecord},
    start_live, Admission, Chosen, Download, Entry, FulfilmentDeps, FulfilmentSettings,
    HandoffError, IngestSink, IngestStatus, LiveMatch, LiveStart, PgFulfilmentStore, PgMirror,
    Released, Requester, ScheduledTick, SinkFile, SourceHandoff, SourceRegrant, Staged, Target,
    WorkerDownload, LIVE_DOWNLOAD,
};
use super::{
    import::Decoded,
    placement::Reference,
    reference::{self, Recorded},
    stored_import::Imported,
};

pub(crate) const CRON: &str = "*/5 * * * *";
/// Exactly "1" lets the cron start new imports; production renders it from
/// `REQUEST_FULFILMENT_PRODUCTION_START_IMPORTS`. Unset, it pauses them.
pub(super) const START_IMPORTS: &str = "REQUEST_FULFILMENT_START_IMPORTS";
pub(crate) const CALLBACK_PATH: &str = "/v1/internal/request-fulfilment/source-callback";
/// A preview turns the tones on with this var set to `cc0-tones`; production never sets it.
const TEST_SOURCE_VAR: &str = "REQUEST_FULFILMENT_TEST_SOURCE";
/// The preview app's R2 binding that holds the tone objects.
const TEST_AUDIO_BUCKET: &str = "TEST_AUDIO";
const CALLBACK_SECRET: &str = "MUSIC_SOURCE_CALLBACK";
const CALLBACK_BODY_LIMIT: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CallbackSettings {
    url: String,
    signing_key: String,
}

fn callback_settings(env: &Env) -> Result<Option<(String, ApiKey)>, &'static str> {
    let Some(value) = secret(env, CALLBACK_SECRET).filter(|value| value.as_str() != "{}") else {
        return Ok(None);
    };
    let invalid = "fulfilment_callback_invalid";
    let settings: CallbackSettings = serde_json::from_str(&value).map_err(|_| invalid)?;
    let url = url::Url::parse(&settings.url).map_err(|_| invalid)?;
    if settings.signing_key.len() < 32
        || settings.url.len() > 2048
        || url.scheme() != "https"
        || !matches!(url.host(), Some(url::Host::Domain(_)))
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != CALLBACK_PATH
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid);
    }
    let key = ApiKey::new(settings.signing_key).map_err(|_| invalid)?;
    Ok(Some((url.to_string(), key)))
}

pub(crate) async fn receive_callback(mut req: Request, env: &Env) -> worker::Result<Response> {
    if req.method() != Method::Post || source_config_from_env(env).is_err() {
        return Response::error("Not found", 404);
    }
    let Ok(Some((_, key))) = callback_settings(env) else {
        return Response::error("Not found", 404);
    };
    let header = |name| req.headers().get(name).ok().flatten();
    let (Some(timestamp), Some(signature)) =
        (header("x-signature-timestamp"), header("x-signature"))
    else {
        return Response::error("Invalid completion notice", 401);
    };
    let CollectedBody::Complete(body) = collect_worker_body(&mut req, CALLBACK_BODY_LIMIT).await
    else {
        return Response::error("Invalid completion body", 400);
    };
    let now = clock();
    let Some(job) = sonari_completion(&key, &timestamp, &signature, &body, now) else {
        return Response::error("Invalid completion notice", 401);
    };
    let Some(owner) = secret(env, "REQUEST_FULFILMENT_OWNER_ID") else {
        return Response::error("Completion temporarily unavailable", 503);
    };
    let (Ok(app), Ok(now)) = (connect_fulfilment_app(env).await, i64::try_from(now)) else {
        return Response::error("Completion temporarily unavailable", 503);
    };
    let store = fulfilment_store(env, app, &owner);
    match make_source_job_due(&store, job.as_str(), now).await {
        Ok(woke) => {
            if woke {
                worker::console_log!(
                    "request fulfilment completion accepted for {}",
                    job.as_str()
                );
            }
            Ok(Response::empty()?.with_status(204))
        }
        Err(_) => Response::error("Completion temporarily unavailable", 503),
    }
}

/// The live source, or on an armed preview the in-process CC0 tones. The live source starts jobs
/// only with a record. Both are unproven for integration with the real source (see
/// `test_tone_source`).
enum Source {
    Live(HttpMusicSource<SourceTransport, WorkerRecord>),
    TestTones(TestToneSource),
}

impl MusicSource for Source {
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SourceTrack>, MusicSourceError> {
        match self {
            Self::Live(source) => source.search(query).await,
            Self::TestTones(source) => source.search(query).await,
        }
    }

    async fn start_fetch(&self, request: &FetchRequest) -> Result<FetchJob, MusicSourceError> {
        match self {
            Self::Live(source) => source.start_fetch(request).await,
            Self::TestTones(source) => source.start_fetch(request).await,
        }
    }

    async fn open_start(&self, limit: u32) -> Result<Option<StartId>, MusicSourceError> {
        match self {
            Self::Live(source) => source.open_start(limit).await,
            Self::TestTones(source) => source.open_start(limit).await,
        }
    }

    async fn start_as(
        &self,
        request: &FetchRequest,
        start: Option<&StartId>,
    ) -> Result<FetchJob, MusicSourceError> {
        match self {
            Self::Live(source) => source.start_as(request, start).await,
            Self::TestTones(source) => source.start_as(request, start).await,
        }
    }

    async fn close_start(&self, start: &StartId) -> bool {
        match self {
            Self::Live(source) => source.close_start(start).await,
            Self::TestTones(source) => source.close_start(start).await,
        }
    }

    async fn settle_starts(&self, held: &[StartId]) {
        match self {
            Self::Live(source) => source.settle_starts(held).await,
            Self::TestTones(source) => source.settle_starts(held).await,
        }
    }

    async fn job_status(&self, job: &JobId) -> Result<FetchJob, MusicSourceError> {
        match self {
            Self::Live(source) => source.job_status(job).await,
            Self::TestTones(source) => source.job_status(job).await,
        }
    }

    async fn signed_link(
        &self,
        job: &JobId,
        file: &FileId,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, MusicSourceError> {
        match self {
            Self::Live(source) => source.signed_link(job, file, now_unix).await,
            Self::TestTones(source) => source.signed_link(job, file, now_unix).await,
        }
    }
}

/// Downloads from the live source, or serves the tone a marker link names from `TEST_AUDIO`.
enum Downloads {
    Live(WorkerDownload, SourceRoute),
    TestTones(worker::Bucket),
}

impl Download for Downloads {
    type Body = <WorkerDownload as Download>::Body;

    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        match self {
            Self::Live(download, route) => download.open_on(request, route).await,
            Self::TestTones(bucket) => {
                let key = test_tone_source::marker_object(&request.url);
                bucket_object(bucket, key).await
            }
        }
    }
}

/// Where the reference plan's masters are read: over the internet, or on a
/// preview, whatever its source, only from the set its deploy stored in
/// `TEST_AUDIO`, so a preview never fetches a master.
enum Masters {
    Live(WorkerDownload),
    Preview(worker::Bucket),
}

impl Download for Masters {
    type Body = <WorkerDownload as Download>::Body;

    async fn open(&self, request: HttpRequest) -> Result<Self::Body, HandoffError> {
        match self {
            Self::Live(download) => download.open(request).await,
            Self::Preview(bucket) => {
                let key = test_tone_source::reference_object(&request.url);
                bucket_object(bucket, key).await
            }
        }
    }
}

/// The whole object `key` names in `bucket`; no key is a refused link.
async fn bucket_object(
    bucket: &worker::Bucket,
    key: Option<&str>,
) -> Result<<WorkerDownload as Download>::Body, HandoffError> {
    let refused = |code| HandoffError {
        retryable: false,
        code,
    };
    let key = key.ok_or_else(|| refused("download_refused"))?;
    let object = match bucket.get(key).execute().await {
        Ok(Some(object)) => object,
        Ok(None) => return Err(refused("link_gone")),
        Err(_) => return Err(refused("download_unavailable")),
    };
    let body = object.body().ok_or_else(|| refused("download_refused"))?;
    let bytes = body
        .bytes()
        .await
        .map_err(|_| refused("download_unavailable"))?;
    Ok(futures_util::stream::iter([Ok(bytes)]).boxed_local())
}

/// What the runtime talks to: the live config, or the tones' marker config on an armed preview.
struct Wiring {
    config: MusicSourceConfig,
    /// `None` on the tones; otherwise the one route both source calls and file reads take.
    route: Option<SourceRoute>,
    /// A preview test site, on the tones or its own source.
    preview: bool,
}

impl Wiring {
    /// An armed preview (`test_source_armed`) still needs the request flag and the
    /// `TEST_AUDIO` binding, not the source secrets. Everything else is today's live path.
    fn from_env(env: &Env) -> Result<Self, SourceUnavailable> {
        // Presence counts, whatever the type or value, so a flag cannot hide as a secret.
        let present = |name: &str| {
            let value = worker::js_sys::Reflect::get(env.as_ref(), &name.into()).ok()?;
            (!value.is_undefined()).then(|| value.as_string().unwrap_or_default())
        };
        let (site, rp) = (present("TEST_SITE_ORIGIN"), present("RP_ORIGIN"));
        let production = present("PROGRAMMATIC_INGEST_PRODUCTION_ENABLED");
        let preview =
            test_tone_source::preview_armed(site.as_deref(), rp.as_deref(), production.as_deref());
        let armed = test_tone_source::test_source_armed(
            site.as_deref(),
            rp.as_deref(),
            present(TEST_SOURCE_VAR).as_deref(),
            production.as_deref(),
        );
        if !armed {
            let config = source_config_from_env(env)?;
            let route = Some(SourceRoute::from_env(env, &config)?);
            return Ok(Self {
                config,
                route,
                preview,
            });
        }
        if present(FLAG_VAR).as_deref() != Some("1") {
            return Err(SourceUnavailable::Disabled);
        }
        // Tones and a private source together are a wiring mistake, never a fallback.
        if env.service(SOURCE_BINDING).is_ok() {
            return Err(SourceUnavailable::InvalidConfig);
        }
        env.bucket(TEST_AUDIO_BUCKET)
            .map_err(|_| SourceUnavailable::Unconfigured)?;
        let config = MusicSourceConfig::from_settings(test_tone_source::MARKER_ORIGIN, "cc0-tones")
            .map_err(|_| SourceUnavailable::InvalidConfig)?;
        Ok(Self {
            config,
            route: None,
            preview,
        })
    }

    /// A source that starts nothing gets `None`.
    fn source(&self, record: WorkerRecord) -> Source {
        let Some(route) = self.route.clone() else {
            return Source::TestTones(TestToneSource);
        };
        let source = HttpMusicSource::new(self.config.clone(), SourceTransport(route));
        Source::Live(source.recorded_in(record))
    }

    fn download(&self, env: &Env) -> Result<Downloads, &'static str> {
        match &self.route {
            None => env
                .bucket(TEST_AUDIO_BUCKET)
                .map(Downloads::TestTones)
                .map_err(|_| "music_source_unconfigured"),
            Some(route) => Ok(Downloads::Live(LIVE_DOWNLOAD, route.clone())),
        }
    }

    fn masters(&self, env: &Env) -> Result<Masters, &'static str> {
        match self.preview {
            true => env
                .bucket(TEST_AUDIO_BUCKET)
                .map(Masters::Preview)
                .map_err(|_| "music_source_unconfigured"),
            false => Ok(Masters::Live(LIVE_DOWNLOAD)),
        }
    }
}

type Handoff<'a> = SourceHandoff<Downloads, SourceRegrant<Source>, MirrorIngest<'a>, fn() -> u64>;

struct Dependencies<'a> {
    settings: FulfilmentSettings,
    source: Source,
    store: PgFulfilmentStore<PgClient>,
    ingest: Handoff<'a>,
    callback_url: Option<String>,
}

impl<'a> FulfilmentDeps for Dependencies<'a> {
    type Source = Source;
    type Store = PgFulfilmentStore<PgClient>;
    type Mirror = PgMirror<PgClient>;
    type Ingest = Handoff<'a>;

    fn settings(&self) -> &FulfilmentSettings {
        &self.settings
    }

    fn source(&self) -> &Source {
        &self.source
    }

    fn store(&self) -> &Self::Store {
        &self.store
    }

    fn mirror(&self) -> &Self::Mirror {
        self.ingest.sink.mirror
    }

    fn ingest(&self) -> &Self::Ingest {
        &self.ingest
    }

    fn now_unix(&self) -> Option<u64> {
        Some(clock())
    }

    fn callback_url(&self) -> Option<String> {
        self.callback_url.clone()
    }

    async fn delay(&self, secs: u64) {
        worker::Delay::from(Duration::from_secs(secs)).await;
    }
}

struct LiveDeps {
    settings: FulfilmentSettings,
    source: Source,
    mirror: PgMirror<PgClient>,
}

impl MatchDeps for LiveDeps {
    type Source = Source;
    type Mirror = PgMirror<PgClient>;
    fn settings(&self) -> &FulfilmentSettings {
        &self.settings
    }
    fn source(&self) -> &Source {
        &self.source
    }
    fn mirror(&self) -> &Self::Mirror {
        &self.mirror
    }
}

pub(crate) async fn live_match(
    env: &Env,
    mirror: PgClient,
    trace: &str,
    mbid: &str,
    now: i64,
) -> Result<LiveMatch, super::StoreError> {
    let Ok(wiring) = Wiring::from_env(env) else {
        return Ok(LiveMatch::SourceDown);
    };
    let deps = LiveDeps {
        settings: FulfilmentSettings {
            enabled: true,
            max_attempts: 1,
            ..FulfilmentSettings::default()
        },
        source: wiring.source(None),
        mirror: PgMirror::new(mirror).traced(trace),
    };
    super::match_live(&deps, mbid, now).await
}

pub(crate) async fn live_start(
    env: &Env,
    app: PgClient,
    (request_id, mbid, chosen): (&str, &str, Chosen),
    now: i64,
) -> Result<LiveStart, super::StoreError> {
    let Ok(wiring) = Wiring::from_env(env) else {
        return Ok(LiveStart::SourceDown);
    };
    let callback = callback_settings(env).ok().flatten().map(|(url, _)| url);
    let source = wiring.source(source_record::connect(env).await);
    let store = PgFulfilmentStore::new(app);
    let slots = SourceBudget::from_vars(|name| env.var(name).ok().map(|v| v.to_string()));
    let limit = slots.max_concurrent;
    start_live(
        &source, &store, callback, request_id, mbid, chosen, now, limit,
    )
    .await
}

pub(crate) async fn admit_account(
    env: &Env,
    account: &str,
    mbid: &str,
) -> Result<Admission, super::StoreError> {
    let cohort = env.var("PRIVATE_LISTENING_COHORT").ok();
    let Some(policy) = cohort.and_then(|raw| PrivateListening::parse(&raw.to_string())) else {
        return Ok(Admission::Unpublished);
    };
    let owner = secret(env, "REQUEST_FULFILMENT_OWNER_ID").ok_or(super::StoreError)?;
    let (_, writer, _) = connect_writer(env).await.map_err(|_| super::StoreError)?;
    admit_recording(&writer, Some(&policy), &owner, (account, mbid)).await
}

pub(crate) async fn run(env: &Env) -> Result<(), &'static str> {
    // First of all: whatever ends this run early, also fulfilment that is off, would leave each
    // start that nobody waits for in its slot. Closing starts nothing.
    let record = source_record::connect(env).await;
    if let Ok(source) = closing_source(env, record.clone()) {
        source.settle_starts(&[]).await;
    }
    let wiring = match Wiring::from_env(env) {
        Ok(wiring) => wiring,
        Err(SourceUnavailable::Disabled) => return Ok(()),
        Err(error) => return Err(error.code()),
    };
    let owner =
        secret(env, "REQUEST_FULFILMENT_OWNER_ID").ok_or("fulfilment_owner_unconfigured")?;
    let callback_url = match callback_settings(env) {
        Ok(callback) => callback.map(|(url, _)| url),
        Err(code) => {
            worker::console_warn!("request fulfilment polling without callback: {}", code);
            None
        }
    };
    let sink = ProgrammaticSink::connect(env, &owner).await?;
    // New imports stay off, and every request waits, until the writer holds
    // what delivery needs. The wait spends none of a job's pull deadline.
    if !sink.ready().await.map_err(|e| e.code)? {
        let app = connect_fulfilment_app(env)
            .await
            .map_err(|_| "fulfilment_database_unavailable")?;
        (fulfilment_store(env, app, &owner).pause_pulls().await)
            .map_err(|_| "fulfilment_queue_unavailable")?;
        return Err(reference::NOT_READY);
    }
    let (mut app, mirror) = connect_fulfilment(env)
        .await
        .map_err(|_| "fulfilment_database_unavailable")?;
    sink.settle_previous(&mut app).await;
    let mirror = PgMirror::new(mirror);
    let var = |name: &str| env.var(name).ok().map(|value| value.to_string());
    let start_imports = var(START_IMPORTS).as_deref() == Some("1");
    if start_imports {
        record_references(env, &wiring.masters(env)?, &sink, &mut app, &mirror).await;
    }
    let now = i64::try_from(clock()).map_err(|_| "fulfilment_clock_unavailable")?;
    let paid_members = paid_members(env);
    let budget = SourceBudget::from_vars(var);
    let members = match paid_members {
        true => super::postgres::member_admissions(&app, budget, now).await,
        false => Ok(Vec::new()),
    };
    let members = members.map_err(|_| "fulfilment_queue_unavailable")?;
    let requests = match paid_members {
        true => Ok(Vec::new()),
        false => super::postgres::owner_admissions(&app, &owner).await,
    };
    let requests = requests.map_err(|_| "fulfilment_queue_unavailable")?;
    let deps = Dependencies {
        settings: FulfilmentSettings {
            enabled: true,
            start_imports,
            paid_member_requests: paid_members,
            max_simultaneous: budget.max_concurrent,
            ..FulfilmentSettings::default()
        },
        source: wiring.source(record),
        store: fulfilment_store(env, app, &owner),
        callback_url,
        ingest: SourceHandoff {
            download: wiring.download(env)?,
            regrant: SourceRegrant(wiring.source(None)),
            config: wiring.config.clone(),
            now_unix: clock,
            sink: MirrorIngest {
                env,
                mirror: &mirror,
                sink,
            },
        },
    };
    for (id, target) in requests {
        enqueue_request(&deps, &id, target, Requester::SuperAdmin, now)
            .await
            .map_err(|_| "fulfilment_queue_unavailable")?;
    }
    for (id, target) in members {
        enqueue_request(&deps, &id, target, Requester::Member, now)
            .await
            .map_err(|_| "fulfilment_queue_unavailable")?;
    }
    let holder =
        crate::ingest_session_caller::fresh_uuid().map_err(|_| "fulfilment_random_unavailable")?;
    let holder = crate::storage_digest_read::uuid_text(holder);
    let tick = run_tick_scheduled(&deps, &deps.store, &holder)
        .await
        .map_err(|_| "fulfilment_tick_failed")?;
    // A request the rule serves only now, such as a member's once members are
    // served again, is fulfilled here when its audio is already playable.
    (deps.store.fulfil_playable(now).await).map_err(|_| "fulfilment_queue_unavailable")?;
    if !start_imports {
        let (releasing, waiting) =
            (deps.store.import_work().await).map_err(|_| "fulfilment_queue_unavailable")?;
        let ran = matches!(tick, ScheduledTick::Ran(_));
        worker::console_log!(
            "request fulfilment new imports paused: tick ran {ran}, {releasing} releasing, {waiting} waiting to import"
        );
    }
    Ok(())
}

/// Brings in the originals maintainers pinned, on the API login `app`, before
/// the tick judges any delivery against them. A plan that fails or is unset
/// never stops the tick.
async fn record_references(
    env: &Env,
    download: &Masters,
    sink: &ProgrammaticSink<'_>,
    app: &mut PgClient,
    mirror: &PgMirror<PgClient>,
) {
    let Some(raw) = secret(env, reference::PLAN) else {
        return;
    };
    let Some(masters) = reference::plan(&raw) else {
        worker::console_error!("request fulfilment references: plan_invalid");
        return;
    };
    let outcomes = match sink
        .record_references(app, mirror, &masters, download)
        .await
    {
        Ok(outcomes) => outcomes,
        Err(e) => {
            worker::console_warn!("request fulfilment references: {}", e.code);
            return;
        }
    };
    for (index, outcome) in outcomes.iter().enumerate() {
        match outcome {
            Ok(Recorded::New) => {
                worker::console_log!("request fulfilment reference {index}: recorded")
            }
            Ok(Recorded::Already) => {}
            Err(e) => worker::console_warn!("request fulfilment reference {index}: {}", e.code),
        }
    }
}

fn paid_members(env: &Env) -> bool {
    super::fair_share::paid_members(|name| env.var(name).ok().map(|v| v.to_string()))
}

pub(super) fn fulfilment_store(
    env: &Env,
    app: PgClient,
    owner: &str,
) -> PgFulfilmentStore<PgClient> {
    if paid_members(env) {
        PgFulfilmentStore::new(app)
    } else {
        PgFulfilmentStore::for_owner(app, owner.to_string())
    }
}

struct MirrorIngest<'a> {
    env: &'a Env,
    mirror: &'a PgMirror<PgClient>,
    sink: ProgrammaticSink<'a>,
}

impl IngestSink for MirrorIngest<'_> {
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
        let tags = self.mirror.fulfilment_tags(file).await?;
        self.sink
            .ingest(ticket, &tags, imported, open)
            .await
            .map(Some)
    }

    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        self.sink.status(ticket).await
    }

    async fn serving(&self, file: SinkFile<'_>) -> Result<Option<String>, HandoffError> {
        let tags = self.mirror.fulfilment_tags(file).await?;
        self.sink.serving(&tags).await
    }

    async fn release(&self, release: &str, entries: &[Entry]) -> Result<(), HandoffError> {
        self.sink.release(release, entries).await
    }

    async fn approved(&self, release_mbid: &str) -> Result<Vec<Reference>, HandoffError> {
        self.sink.approved(release_mbid).await
    }

    async fn audio(&self, ticket: &str) -> Result<Option<Decoded>, HandoffError> {
        self.sink.audio(ticket).await
    }

    async fn staged(&self, import: &str) -> Result<Option<Decoded>, HandoffError> {
        self.sink.staged(import).await
    }

    async fn released(&self, release: &str, entries: &[Entry]) -> Result<Released, HandoffError> {
        self.sink.released(release, entries).await
    }

    async fn playing(
        &self,
        wanted: &[(Target, Option<String>)],
        limit: usize,
    ) -> Result<Vec<Vec<String>>, HandoffError> {
        self.sink.playing(wanted, limit).await
    }

    async fn positions(
        &self,
        release: &str,
    ) -> Result<Option<BTreeMap<(u32, u32), String>>, HandoffError> {
        self.sink.positions(release).await
    }

    async fn unstage(&self, tickets: &[String]) -> Result<(), HandoffError> {
        let app = connect_fulfilment_app(self.env)
            .await
            .map_err(|_| retry("fulfilment_database_unavailable"))?;
        self.sink.unstage(&app, tickets).await.map(drop)
    }

    async fn link_covers(&self, entries: &[Entry]) {
        self.sink.link_covers(entries).await
    }
}
