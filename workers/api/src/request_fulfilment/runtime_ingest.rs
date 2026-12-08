use std::time::{Duration, UNIX_EPOCH};

use futures_util::{
    lock::{Mutex, MutexGuard},
    Stream, StreamExt,
};
use nntune_core::{
    media::{Header, PLAIN_CHUNK_SIZE},
    origin_sealer::{OriginSealer, SealedChunk},
};
use nntune_ingest::{
    multipart::{resume_checkpoint::ResumeBinding, session_upload::begin, Plan, UploadPart},
    track_writers::TrackRow,
};
use sha2::{Digest, Sha256};
use tokio_postgres::{types::Type, Client};
use worker::Env;
use zeroize::Zeroizing;

use crate::{
    ingest_session_caller::{fresh_uuid, Authorization, UploadError, AUTHORITY_TIMEOUT_MS},
    ingest_session_complete::CompleteRequest,
    ingest_session_complete_worker::{complete_and_publish, CompleteStorage, CompletionError},
    ingest_session_http::Receipt,
    ingest_session_http::PRODUCTION_TARGET,
    ingest_session_key::{create, CreateResult},
    ingest_session_lifecycle::{abort, LifecycleError},
    ingest_session_part::{register, PartCommitment, PartScope},
    ingest_session_request::Request,
    ingest_session_stage_policy::worker::{database_target, secret, StageRuntime},
    ingest_session_upload::load_upload,
    private_listening::PrivateListening,
    storage_digest_read::uuid_text,
    worker_entry::{now_millis, with_deadline},
};

use super::{
    publication,
    pull::{refuse, retry},
    worker::{PULL_BUDGET_SECS, PULL_LANES},
    HandoffError, IngestStatus, VerifiedFile, DIGEST_RESERVED, OWNERLESS_CATALOGUE_SQL,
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
    /// Unix seconds by which an upload must end, ahead of the tick's pull budget.
    upload_by: u64,
}

pub(super) struct Tags {
    pub(super) release: String,
    pub(super) recording: String,
    pub(super) disc: i32,
    pub(super) track: i32,
    pub(super) title: String,
    pub(super) artist: String,
    pub(super) album: String,
}

impl Tags {
    fn track_row(&self) -> TrackRow<'_> {
        TrackRow {
            release_id: &self.release,
            title: &self.title,
            medium_no: self.disc,
            track_no: self.track,
            mbid: &self.recording,
            file_ordinal: 0,
        }
    }
}

const RETAIN_SECS: u64 = 86_400;
const STAGING_TONE_BYTES: u64 = 177_175;
// fixtures/synthetic-flac/private-staging/tone-a.flac (CC0).
const STAGING_TONE_SHA256: &str =
    "c935d3368a1f2f22ca87b8ccfa6b9facae070e6e07be1e16abff513835a5f259";
/// Each cleanup step after a failed upload. An upload stops with room for
/// both left in the tick's pull budget, so a hang still frees its digest lease.
const CLEANUP_SECS: u64 = 10;
const ART_WARM_MS: u64 = 3_000;
const WRITER_STEP_MS: u64 = 20_000;
const INGEST_UNAVAILABLE: HandoffError = HandoffError {
    code: "fulfilment_ingest_unavailable",
    retryable: true,
};

/// The fulfilment writer, checked against the production catalogue.
pub(super) async fn connect_writer(
    env: &Env,
) -> Result<(StageRuntime, Client, String), &'static str> {
    let config_error = "fulfilment_ingest_unconfigured";
    let target = database_target(env).ok_or(config_error)?;
    let runtime = StageRuntime::for_fulfilment(env, target).ok_or(config_error)?;
    let (_, bucket) = runtime.sender(env).ok_or(config_error)?;
    let writer = StageRuntime::connect_fulfilment_writer(env, target, &bucket)
        .await
        .map_err(|_| config_error)?;
    if target == &PRODUCTION_TARGET {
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
        let second = StageRuntime::connect_fulfilment_writer(env, target, &bucket)
            .await
            .map_err(|_| config_error)?;
        let bearer = secret(env, "REQUEST_FULFILMENT_INGEST_BEARER").ok_or(config_error)?;
        let credential = runtime.credential(&bearer).ok_or(config_error)?.to_owned();
        let root = StageRuntime::root(env).ok_or(config_error)?;
        let reader = StageRuntime::connect_reader(env)
            .await
            .map_err(|_| config_error)?;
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

    /// An idle writer: at most [`PULL_LANES`] pulls run at once.
    async fn writer(&self) -> MutexGuard<'_, Client> {
        match self.writers.iter().find_map(Mutex::try_lock) {
            Some(writer) => writer,
            None => self.writers[0].lock().await,
        }
    }

    async fn authority(
        &self,
    ) -> Result<crate::ingest_session_caller::CurrentAuthorization, HandoffError> {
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

    async fn upload<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        tags: &Tags,
        verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError> {
        let current = self.authority().await?;
        let peers = [self.runtime.pepper()];
        let auth = Authorization {
            record: &current.record,
            grant: &current.grant,
            bearer: &self.bearer,
            peppers: &peers,
        };
        let request = Request {
            file_bytes: verified.bytes,
            content_sha256: crate::worker_entry::private_browser_worker::hex(&verified.sha256)
                .ok_or(refuse("file_digest_mismatch"))?,
            title: &tags.title,
            artist: &tags.artist,
            album: Some(&tags.album),
        };
        let scope = self.runtime.scope();
        let reload = async |id: &str| self.runtime.read_authority(&self.reader, id).await;
        let mut writer = self.writer().await;
        // A fresh sealer on each attempt. A lost commit is reconciled via
        // status(ticket) before handing the same file off again.
        let attempt = format!(
            "{ticket}-{}",
            uuid_text(fresh_uuid().map_err(upload_error)?)
        );
        let created = bounded(async {
            create(
                &mut writer,
                auth,
                &scope,
                &request,
                &attempt,
                &self.root,
                reload,
            )
            .await
            .map_err(upload_error)
        })
        .await?;
        let CreateResult::New(created) = created else {
            return Err(INGEST_UNAVAILABLE);
        };
        let session = created.context.identities[3];
        let parts = PartScope {
            environment: scope.environment,
            library: scope.library,
            session,
        };
        let result = async {
            let intent = load_upload(&mut writer, auth, &scope, session, &reload)
                .await
                .map_err(|_| INGEST_UNAVAILABLE)?;
            let (sender, _) = self.runtime.sender(self.env).ok_or(INGEST_UNAVAILABLE)?;
            let sender = sender.with_media_address(&intent.record, &intent.plaintext_sha256);
            let cutoff = UNIX_EPOCH + Duration::from_secs(intent.expires_at);
            let retain_until =
                i64::try_from(clock() + RETAIN_SECS).map_err(|_| INGEST_UNAVAILABLE)?;
            let key = format!(
                "media/{}/{}",
                intent.session,
                uuid_text(intent.context.identities[4])
            );
            let upload = sender
                .open_upload(
                    &mut writer,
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
                    &reload,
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
                    receipts.push(send(&mut writer, &part).await?);
                }
                Ok(())
            })
            .await?;
            // Only a clean end of the verified stream can complete a session.
            if let Some(part) = partition.finish().map_err(|_| INGEST_UNAVAILABLE)? {
                receipts.push(send(&mut writer, &part).await?);
            }
            let intent = load_upload(&mut writer, auth, &scope, session, &reload)
                .await
                .map_err(|_| INGEST_UNAVAILABLE)?;
            let receipt =
                CompleteRequest::from_parts(scope.library, &request, receipts.iter().collect())
                    .map_err(upload_error)?;
            let storage = CompleteStorage {
                sender: &sender,
                root: &self.root,
                bucket: &self.bucket,
                retain_until,
            };
            complete_and_publish(
                &mut writer,
                auth,
                &intent,
                &request,
                &receipt,
                &storage,
                reload,
                async |tx, prepared, verified| {
                    publication::publish(
                        tx,
                        ticket,
                        tags.track_row(),
                        prepared,
                        verified,
                        (retain_until, self.cohort.as_ref()),
                    )
                    .await
                },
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
            let lease = publication::release_lease(
                &writer,
                verified,
                (scope.environment, scope.library),
                session,
            );
            let _ = with_deadline(lease, CLEANUP_SECS * 1000, UploadError::Unconfirmed).await;
            // Terminal completed sessions are fenced by the normal lifecycle.
            let aborted = async { abort(&mut writer, auth, &parts, reload).await.map(|_| ()) };
            let _ = with_deadline(aborted, CLEANUP_SECS * 1000, LifecycleError::Unconfirmed).await;
        }
        result
    }

    pub(super) async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        tags: &Tags,
        verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError> {
        if self.fixture_only
            && (verified.sha256 != STAGING_TONE_SHA256 || verified.bytes != STAGING_TONE_BYTES)
        {
            return Err(refuse("fulfilment_staging_fixture_required"));
        }
        self.upload(ticket, tags, verified, body).await?;
        self.prewarm_art(&tags.release).await;
        Ok(())
    }

    /// Fills the release's covers into R2 so the first listener does not wait
    /// on Cover Art Archive. The MusicBrainz Worker accepts and returns at once,
    /// and a failure or a late answer costs only that first wait.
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

    pub(super) async fn adopt_twin(
        &self,
        ticket: &str,
        tags: &Tags,
        verified: &VerifiedFile,
    ) -> Result<Option<String>, HandoffError> {
        if self.fixture_only {
            return Ok(None);
        }
        let retain_until = i64::try_from(clock() + RETAIN_SECS).map_err(|_| INGEST_UNAVAILABLE)?;
        let scope = self.runtime.scope();
        bounded(async {
            let mut writer = self.writer().await;
            let mut tx = begin(&mut writer).await.map_err(|_| INGEST_UNAVAILABLE)?;
            let serving = publication::adopt_twin(
                &mut tx,
                ticket,
                tags.track_row(),
                verified,
                (&self.owner, scope.environment, scope.library),
                (retain_until, self.cohort.as_ref()),
            )
            .await
            .map_err(upload_error)?;
            let Some(serving) = serving else {
                let reserved =
                    publication::digest_reserved(&tx, verified, scope.environment, scope.library)
                        .await
                        .map_err(upload_error)?;
                // Ended before the writer is freed: the other lane may take it at once,
                // and must not start its transaction behind this one's unanswered end.
                tx.rollback().await.map_err(|_| INGEST_UNAVAILABLE)?;
                return if reserved {
                    Err(retry(DIGEST_RESERVED))
                } else {
                    Ok(None)
                };
            };
            // A lost commit reply is reconciled via status(ticket).
            tx.commit().await.map_err(|_| INGEST_UNAVAILABLE)?;
            Ok(Some(serving))
        })
        .await
    }
}

/// A writer step outside an upload's own deadline: a few statements in one
/// transaction, which `begin` caps at 10 s on the server. One still waiting
/// past this is stuck on its connection, so the lane retries instead of
/// holding the tick.
async fn bounded<T>(
    step: impl std::future::Future<Output = Result<T, HandoffError>>,
) -> Result<T, HandoffError> {
    with_deadline(step, WRITER_STEP_MS, retry("fulfilment_writer_timed_out")).await
}

/// Frame arbitrary source chunks for the envelope sealer. The caller must
/// reach a clean verified EOF before it completes the multipart upload.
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
