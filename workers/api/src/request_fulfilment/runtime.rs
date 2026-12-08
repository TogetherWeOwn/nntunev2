use std::time::Duration;

use futures_util::Stream;
use nntune_music_source::{callback::sonari_completion, ApiKey, HttpMusicSource};
use serde::Deserialize;
use tokio_postgres::types::Type;
use worker::{Env, Method, Request, Response};

use crate::{
    ingest_session_stage_policy::worker::secret,
    music_source_runtime::{source_config_from_env, SourceUnavailable, WorkerTransport},
    postgres::{PgClient, PgQuery},
    private_listening::PrivateListening,
    worker_entry::{
        collect_worker_body, connect_fulfilment, connect_fulfilment_app, CollectedBody,
    },
};

use super::deps::MatchDeps;
use super::fair_share::SourceBudget;
use super::{
    enqueue_request,
    queue::make_source_job_due,
    run_tick_scheduled,
    runtime_ingest::{clock, connect_writer, ProgrammaticSink},
    service_admission::admit_recording,
    start_live, Admission, Chosen, FulfilmentDeps, FulfilmentSettings, HandoffError, IngestSink,
    IngestStatus, LiveMatch, LiveStart, PgFulfilmentStore, PgMirror, Requester, SinkFile,
    SourceHandoff, SourceRegrant, Target, TargetKind, VerifiedFile, WorkerDownload, LIVE_DOWNLOAD,
};

pub(crate) const CRON: &str = "*/5 * * * *";
pub(crate) const CALLBACK_PATH: &str = "/v1/internal/request-fulfilment/source-callback";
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

type Source = HttpMusicSource<WorkerTransport>;
type Handoff<'a> =
    SourceHandoff<WorkerDownload, SourceRegrant<Source>, MirrorIngest<'a>, fn() -> u64>;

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
    // A listener is waiting: a few searches that turn out unneeded cost less than a
    // round trip per query. Background matching keeps one at a time for the pacing budget.
    fn searches_ahead(&self) -> usize {
        3
    }
}

/// A live request's strict match. An unarmed or unconfigured source reads as down.
pub(crate) async fn live_match(
    env: &Env,
    mirror: PgClient,
    mbid: &str,
    now: i64,
) -> Result<LiveMatch, super::StoreError> {
    let Ok(config) = source_config_from_env(env) else {
        return Ok(LiveMatch::SourceDown);
    };
    let deps = LiveDeps {
        settings: FulfilmentSettings {
            enabled: true,
            max_attempts: 1,
            ..FulfilmentSettings::default()
        },
        source: Source::new(config, WorkerTransport),
        mirror: PgMirror::new(mirror),
    };
    super::match_live(&deps, mbid, now).await
}

/// Starts the live fetch for `(request id, recording mbid, confirmed candidate)`.
pub(crate) async fn live_start(
    env: &Env,
    app: PgClient,
    (request_id, mbid, chosen): (&str, &str, Chosen),
    now: i64,
) -> Result<LiveStart, super::StoreError> {
    let Ok(config) = source_config_from_env(env) else {
        return Ok(LiveStart::SourceDown);
    };
    let callback = callback_settings(env).ok().flatten().map(|(url, _)| url);
    let source = Source::new(config, WorkerTransport);
    let store = PgFulfilmentStore::new(app);
    start_live(&source, &store, callback, request_id, mbid, chosen, now).await
}

/// Puts a recording already published to the shared library into the service
/// account's library, so a play of it never needs a second download.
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
    let source = match source_config_from_env(env) {
        Ok(source) => source,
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
    let (app, mirror) = connect_fulfilment(env)
        .await
        .map_err(|_| "fulfilment_database_unavailable")?;
    let mirror = PgMirror::new(mirror);
    let now = i64::try_from(clock()).map_err(|_| "fulfilment_clock_unavailable")?;
    let var = |name: &str| env.var(name).ok().map(|value| value.to_string());
    let paid_members = paid_members(env);
    let budget = SourceBudget::from_vars(var);
    let members = match paid_members {
        true => super::postgres::member_admissions(&app, budget, now).await,
        false => Ok(Vec::new()),
    };
    let members = members.map_err(|_| "fulfilment_queue_unavailable")?;
    // Member mode admits the owner's requests by demand too.
    let requests = app
        .query_typed(
            "SELECT r.id, r.target_kind, r.target_mbid FROM public.track_requests r
         JOIN public.track_request_supporters s ON s.request_id = r.id AND s.user_id = $1
         JOIN public.users u ON u.id = s.user_id AND u.role = 'admin' AND u.deleting_at IS NULL
         WHERE r.status = 'open' AND NOT $2 AND NOT EXISTS
             (SELECT FROM public.fulfilment_job_requests m WHERE m.request_id = r.id)
           AND NOT EXISTS (SELECT FROM public.track_request_supporters other
                           WHERE other.request_id = r.id AND other.user_id <> $1)
         ORDER BY r.created_at, r.id LIMIT 16",
            &[(&owner.as_str(), Type::TEXT), (&paid_members, Type::BOOL)],
        )
        .await
        .map_err(|_| "fulfilment_queue_unavailable")?;
    let deps = Dependencies {
        settings: FulfilmentSettings {
            enabled: true,
            fetch_full_album: var("REQUEST_FULFILMENT_FULL_ALBUM").as_deref() == Some("1"),
            paid_member_requests: paid_members,
            max_simultaneous: budget.max_concurrent,
            ..FulfilmentSettings::default()
        },
        source: Source::new(source.clone(), WorkerTransport),
        store: fulfilment_store(env, app, &owner),
        callback_url,
        ingest: SourceHandoff {
            download: LIVE_DOWNLOAD,
            regrant: SourceRegrant(Source::new(source.clone(), WorkerTransport)),
            config: source,
            now_unix: clock,
            sink: MirrorIngest {
                mirror: &mirror,
                sink,
            },
        },
    };
    for row in requests {
        let id: &str = row.get(0);
        let kind = match row.get::<_, &str>(1) {
            "recording" => TargetKind::Recording,
            "release" => TargetKind::Release,
            _ => return Err("fulfilment_queue_invalid"),
        };
        let target = Target {
            kind,
            mbid: row.get(2),
        };
        enqueue_request(&deps, id, target, Requester::SuperAdmin, now)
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
    run_tick_scheduled(&deps, &deps.store, &holder)
        .await
        .map(|_| ())
        .map_err(|_| "fulfilment_tick_failed")
}

fn paid_members(env: &Env) -> bool {
    super::fair_share::paid_members(|name| env.var(name).ok().map(|v| v.to_string()))
}

/// Member mode serves every supporter's requests, the owner's too; the
/// cron and the completion callback must agree on it.
fn fulfilment_store(env: &Env, app: PgClient, owner: &str) -> PgFulfilmentStore<PgClient> {
    if paid_members(env) {
        PgFulfilmentStore::new(app)
    } else {
        PgFulfilmentStore::for_owner(app, owner.to_string())
    }
}

struct MirrorIngest<'a> {
    mirror: &'a PgMirror<PgClient>,
    sink: ProgrammaticSink<'a>,
}

impl IngestSink for MirrorIngest<'_> {
    async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError> {
        let tags = self.mirror.fulfilment_tags(file).await?;
        self.sink.ingest(ticket, &tags, verified, body).await
    }

    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        self.sink.status(ticket).await
    }

    async fn serving(&self, file: SinkFile<'_>) -> Result<Option<String>, HandoffError> {
        let tags = self.mirror.fulfilment_tags(file).await?;
        self.sink.serving(&tags).await
    }

    async fn adopt_twin(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        verified: &VerifiedFile,
    ) -> Result<Option<String>, HandoffError> {
        let tags = self.mirror.fulfilment_tags(file).await?;
        self.sink.adopt_twin(ticket, &tags, verified).await
    }
}
