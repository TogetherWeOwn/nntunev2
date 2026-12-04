use nntune_music_source::HttpMusicSource;
use tokio_postgres::types::Type;
use worker::Env;
use zeroize::Zeroizing;

use crate::{
    ingest_session_http::STAGING_TARGET,
    ingest_session_stage_policy::worker::database_target,
    music_source_runtime::{source_config_from_env, SourceUnavailable, WorkerTransport},
    postgres::{PgClient, PgQuery},
    worker_entry::{connect_fulfilment, now_millis},
};

use super::{
    enqueue_request, run_tick_scheduled, FulfilmentDeps, FulfilmentSettings, PgFulfilmentStore,
    PgMirror, Requester, SourceHandoff, SourceRegrant, Target, TargetKind, WorkerDownload,
    LIVE_DOWNLOAD,
};

#[path = "runtime_ingest.rs"]
mod ingest;
use ingest::ProgrammaticSink;

type Source = HttpMusicSource<WorkerTransport>;
type Handoff<'a> =
    SourceHandoff<WorkerDownload, SourceRegrant<Source>, ProgrammaticSink<'a>, fn() -> u64>;

struct Dependencies<'a> {
    settings: FulfilmentSettings,
    source: Source,
    store: PgFulfilmentStore<PgClient>,
    mirror: &'a PgMirror<PgClient>,
    ingest: Handoff<'a>,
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
        self.mirror
    }

    fn ingest(&self) -> &Self::Ingest {
        &self.ingest
    }

    fn now_unix(&self) -> Option<u64> {
        Some(clock())
    }
}

fn clock() -> u64 {
    now_millis() / 1000
}

pub(crate) async fn run(env: &Env) -> Result<(), &'static str> {
    let source = match source_config_from_env(env) {
        Ok(source) => source,
        Err(SourceUnavailable::Disabled) => return Ok(()),
        Err(error) => return Err(error.code()),
    };
    if database_target(env) != Some(&STAGING_TARGET) {
        return Err("fulfilment_staging_ingest_required");
    }
    let owner =
        secret(env, "REQUEST_FULFILMENT_OWNER_ID").ok_or("fulfilment_owner_unconfigured")?;
    let (app, mirror) = connect_fulfilment(env)
        .await
        .map_err(|_| "fulfilment_database_unavailable")?;
    let mirror = PgMirror::new(mirror);
    let sink = ProgrammaticSink::connect(env, &owner, &mirror).await?;
    let now = i64::try_from(clock()).map_err(|_| "fulfilment_clock_unavailable")?;
    let requests = app
        .query_typed(
            "SELECT r.id, r.target_kind, r.target_mbid FROM public.track_requests r
         JOIN public.track_request_supporters s ON s.request_id = r.id AND s.user_id = $1
         JOIN public.users u ON u.id = s.user_id AND u.role = 'admin' AND u.deleting_at IS NULL
         WHERE r.status = 'open' AND NOT EXISTS
             (SELECT FROM public.fulfilment_job_requests m WHERE m.request_id = r.id)
           AND NOT EXISTS (SELECT FROM public.track_request_supporters other
                           WHERE other.request_id = r.id AND other.user_id <> $1)
         ORDER BY r.created_at, r.id LIMIT 16",
            &[(&owner.as_str(), Type::TEXT)],
        )
        .await
        .map_err(|_| "fulfilment_queue_unavailable")?;
    let deps = Dependencies {
        settings: FulfilmentSettings {
            enabled: true,
            fetch_full_album: env
                .var("REQUEST_FULFILMENT_FULL_ALBUM")
                .ok()
                .is_some_and(|flag| flag.to_string() == "1"),
            ..FulfilmentSettings::default()
        },
        source: Source::new(source.clone(), WorkerTransport),
        store: PgFulfilmentStore::for_owner(app, owner.to_string()),
        mirror: &mirror,
        ingest: SourceHandoff {
            download: LIVE_DOWNLOAD,
            regrant: SourceRegrant(Source::new(source.clone(), WorkerTransport)),
            config: source,
            now_unix: clock,
            sink,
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
    let holder =
        crate::ingest_session_caller::fresh_uuid().map_err(|_| "fulfilment_random_unavailable")?;
    let holder = crate::storage_digest_read::uuid_text(holder);
    run_tick_scheduled(&deps, &deps.store, &holder)
        .await
        .map_err(|_| "fulfilment_tick_failed")?;
    Ok(())
}

pub(super) fn secret(env: &Env, name: &str) -> Option<Zeroizing<String>> {
    env.secret(name)
        .ok()
        .map(|value| Zeroizing::new(value.to_string()))
}
