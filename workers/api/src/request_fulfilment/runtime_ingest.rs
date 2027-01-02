use std::collections::BTreeMap;
use std::time::{Duration, UNIX_EPOCH};

use futures_util::{
    lock::{Mutex, MutexGuard},
    Stream, StreamExt,
};
use nntune_core::{
    media::{Header, PLAIN_CHUNK_SIZE},
    origin_sealer::{OriginSealer, SealedChunk},
};
use nntune_ingest::multipart::{
    resume_checkpoint::ResumeBinding, s3_completion::S3CompletionSender, Plan, UploadPart,
};
use serde_json::json;
use sha2::{Digest, Sha256};
use tokio_postgres::{types::Type, Client, Transaction};
use worker::Env;
use zeroize::Zeroizing;

use crate::{
    handlers::StoreError,
    ingest_session_caller::{
        fresh_uuid, Authorization, CurrentAuthorization, UploadError, AUTHORITY_TIMEOUT_MS,
    },
    ingest_session_complete::CompleteRequest,
    ingest_session_complete_worker::{complete_and_publish, CompleteStorage, CompletionError},
    ingest_session_http::Receipt,
    ingest_session_http::PRODUCTION_TARGET,
    ingest_session_key::{create, CreateResult, CreateScope},
    ingest_session_lifecycle::{abort, LifecycleError},
    ingest_session_part::{register, PartCommitment, PartScope},
    ingest_session_request::Request,
    ingest_session_stage_policy::worker::{database_target, secret, StageRuntime},
    ingest_session_upload::load_upload,
    postgres::{PgClient, PgConnect, PgQuery},
    private_listening::PrivateListening,
    storage_digest_read::uuid_text,
    worker_entry::{now_millis, with_deadline},
};

use super::{
    import::{covers, Cover, Decoded, Picture},
    import_store::{self, Fingerprint, Position, Scope},
    placement::{At, Reference},
    placement_gate::{Claim, Gate},
    publication, published,
    pull::{hex, refuse, retry},
    reference::{self, Master, PlacementGate, Recorded, NOT_READY},
    service_admission::{admit_requesters, release_held},
    stored_import::{decoded, stored_flac, Imported},
    transitions::PLACEMENT_CLOSED,
    worker::{PULL_BUDGET_SECS, PULL_LANES},
    Download, Entry, HandoffError, IngestStatus, Mirror, Released, Staged, Target, TargetKind,
    VerifiedFile, DIGEST_RESERVED, OWNERLESS_CATALOGUE_SQL,
};

pub(super) struct ProgrammaticSink<'a> {
    env: &'a Env,
    runtime: StageRuntime,
    owner: String,
    credential: String,
    bearer: Zeroizing<String>,
    root: Zeroizing<[u8; 32]>,
    reader: Client,
    writers: [Mutex<Client>; PULL_LANES],
    bucket: String,
    cohort: Option<PrivateListening>,
    fixture_only: bool,
    upload_by: u64,
}

/// The edition position a file was placed at, as the mirror lists it. These
/// name the track; nothing here is read from the file.
#[derive(Clone)]
pub(crate) struct Tags {
    pub(crate) release: String,
    pub(crate) recording: String,
    pub(crate) disc: i32,
    pub(crate) track: i32,
    pub(crate) title: String,
    pub(crate) artist: String,
    pub(crate) album: String,
}

impl Tags {
    pub(crate) fn track_row(&self) -> nntune_ingest::track_writers::TrackRow<'_> {
        nntune_ingest::track_writers::TrackRow {
            release_id: &self.release,
            title: &self.title,
            medium_no: self.disc,
            track_no: self.track,
            mbid: &self.recording,
            file_ordinal: 0,
        }
    }

    fn position(&self) -> Position<'_> {
        Position {
            release: &self.release,
            medium: self.disc,
            track: self.track,
            recording: &self.recording,
            title: &self.title,
        }
    }
}

const RETAIN_SECS: u64 = 86_400;
const STAGING_TONE_BYTES: u64 = 177_175;
// fixtures/synthetic-flac/private-staging/tone-a.flac (CC0).
const STAGING_TONE_SHA256: &str =
    "c935d3368a1f2f22ca87b8ccfa6b9facae070e6e07be1e16abff513835a5f259";
const CLEANUP_SECS: u64 = 10;
const ART_WARM_MS: u64 = 3_000;
const WRITER_STEP_MS: u64 = 20_000;
/// The coordinator login on the authoritative mirror. Absent, nothing publishes.
const PLACEMENT_BINDING: &str = "MB_PLACEMENT_DB";

const INGEST_UNAVAILABLE: HandoffError = HandoffError {
    code: "fulfilment_ingest_unavailable",
    retryable: true,
};

/// A writer or reader the database logged in but could not serve in time is
/// unavailable and retried; any other connect failure is the deployment's setup.
fn connect_failure(error: crate::ingest_session_stage_policy::RoleConnectError) -> &'static str {
    use crate::ingest_session_stage_policy::RoleConnectError::{Busy, Setup};
    match error {
        Busy => INGEST_UNAVAILABLE.code,
        Setup => "fulfilment_ingest_unconfigured",
    }
}

pub(super) async fn connect_writer(
    env: &Env,
) -> Result<(StageRuntime, Client, String), &'static str> {
    let config_error = "fulfilment_ingest_unconfigured";
    let target = database_target(env).ok_or(config_error)?;
    let runtime = StageRuntime::for_fulfilment(env, &target).ok_or(config_error)?;
    let (_, bucket) = runtime.sender(env).ok_or(config_error)?;
    let writer = StageRuntime::connect_fulfilment_writer(env, &target, &bucket)
        .await
        .map_err(connect_failure)?;
    if target == PRODUCTION_TARGET {
        let scope = runtime.scope();
        with_deadline(
            async {
                writer
                    .query_typed_opt(
                        OWNERLESS_CATALOGUE_SQL,
                        &[
                            (&uuid_text(scope.environment), Type::TEXT),
                            (&uuid_text(scope.library), Type::TEXT),
                        ],
                    )
                    .await
                    .map_err(|_| config_error)?
                    .ok_or(config_error)
            },
            AUTHORITY_TIMEOUT_MS,
            config_error,
        )
        .await?;
    }
    Ok((runtime, writer, bucket))
}

impl<'a> ProgrammaticSink<'a> {
    pub(super) async fn connect(env: &'a Env, owner: &str) -> Result<Self, &'static str> {
        let config_error = "fulfilment_ingest_unconfigured";
        let (runtime, first, bucket) = connect_writer(env).await?;
        let target = database_target(env).ok_or(config_error)?;
        let second = StageRuntime::connect_fulfilment_writer(env, &target, &bucket)
            .await
            .map_err(connect_failure)?;
        let bearer = secret(env, "REQUEST_FULFILMENT_INGEST_BEARER").ok_or(config_error)?;
        let credential = runtime.credential(&bearer).ok_or(config_error)?.to_owned();
        let root = StageRuntime::root(env).ok_or(config_error)?;
        let reader = StageRuntime::connect_reader(env)
            .await
            .map_err(connect_failure)?;
        let sink = Self {
            env,
            runtime,
            owner: owner.to_owned(),
            credential,
            bearer,
            root,
            reader,
            writers: [Mutex::new(first), Mutex::new(second)],
            bucket,
            cohort: env
                .var("PRIVATE_LISTENING_COHORT")
                .ok()
                .and_then(|raw| PrivateListening::parse(&raw.to_string())),
            fixture_only: !env
                .var("REQUEST_FULFILMENT_SOURCE_AUDIO")
                .ok()
                .is_some_and(|flag| flag.to_string() == "1"),
            upload_by: clock() + PULL_BUDGET_SECS as u64 - 3 * CLEANUP_SECS,
        };
        sink.authority().await.map_err(|e| e.code)?;
        Ok(sink)
    }

    async fn writer(&self) -> MutexGuard<'_, Client> {
        match self.writers.iter().find_map(Mutex::try_lock) {
            Some(writer) => writer,
            None => self.writers[0].lock().await,
        }
    }

    async fn authority(&self) -> Result<CurrentAuthorization, HandoffError> {
        use crate::native_rest::{authorize, Scope};
        let current = self
            .runtime
            .read_authority(&self.reader, &self.credential)
            .await
            .map_err(|_| INGEST_UNAVAILABLE)?
            .filter(|current| current.record.user_id == self.owner)
            .ok_or(refuse("fulfilment_ingest_unauthorized"))?;
        authorize(
            &current.record,
            &self.bearer,
            Scope::IngestSubmit,
            clock(),
            &self.owner,
            &[self.runtime.pepper()],
        )
        .map_err(|_| refuse("fulfilment_ingest_unauthorized"))?;
        Ok(current)
    }

    fn scope(&self) -> (String, String) {
        let scope = self.runtime.scope();
        (uuid_text(scope.environment), uuid_text(scope.library))
    }

    pub(super) async fn ingest<B, O>(
        &self,
        ticket: &str,
        tags: &Tags,
        imported: &Imported,
        open: O,
    ) -> Result<Staged, HandoffError>
    where
        B: futures_util::Stream<Item = Result<Vec<u8>, ()>>,
        O: AsyncFn() -> Result<B, HandoffError>,
    {
        if imported.proof.is_none() {
            return Err(refuse("fulfilment_proof_missing"));
        }
        let received = &imported.received;
        if self.fixture_only
            && (received.sha256 != STAGING_TONE_SHA256 || received.bytes != STAGING_TONE_BYTES)
        {
            return Err(refuse("fulfilment_staging_fixture_required"));
        }
        let fingerprint =
            fingerprint(imported).ok_or(refuse("fulfilment_fingerprint_unavailable"))?;
        let current = self.authority().await?;
        let peers = [self.runtime.pepper()];
        let uploader = Uploader {
            auth: Authorization {
                record: &current.record,
                grant: &current.grant,
                bearer: &self.bearer,
                peppers: &peers,
            },
            scope: self.runtime.scope(),
            sender: || self.runtime.sender(self.env).map(|(sender, _)| sender),
            root: &self.root,
            bucket: &self.bucket,
            reload: async |id: &str| self.runtime.read_authority(&self.reader, id).await,
            retain_until: i64::try_from(clock() + RETAIN_SECS).map_err(|_| INGEST_UNAVAILABLE)?,
            upload_by: self.upload_by,
        };
        let (environment, library) = self.scope();
        let scope = Scope {
            owner: &self.owner,
            environment: &environment,
            library: &library,
        };
        let mut writer = self.writer().await;
        let stored = store_import(
            &uploader,
            &mut writer,
            scope,
            ticket,
            tags,
            imported,
            &fingerprint,
            open,
        )
        .await?;
        drop(writer);
        self.prewarm_art(&tags.release).await;
        Ok(Staged {
            import: stored.import,
            covers: stored.covers,
        })
    }

    /// Whether the writer may deliver new imports: read the shared catalogue's
    /// two views and call the four entry points. Until it may, nothing runs.
    pub(super) async fn ready(&self) -> Result<bool, HandoffError> {
        bounded(async {
            let writer = self.writer().await;
            import_store::delivery_ready(&writer)
                .await
                .map_err(upload_error)
        })
        .await
    }

    async fn prewarm_art(&self, release: &str) {
        if let Ok(art) = self.env.service("ART_MB") {
            let url = format!("https://nntune-mb/internal/art/release/{release}?warm=1");
            let warm = async { art.fetch(url, None).await.map(drop).map_err(drop) };
            let _ = with_deadline(warm, ART_WARM_MS, ()).await;
        }
    }

    pub(super) async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        bounded(async {
            let writer = self.writer().await;
            let scope = self.runtime.scope();
            publication::published(
                &writer,
                ticket,
                &self.owner,
                scope.environment,
                scope.library,
            )
            .await
            .map(|found| found.then_some(IngestStatus::Playable))
            .map_err(upload_error)
        })
        .await
    }

    pub(super) async fn serving(&self, tags: &Tags) -> Result<Option<String>, HandoffError> {
        if self.fixture_only {
            return Ok(None);
        }
        bounded(async {
            let writer = self.writer().await;
            let scope = self.runtime.scope();
            publication::serving(
                &writer,
                tags.track_row(),
                (&self.owner, scope.environment, scope.library),
            )
            .await
            .map_err(upload_error)
        })
        .await
    }

    /// Whether a track of another recording holds this position
    /// ([`publication::taken`]).
    pub(super) async fn taken(&self, tags: &Tags) -> Result<bool, HandoffError> {
        if self.fixture_only {
            return Ok(false);
        }
        bounded(async {
            let writer = self.writer().await;
            (publication::taken(&writer, tags.track_row()).await).map_err(upload_error)
        })
        .await
    }

    pub(super) async fn audio(&self, ticket: &str) -> Result<Option<Decoded>, HandoffError> {
        bounded(async {
            let writer = self.writer().await;
            let scope = self.runtime.scope();
            let (owner, environment, library) = (&self.owner, scope.environment, scope.library);
            publication::audio(&writer, ticket, owner, environment, library)
                .await
                .map_err(upload_error)
        })
        .await
    }

    pub(super) async fn approved(&self, release: &str) -> Result<Vec<Reference>, HandoffError> {
        let (environment, library) = self.scope();
        let scope = Scope {
            owner: &self.owner,
            environment: &environment,
            library: &library,
        };
        bounded(async {
            let writer = self.writer().await;
            import_store::approved(&writer, scope, release)
                .await
                .map_err(upload_error)
        })
        .await
    }

    /// The exact audio a staged import keeps ([`import_store::staged_audio`]).
    pub(super) async fn staged(&self, import: &str) -> Result<Option<Decoded>, HandoffError> {
        let (environment, library) = self.scope();
        let scope = Scope {
            owner: &self.owner,
            environment: &environment,
            library: &library,
        };
        bounded(async {
            let writer = self.writer().await;
            import_store::staged_audio(&*writer, scope, import)
                .await
                .map_err(upload_error)
        })
        .await
    }

    /// Drops what these tickets staged, on the API login `app`, which may
    /// unlink new imports ([`import_store::unstage`]). Returns how many.
    pub(super) async fn unstage(
        &self,
        app: &impl PgQuery,
        tickets: &[String],
    ) -> Result<i64, HandoffError> {
        let (environment, library) = self.scope();
        let scope = Scope {
            owner: &self.owner,
            environment: &environment,
            library: &library,
        };
        bounded(async {
            import_store::unstage(app, scope, tickets)
                .await
                .map_err(upload_error)
        })
        .await
    }

    /// Links the covers of each staged entry, now that it plays. A cover that
    /// does not link stays unlinked; a replay links it again.
    pub(super) async fn link_covers(&self, entries: &[Entry]) {
        let (environment, library) = self.scope();
        let scope = Scope {
            owner: &self.owner,
            environment: &environment,
            library: &library,
        };
        let Ok(until) = i64::try_from(self.upload_by) else {
            return;
        };
        let mut writer = self.writer().await;
        link_covers(&mut writer, scope, entries, until).await;
    }

    /// Every import recorded for `release`, on the API login `app`
    /// ([`import_store::uploaded`]).
    pub(super) async fn uploaded(
        &self,
        app: &impl PgQuery,
        release: &str,
    ) -> Result<Vec<import_store::ReleaseImport>, HandoffError> {
        let (environment, library) = self.scope();
        let scope = Scope {
            owner: &self.owner,
            environment: &environment,
            library: &library,
        };
        bounded(async {
            import_store::uploaded(app, scope, release)
                .await
                .map_err(upload_error)
        })
        .await
    }

    /// The positions whose recorded original decodes to each file's samples,
    /// on the API login `app` ([`import_store::nominated`]).
    pub(super) async fn nominated(
        &self,
        app: &impl PgQuery,
        audio: &str,
    ) -> Result<Vec<(usize, String, At)>, HandoffError> {
        let (environment, library) = self.scope();
        let scope = Scope {
            owner: &self.owner,
            environment: &environment,
            library: &library,
        };
        bounded(async {
            import_store::nominated(app, scope, audio)
                .await
                .map_err(upload_error)
        })
        .await
    }

    /// Records each master of the plan as a reference in this library, where
    /// it is never published, on the API login `app`. No writer takes part.
    pub(super) async fn record_references<M: Mirror, D: Download>(
        &self,
        app: &mut impl PgConnect,
        mirror: &M,
        masters: &[Master],
        download: &D,
    ) -> Result<Vec<Result<Recorded, HandoffError>>, HandoffError> {
        let (environment, library) = self.scope();
        let scope = Scope {
            owner: &self.owner,
            environment: &environment,
            library: &library,
        };
        reference::intake(app, mirror, scope, masters, download, fingerprint, self).await
    }

    /// Publishes under a claim on the mirror's placement gate, so a catalogue
    /// change either waits for this commit or shows in its final read. Covers
    /// link once it commits.
    pub(super) async fn release(
        &self,
        release: &str,
        entries: &[Entry],
    ) -> Result<(), HandoffError> {
        bounded(async {
            let (environment, library) = self.scope();
            let until = i64::try_from(self.upload_by).map_err(|_| INGEST_UNAVAILABLE)?;
            let gate = self.placement_gate(&environment).await;
            let mut gate = gate.ok_or(retry(PLACEMENT_CLOSED))?;
            let claim = Claim::new(uuid_text(fresh_uuid().map_err(|_| INGEST_UNAVAILABLE)?));
            let mut writer = self.writer().await;
            let released = match gate.claim(&claim).await {
                false => Err(retry(PLACEMENT_CLOSED)),
                true => {
                    let policy = self.cohort.as_ref();
                    let scope = Scope {
                        owner: &self.owner,
                        environment: &environment,
                        library: &library,
                    };
                    let tickets: Vec<String> = entries.iter().map(|e| e.ticket.clone()).collect();
                    release_held(&mut writer, policy, &self.owner, &tickets, async |tx| {
                        gate.bind(&claim, tx).await?;
                        let mirror = gate.mirror().await?;
                        publish(tx, policy, scope, &mirror, (release, entries), until).await
                    })
                    .await
                    .map_err(|_| INGEST_UNAVAILABLE)
                }
            };
            gate.settle(&mut writer, &claim).await;
            released?
                .map(drop)
                .ok_or(refuse("fulfilment_proof_changed"))
        })
        .await?;
        self.link_covers(entries).await;
        Ok(())
    }

    /// Where these entries stand on `release`, read on the writer without the
    /// mirror ([`publication::released`]).
    pub(super) async fn released(
        &self,
        release: &str,
        entries: &[Entry],
    ) -> Result<Released, HandoffError> {
        bounded(async {
            let (environment, library) = self.scope();
            let scope = Scope {
                owner: &self.owner,
                environment: &environment,
                library: &library,
            };
            let mut writer = self.writer().await;
            let read = writer.transaction().await.map_err(|_| INGEST_UNAVAILABLE)?;
            let released = publication::released(&read, scope, release, entries).await;
            released.map_err(|_| INGEST_UNAVAILABLE)
        })
        .await
    }

    /// The releases that play each target after its own, read on the writer
    /// without the mirror ([`published::playing`]).
    pub(super) async fn playing(
        &self,
        wanted: &[(Target, Option<String>)],
        limit: usize,
    ) -> Result<Vec<Vec<String>>, HandoffError> {
        bounded(async {
            let (environment, library) = self.scope();
            let mine = (self.owner.as_str(), environment.as_str(), library.as_str());
            let mut writer = self.writer().await;
            let read = writer.transaction().await.map_err(|_| INGEST_UNAVAILABLE)?;
            let playing = published::playing(&read, mine, wanted, limit).await;
            playing.map_err(|_| INGEST_UNAVAILABLE)
        })
        .await
    }

    /// What `release` plays, read on the writer without the mirror
    /// ([`publication::played`]).
    pub(super) async fn positions(
        &self,
        release: &str,
    ) -> Result<Option<BTreeMap<(u32, u32), String>>, HandoffError> {
        bounded(async {
            let (environment, library) = self.scope();
            let scope = Scope {
                owner: &self.owner,
                environment: &environment,
                library: &library,
            };
            let mut writer = self.writer().await;
            let read = writer.transaction().await.map_err(|_| INGEST_UNAVAILABLE)?;
            let played = publication::played(&read, scope, release).await;
            played.map_err(|_| INGEST_UNAVAILABLE)
        })
        .await
    }

    /// A lost publication reply can leave the album playable and its claim
    /// counted. Recovery must not depend on another album being published.
    pub(super) async fn settle_previous(&self, app: &mut impl PgConnect) {
        let (environment, _) = self.scope();
        if let Some(mut gate) = self.placement_gate(&environment).await {
            gate.settle_reference(app).await;
            let mut writer = self.writer().await;
            gate.settle_claims(&mut writer, None).await;
        }
    }

    /// The coordinator's own path to the gate's primary, if one is bound.
    async fn placement_gate(&self, publisher: &str) -> Option<Gate> {
        let target = self.env.hyperdrive(PLACEMENT_BINDING).ok()?;
        let mut config: tokio_postgres::Config = target.connection_string().parse().ok()?;
        config.ssl_mode(tokio_postgres::config::SslMode::Disable);
        let socket = target.connect().ok()?;
        socket.opened().await.ok()?;
        let (client, connection) = config
            .connect_raw(socket, tokio_postgres::NoTls)
            .await
            .ok()?;
        wasm_bindgen_futures::spawn_local(async move {
            let _ = connection.await;
        });
        Some(Gate::new(PgClient::new(client), publisher.to_owned()))
    }
}

impl PlacementGate for ProgrammaticSink<'_> {
    async fn idle(&self) -> bool {
        let (environment, _) = self.scope();
        match self.placement_gate(&environment).await {
            Some(gate) => gate.idle().await,
            None => false,
        }
    }

    async fn hold(&self, tx: &impl PgQuery, import: &str) -> bool {
        let (environment, _) = self.scope();
        match self.placement_gate(&environment).await {
            Some(mut gate) => gate.hold(tx, import).await,
            None => false,
        }
    }

    async fn settle(&self, app: &mut impl PgConnect) {
        let (environment, _) = self.scope();
        if let Some(mut gate) = self.placement_gate(&environment).await {
            gate.settle_reference(app).await;
        }
    }
}

/// The fingerprint the import computed from its own verified decode, recorded
/// as evidence only. None when the audio is too short or its rate unsupported,
/// and then nothing is recorded.
pub(super) fn fingerprint(imported: &Imported) -> Option<Fingerprint> {
    let fingerprint = imported.import.fingerprint.as_ref().ok()?;
    Some(Fingerprint {
        version: fingerprint.version().into(),
        bytes: fingerprint.bytes().to_vec(),
    })
}

/// What one call stored, for callers that check it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Stored {
    pub(crate) import: String,
    pub(crate) object: String,
    /// Its stored FLAC was uploaded by this call, not found already stored.
    pub(crate) uploaded: bool,
    /// The picture types it recorded as covers, linked once it plays.
    pub(crate) covers: Vec<u8>,
}

/// Commit the import and covers before uploading, using the job as the retry
/// key, and stage it: it takes no position until its release publishes it.
/// If the writer loses access mid-tick, retry after rollout instead of
/// treating the file as rejected.
#[allow(
    clippy::too_many_arguments,
    reason = "The runtime adapter forwards separate ingest and service inputs"
)]
pub(crate) async fn store_import<R, S, B, O>(
    uploader: &Uploader<'_, R, S>,
    writer: &mut Client,
    scope: Scope<'_>,
    ticket: &str,
    tags: &Tags,
    imported: &Imported,
    fingerprint: &Fingerprint,
    open: O,
) -> Result<Stored, HandoffError>
where
    R: AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
    S: Fn() -> Option<S3CompletionSender>,
    B: futures_util::Stream<Item = Result<Vec<u8>, ()>>,
    O: AsyncFn() -> Result<B, HandoffError>,
{
    let stored = store(
        uploader,
        writer,
        scope,
        ticket,
        tags,
        imported,
        fingerprint,
        open,
    )
    .await;
    match stored {
        Err(error)
            if !error.retryable
                && !matches!(import_store::delivery_ready(writer).await, Ok(true)) =>
        {
            Err(retry(NOT_READY))
        }
        stored => stored,
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "The runtime adapter forwards separate ingest and service inputs"
)]
async fn store<R, S, B, O>(
    uploader: &Uploader<'_, R, S>,
    writer: &mut Client,
    scope: Scope<'_>,
    ticket: &str,
    tags: &Tags,
    imported: &Imported,
    fingerprint: &Fingerprint,
    open: O,
) -> Result<Stored, HandoffError>
where
    R: AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
    S: Fn() -> Option<S3CompletionSender>,
    B: futures_util::Stream<Item = Result<Vec<u8>, ()>>,
    O: AsyncFn() -> Result<B, HandoffError>,
{
    let fresh = || fresh_uuid().map(uuid_text).map_err(upload_error);
    let import_id = fresh()?;
    let job = format!("{ticket}-{}", fresh()?);
    let pictures: Vec<_> = (imported.import.source.pictures.iter())
        .map(|p| Picture {
            picture_type: p.picture_type,
            mime: &p.mime,
            data: &p.data,
        })
        .collect();
    let covers: Vec<Cover<'_>> = covers(&pictures).into_iter().flatten().collect();
    let at = tags.position();
    // Only a proof of this import's own samples at this position is kept, as
    // evidence of why it published; no proof ever approves audio.
    let place = (u32::try_from(tags.disc).ok()).zip(u32::try_from(tags.track).ok());
    let audio = decoded(&imported.import.audio);
    let proof = imported.proof.as_ref();
    if let Some(p) = proof {
        if !p.for_recording(&tags.recording)
            || !place.is_some_and(|at| p.holds(&tags.release, at, Some(&audio)))
        {
            return Err(refuse("fulfilment_proof_changed"));
        }
    }
    let metadata = json!({
        "ticket": ticket, "release": tags.release, "recording": tags.recording,
        "disc": tags.disc, "track": tags.track, "title": tags.title,
        "artist": tags.artist, "album": tags.album, "proof": proof,
    });
    bounded(async {
        import_store::record(
            writer,
            scope,
            &import_id,
            &job,
            &at,
            imported,
            &metadata,
            fingerprint,
            &covers,
        )
        .await
        .map_err(upload_error)
    })
    .await?;
    let until = i64::try_from(uploader.upload_by).map_err(|_| INGEST_UNAVAILABLE)?;
    let stage = async |writer: &mut Client| {
        bounded(async {
            (import_store::stage(writer, scope.owner, &import_id, until).await).map_err(|error| {
                match error {
                    UploadError::Refused => refuse("fulfilment_publish_refused"),
                    UploadError::Unconfirmed => retry("fulfilment_publish_unconfirmed"),
                }
            })
        })
        .await
    };
    let (object, uploaded) = match stage(writer).await? {
        Some(object) => (object, false),
        None => {
            let stored = imported.stored;
            let request = Request {
                file_bytes: stored.bytes,
                content_sha256: stored.sha256,
                title: &tags.title,
                artist: &tags.artist,
                album: Some(&tags.album),
            };
            let body = stored_flac(open().await?, &imported.import.storage, stored);
            // On timeout this tick's authorization is spent. The next tick
            // stages first, so even a lost upload reply cannot duplicate it.
            let upload = match uploader.upload(writer, &job, &request, body).await {
                Err(e) if e.code == "fulfilment_upload_timed_out" => return Err(e),
                result => result,
            };
            // Another import may have stored the same audio meanwhile.
            match (stage(writer).await?, upload) {
                (Some(object), _) => (object, true),
                (None, Err(error)) => {
                    let held = import_store::held(writer, scope, &stored.sha256, stored.bytes);
                    return Err(match held.await {
                        Ok(true) => retry(DIGEST_RESERVED),
                        _ => error,
                    });
                }
                (None, Ok(())) => return Err(retry("fulfilment_publish_unconfirmed")),
            }
        }
    };
    Ok(Stored {
        import: import_id,
        object,
        uploaded,
        covers: covers.iter().map(Cover::picture_type).collect(),
    })
}

/// Publishes each staged entry at its listed position, in (medium, track)
/// order, and admits who asked for it, then confirms the whole release
/// against `mirror`, all in `tx`. False refuses the release: a position took
/// other audio, a staged import is gone, or the listing changed.
pub(crate) async fn publish(
    tx: &mut Transaction<'_>,
    policy: Option<&crate::private_listening::PrivateListening>,
    scope: Scope<'_>,
    mirror: &impl Mirror,
    (release, entries): (&str, &[Entry]),
    until: i64,
) -> Result<bool, ()> {
    let mut staged: Vec<_> = (entries.iter())
        .filter_map(|e| Some((e.at, e.ticket.as_str(), e.staged.as_ref()?)))
        .collect();
    staged.sort_unstable_by_key(|(at, ..)| *at);
    if !staged.is_empty() {
        let target = Target {
            kind: TargetKind::Release,
            mbid: release.to_owned(),
        };
        let Some(listed) = mirror.tracklist(&target).await.map_err(drop)? else {
            return Ok(false);
        };
        for (at, ticket, staged) in staged {
            let Some(listed) = (listed.tracks.iter()).find(|t| (t.medium_no, t.track_no) == at)
            else {
                return Ok(false);
            };
            let (Ok(medium), Ok(track)) = (i32::try_from(at.0), i32::try_from(at.1)) else {
                return Ok(false);
            };
            let position = Position {
                release,
                medium,
                track,
                recording: &listed.recording_mbid,
                title: &listed.title,
            };
            // Rounded up, as a stored FLAC's seek table gives its length.
            let audio = import_store::staged_audio(&*tx, scope, &staged.import).await;
            let duration = (audio.map_err(drop)?)
                .filter(|a| a.sample_rate > 0)
                .and_then(|a| Some(a.samples.checked_mul(1000)?.div_ceil(a.sample_rate.into())))
                .and_then(|ms| i32::try_from(ms).ok());
            let import = (ticket, staged.import.as_str());
            match import_store::promote(tx, scope, import, &position, duration, until).await {
                Ok(Some(track)) => {
                    admit_requesters(tx, policy, scope.owner, (&track, ticket)).await;
                }
                // Published already under this ticket: a replay.
                Ok(None) => {}
                Err(UploadError::Refused) => return Ok(false),
                Err(UploadError::Unconfirmed) => return Err(()),
            }
        }
    }
    let tickets: Vec<&str> = entries.iter().map(|e| e.ticket.as_str()).collect();
    publication::verify_release(tx, scope, mirror, release, &tickets).await
}

/// Links the covers each staged entry recorded, now that it plays, each in
/// its own transaction and none fatal: linked, kept another image, or not
/// linked, by import and picture type.
pub(crate) async fn link_covers(
    writer: &mut Client,
    scope: Scope<'_>,
    entries: &[Entry],
    until: i64,
) -> Vec<(String, u8, Option<bool>)> {
    let mut linked = Vec::new();
    for staged in entries.iter().filter_map(|e| e.staged.as_ref()) {
        for &cover in &staged.covers {
            let link = import_store::link_cover(writer, scope, &staged.import, cover, until);
            let link = with_deadline(link, WRITER_STEP_MS, UploadError::Unconfirmed).await;
            linked.push((staged.import.clone(), cover, link.ok().map(|r| r.is_some())));
        }
    }
    linked
}

/// One principal's uploads into one library, the way fulfilment stores files.
pub(crate) struct Uploader<'a, R, S> {
    pub(crate) auth: Authorization<'a>,
    pub(crate) scope: CreateScope,
    pub(crate) sender: S,
    pub(crate) root: &'a [u8; 32],
    pub(crate) bucket: &'a str,
    pub(crate) reload: R,
    pub(crate) retain_until: i64,
    /// Unix seconds by which uploads end and publication is authorized.
    pub(crate) upload_by: u64,
}

impl<R, S> Uploader<'_, R, S>
where
    R: AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
    S: Fn() -> Option<S3CompletionSender>,
{
    /// Uploads `body` as one object under the idempotency key `job`.
    pub(crate) async fn upload<B: futures_util::Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        writer: &mut Client,
        job: &str,
        request: &Request<'_>,
        body: B,
    ) -> Result<(), HandoffError> {
        let (auth, scope, reload) = (self.auth, &self.scope, &self.reload);
        let created = bounded(async {
            create(writer, auth, scope, request, job, self.root, reload)
                .await
                .map_err(upload_error)
        })
        .await?;
        let CreateResult::New(created) = created else {
            return Err(INGEST_UNAVAILABLE);
        };
        let created = *created;
        let session = created.context.identities[3];
        let parts = PartScope {
            environment: scope.environment,
            library: scope.library,
            session,
        };
        let result = async {
            let intent = load_upload(writer, auth, scope, session, reload)
                .await
                .map_err(|_| INGEST_UNAVAILABLE)?;
            let sender = (self.sender)().ok_or(INGEST_UNAVAILABLE)?;
            let sender = sender.with_media_address(&intent.record, &intent.plaintext_sha256);
            let cutoff = UNIX_EPOCH + Duration::from_secs(intent.expires_at);
            let key = format!(
                "media/{}/{}",
                intent.session,
                uuid_text(intent.context.identities[4])
            );
            let upload = sender
                .open_upload(
                    writer,
                    &intent.completion_scope(),
                    &intent.lease,
                    &intent.context,
                    &key,
                    cutoff,
                )
                .await
                .map_err(|_| INGEST_UNAVAILABLE)?;
            let sealer = created.into_sealer();
            let header = Header::from_bytes(&intent.context.header);
            let plan = Plan::new(upload.target(), header, request.file_bytes)
                .map_err(|_| INGEST_UNAVAILABLE)?;
            let mut partition = plan.partition();
            let environment = uuid_text(scope.environment);
            let library = uuid_text(scope.library);
            let generation = uuid_text(intent.context.identities[4]);
            let binding = ResumeBinding {
                plan,
                configuration: scope.configuration,
                environment: &environment,
                library: &library,
                session: &intent.session,
                object: &intent.session,
                generation: &generation,
                envelope_scheme: 2,
            };
            let send = async |writer: &mut Client, part: &UploadPart<'_>| {
                let (_, number, bytes, _) = part.request();
                let checksum = Sha256::digest(bytes).into();
                let cutoff = register(
                    writer,
                    auth,
                    &parts,
                    &PartCommitment { number, checksum },
                    reload,
                )
                .await
                .map_err(|_| INGEST_UNAVAILABLE)?;
                let received = sender
                    .put_part(
                        binding,
                        &intent.context,
                        part,
                        &upload,
                        UNIX_EPOCH + Duration::from_secs(cutoff),
                    )
                    .await
                    .map_err(|_| INGEST_UNAVAILABLE)?;
                Ok::<_, HandoffError>(Receipt {
                    part_number: number,
                    etag: received.etag().to_owned(),
                    ciphertext_sha256: checksum,
                })
            };

            let mut receipts = Vec::with_capacity(plan.part_count() as usize);
            seal_source(sealer, body, request.file_bytes, async |sealed| {
                if let Some(part) = partition.push(&sealed).map_err(|_| INGEST_UNAVAILABLE)? {
                    receipts.push(send(writer, &part).await?);
                }
                Ok(())
            })
            .await?;
            if let Some(part) = partition.finish().map_err(|_| INGEST_UNAVAILABLE)? {
                receipts.push(send(writer, &part).await?);
            }
            let intent = load_upload(writer, auth, scope, session, reload)
                .await
                .map_err(|_| INGEST_UNAVAILABLE)?;
            let receipt =
                CompleteRequest::from_parts(scope.library, request, receipts.iter().collect())
                    .map_err(upload_error)?;
            let storage = CompleteStorage {
                sender: &sender,
                root: self.root,
                bucket: self.bucket,
                retain_until: self.retain_until,
            };
            complete_and_publish(
                writer,
                auth,
                &intent,
                request,
                &receipt,
                &storage,
                reload,
                publication::locate,
            )
            .await
            .map_err(|error| match error {
                CompletionError::Upload(error) => upload_error(error),
                CompletionError::Publish(UploadError::Refused) => {
                    retry("fulfilment_publish_refused")
                }
                CompletionError::Publish(UploadError::Unconfirmed) => {
                    retry("fulfilment_publish_unconfirmed")
                }
                CompletionError::InvalidMedia | CompletionError::Authentication => {
                    refuse("fulfilment_invalid_flac")
                }
            })
        };
        let left_ms = self.upload_by.saturating_sub(clock()) * 1000;
        let result = with_deadline(result, left_ms, retry("fulfilment_upload_timed_out")).await;
        if let Err(error) = &result {
            worker::console_warn!("request fulfilment upload failed: {}", error.code);
            let uploaded = VerifiedFile {
                bytes: request.file_bytes,
                sha256: hex(&request.content_sha256),
            };
            let lease = publication::release_lease(
                writer,
                &uploaded,
                (scope.environment, scope.library),
                session,
            );
            let _ = with_deadline(lease, CLEANUP_SECS * 1000, UploadError::Unconfirmed).await;
            let aborted = async { abort(writer, auth, &parts, reload).await.map(|_| ()) };
            let _ = with_deadline(aborted, CLEANUP_SECS * 1000, LifecycleError::Unconfirmed).await;
        }
        result
    }
}

async fn bounded<T>(
    step: impl std::future::Future<Output = Result<T, HandoffError>>,
) -> Result<T, HandoffError> {
    with_deadline(step, WRITER_STEP_MS, retry("fulfilment_writer_timed_out")).await
}

pub(crate) async fn seal_source<B: Stream<Item = Result<Vec<u8>, ()>>>(
    mut sealer: OriginSealer,
    body: B,
    mut remaining: u64,
    mut accept: impl AsyncFnMut(SealedChunk) -> Result<(), HandoffError>,
) -> Result<(), HandoffError> {
    let mut body = std::pin::pin!(body);
    let mut plain = Vec::with_capacity(PLAIN_CHUNK_SIZE as usize);
    while let Some(chunk) = body.next().await {
        let chunk = chunk.map_err(|_| retry("fulfilment_download_changed"))?;
        if chunk.len() as u64 > remaining - plain.len() as u64 {
            return Err(refuse("file_size_mismatch"));
        }
        let mut bytes = chunk.as_slice();
        while !bytes.is_empty() {
            let want = remaining.min(PLAIN_CHUNK_SIZE) as usize;
            let take = bytes.len().min(want - plain.len());
            plain.extend_from_slice(&bytes[..take]);
            bytes = &bytes[take..];
            if plain.len() == want {
                let sealed = sealer.seal_chunk(&plain).map_err(|_| INGEST_UNAVAILABLE)?;
                remaining -= want as u64;
                plain.clear();
                accept(sealed).await?;
            }
        }
    }
    if remaining != 0 {
        return Err(retry("fulfilment_download_changed"));
    }
    Ok(())
}

fn upload_error(error: UploadError) -> HandoffError {
    match error {
        UploadError::Refused => refuse("fulfilment_ingest_refused"),
        UploadError::Unconfirmed => INGEST_UNAVAILABLE,
    }
}

pub(super) fn clock() -> u64 {
    now_millis() / 1000
}
