use std::time::{Duration, UNIX_EPOCH};

use futures_util::{lock::Mutex, Stream, StreamExt};
use nntune_core::media::{Header, PLAIN_CHUNK_SIZE};
use nntune_ingest::{
    multipart::{resume_checkpoint::ResumeBinding, Plan},
    track_writers::TrackRow,
};
use sha2::{Digest, Sha256};
use tokio_postgres::{types::Type, Client};
use worker::Env;
use zeroize::Zeroizing;

use crate::{
    ingest_session_caller::{fresh_uuid, Authorization, UploadError},
    ingest_session_complete::CompleteRequest,
    ingest_session_complete_worker::{complete_and_publish, CompleteStorage, CompletionError},
    ingest_session_http::Receipt,
    ingest_session_key::{create, CreateResult},
    ingest_session_lifecycle::abort,
    ingest_session_part::{register, PartCommitment, PartScope},
    ingest_session_request::Request,
    ingest_session_stage_policy::worker::StageRuntime,
    ingest_session_upload::load_upload,
    postgres::{PgClient, PgQuery},
    storage_digest_read::uuid_text,
};

use super::{
    super::pull::{refuse, retry},
    super::{HandoffError, IngestSink, IngestStatus, PgMirror, SinkFile, VerifiedFile},
    clock, secret,
};

pub(super) struct ProgrammaticSink<'a> {
    env: &'a Env,
    runtime: StageRuntime,
    owner: String,
    credential: String,
    bearer: Zeroizing<String>,
    root: Zeroizing<[u8; 32]>,
    reader: Client,
    writer: Mutex<Client>,
    bucket: String,
    mirror: &'a PgMirror<PgClient>,
}

struct Tags {
    release: String,
    recording: String,
    disc: i32,
    track: i32,
    title: String,
    artist: String,
    album: String,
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
// fixtures/synthetic-flac/private-staging/tone-a.flac (CC0).
const STAGING_TONE_SHA256: &str =
    "c935d3368a1f2f22ca87b8ccfa6b9facae070e6e07be1e16abff513835a5f259";
const INGEST_UNAVAILABLE: HandoffError = HandoffError {
    code: "fulfilment_ingest_unavailable",
    retryable: true,
};

impl<'a> ProgrammaticSink<'a> {
    pub(super) async fn connect(
        env: &'a Env,
        owner: &str,
        mirror: &'a PgMirror<PgClient>,
    ) -> Result<Self, &'static str> {
        let config_error = "fulfilment_ingest_unconfigured";
        let runtime = StageRuntime::from_env(env).ok_or(config_error)?;
        let bearer = secret(env, "REQUEST_FULFILMENT_INGEST_BEARER").ok_or(config_error)?;
        let credential = runtime.credential(&bearer).ok_or(config_error)?.to_owned();
        let root = StageRuntime::root(env).ok_or(config_error)?;
        let (_, bucket) = runtime
            .sender(env)
            .filter(|(_, bucket)| bucket == "nntune-staging")
            .ok_or(config_error)?;
        let reader = StageRuntime::connect_reader(env)
            .await
            .map_err(|_| config_error)?;
        let writer = StageRuntime::connect_fulfilment_writer(env)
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
            writer: Mutex::new(writer),
            bucket,
            mirror,
        };
        sink.authority().await.map_err(|e| e.code)?;
        Ok(sink)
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

    async fn tags(&self, file: SinkFile<'_>) -> Result<Tags, HandoffError> {
        let recording = &file.file.recording_mbid;
        let release = file.release_mbid;
        let disc = file.file.disc_number.and_then(|n| i32::try_from(n).ok());
        let track = file.file.track_number.and_then(|n| i32::try_from(n).ok());
        let isrc = &file.file.isrc;
        // A confirmed recording uses its home release when the match did not
        // confirm one. An album sibling needs both an exact position and ISRC.
        let rows = self
            .mirror
            .client
            .query_typed(
                "SELECT t.release_mbid::text, rec.mbid::text, t.medium_no::int4, t.track_no::int4,
                    rec.title, a.name, rel.title
             FROM public.mb_track t
             JOIN public.mb_recording rec ON rec.mbid = t.recording_mbid
             JOIN public.mb_release rel ON rel.mbid = t.release_mbid
             JOIN public.mb_artist a ON a.mbid = rel.artist_mbid
             WHERE t.release_mbid = COALESCE($2::text::uuid, rec.release_mbid)
               AND t.medium_no > 0 AND t.track_no > 0
               AND (rec.mbid = $1::text::uuid OR ($1 IS NULL AND $2 IS NOT NULL AND $5 IS NOT NULL))
               AND ($2 IS NULL OR (t.medium_no = $3 AND t.track_no = $4))
               AND ($5::text IS NULL OR EXISTS (SELECT FROM public.mb_recording_isrc i
                    WHERE i.recording_mbid = rec.mbid AND i.isrc = $5))
             LIMIT 2",
                &[
                    (recording, Type::TEXT),
                    (&release, Type::TEXT),
                    (&disc, Type::INT4),
                    (&track, Type::INT4),
                    (isrc, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| retry("fulfilment_mirror_unavailable"))?;
        let [row] = rows.as_slice() else {
            return Err(refuse("fulfilment_occurrence_unconfirmed"));
        };
        Ok(Tags {
            release: row.get(0),
            recording: row.get(1),
            disc: row.get(2),
            track: row.get(3),
            title: row.get(4),
            artist: row.get(5),
            album: row.get(6),
        })
    }

    async fn upload(
        &self,
        ticket: &str,
        tags: &Tags,
        verified: &VerifiedFile,
        plain: &[u8],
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
        let mut writer = self.writer.lock().await;
        // A fresh sealer on each attempt. A lost commit is reconciled via
        // status(ticket) before handing the same file off again.
        let attempt = format!(
            "{ticket}-{}",
            uuid_text(fresh_uuid().map_err(upload_error)?)
        );
        let created = create(
            &mut writer,
            auth,
            &scope,
            &request,
            &attempt,
            &self.root,
            reload,
        )
        .await
        .map_err(upload_error)?;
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
            let mut sealer = created.into_sealer();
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
            for chunk in plain.chunks(PLAIN_CHUNK_SIZE as usize) {
                let sealed = sealer.seal_chunk(chunk).map_err(|_| INGEST_UNAVAILABLE)?;
                if partition
                    .push(&sealed)
                    .map_err(|_| INGEST_UNAVAILABLE)?
                    .is_some()
                {
                    return Err(refuse("fulfilment_staging_fixture_required"));
                }
            }
            let part = partition
                .finish()
                .map_err(|_| INGEST_UNAVAILABLE)?
                .ok_or(INGEST_UNAVAILABLE)?;
            let (_, number, bytes, _) = part.request();
            let checksum = Sha256::digest(bytes).into();
            let cutoff = register(
                &mut writer,
                auth,
                &parts,
                &PartCommitment { number, checksum },
                &reload,
            )
            .await
            .map_err(|_| INGEST_UNAVAILABLE)?;
            let part = sender
                .put_part(
                    binding,
                    &intent.context,
                    &part,
                    &upload,
                    UNIX_EPOCH + Duration::from_secs(cutoff),
                )
                .await
                .map_err(|_| INGEST_UNAVAILABLE)?;
            let receipt = Receipt {
                part_number: number,
                etag: part.etag().to_owned(),
                ciphertext_sha256: checksum,
            };
            let intent = load_upload(&mut writer, auth, &scope, session, &reload)
                .await
                .map_err(|_| INGEST_UNAVAILABLE)?;
            let receipt = CompleteRequest::from_parts(scope.library, &request, vec![&receipt])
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
                    super::super::publication::publish(
                        tx,
                        ticket,
                        tags.track_row(),
                        prepared,
                        verified,
                        retain_until,
                    )
                    .await
                },
            )
            .await
            .map_err(|error| match error {
                CompletionError::Upload(error) => upload_error(error),
                _ => refuse("fulfilment_invalid_flac"),
            })
        }
        .await;
        if result.is_err() {
            // Terminal completed sessions are fenced by the normal lifecycle.
            let _ = abort(&mut writer, auth, &parts, reload).await;
        }
        result
    }
}

impl IngestSink for ProgrammaticSink<'_> {
    async fn ingest<B: Stream<Item = Result<Vec<u8>, ()>>>(
        &self,
        ticket: &str,
        file: SinkFile<'_>,
        verified: &VerifiedFile,
        body: B,
    ) -> Result<(), HandoffError> {
        const TONE_BYTES: usize = 177_175;
        if verified.sha256 != STAGING_TONE_SHA256 || verified.bytes != TONE_BYTES as u64 {
            return Err(refuse("fulfilment_staging_fixture_required"));
        }
        let tags = self.tags(file).await?;
        let mut plain = Vec::with_capacity(TONE_BYTES);
        let mut body = std::pin::pin!(body);
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|_| retry("fulfilment_download_changed"))?;
            if chunk.len() > TONE_BYTES - plain.len() {
                return Err(refuse("file_size_mismatch"));
            }
            plain.extend_from_slice(&chunk);
        }
        if plain.len() != TONE_BYTES {
            return Err(retry("fulfilment_download_changed"));
        }
        self.upload(ticket, &tags, verified, &plain).await
    }

    async fn status(&self, ticket: &str) -> Result<Option<IngestStatus>, HandoffError> {
        let writer = self.writer.lock().await;
        let scope = self.runtime.scope();
        super::super::publication::published(
            &writer,
            ticket,
            &self.owner,
            scope.environment,
            scope.library,
        )
        .await
        .map(|found| found.then_some(IngestStatus::Playable))
        .map_err(upload_error)
    }
}

fn upload_error(error: UploadError) -> HandoffError {
    match error {
        UploadError::Refused => refuse("fulfilment_ingest_refused"),
        UploadError::Unconfirmed => INGEST_UNAVAILABLE,
    }
}
