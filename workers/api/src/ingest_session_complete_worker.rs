use std::time::{Duration, UNIX_EPOCH};

use nntune_core::{
    digest_enrollment::OriginManifest,
    digest_range::RangeError,
    digest_readback::{BodyReadbackError, EnrolledEnvelope, EnrolledReadbackError, ReadbackError},
    media::Header,
};
use nntune_ingest::{
    digest_candidate_store::CandidateIntent,
    multipart::{
        readback_inventory::{CompletedReadbackInventory, VerifiedCompletedReadback},
        resume_checkpoint::ResumeBinding,
        s3_completion::{ProgrammaticPartReceipt, S3CompletionSender},
        session_outcome::CompletionScope,
        session_upload::begin,
        sidecar::SidecarPut,
        Plan,
    },
};
use tokio_postgres::{types::Type, Client, Transaction};

use crate::{
    handlers::StoreError,
    ingest_session_auth::Job,
    ingest_session_caller::{
        Authorization, CurrentAuthorization, OpenedUpload, PreparedUpload, UploadError,
    },
    ingest_session_complete::{self, claim, prior_claim, CompleteRequest, CompletionClaim},
    ingest_session_request::Request,
    ingest_session_upload::UploadIntent,
    storage_digest_read::uuid_text,
};

pub struct CompleteStorage<'a> {
    pub sender: &'a S3CompletionSender,
    pub root: &'a [u8; 32],
    pub bucket: &'a str,
    pub retain_until: i64,
}

#[derive(Debug, PartialEq, Eq)]
pub enum CompletionError {
    Upload(UploadError),
    Publish(UploadError),
    InvalidMedia,
    Authentication,
}
use CompletionError::{Authentication, InvalidMedia, Publish, Upload};
use UploadError::{Refused, Unconfirmed};

impl From<UploadError> for CompletionError {
    fn from(error: UploadError) -> Self {
        Self::Upload(error)
    }
}

pub async fn complete_active(
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    request: &Request<'_>,
    receipts: &CompleteRequest<'_>,
    storage: &CompleteStorage<'_>,
    reload: impl AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<(), CompletionError> {
    complete_and_publish(
        writer,
        auth,
        intent,
        request,
        receipts,
        storage,
        reload,
        async |_, _, _| Ok(()),
    )
    .await
}

#[allow(
    clippy::too_many_arguments,
    reason = "worker completion entrypoint accepts explicit DB, auth, receipt, storage and publish callbacks"
)]
pub(crate) async fn complete_and_publish(
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    request: &Request<'_>,
    receipts: &CompleteRequest<'_>,
    storage: &CompleteStorage<'_>,
    reload: impl AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
    publish: impl AsyncFnOnce(
        &mut Transaction<'_>,
        &PreparedUpload<'_>,
        &VerifiedCompletedReadback<'_, '_>,
    ) -> Result<(), UploadError>,
) -> Result<(), CompletionError> {
    if !intent.provider_open || !receipts.matches(intent) {
        return Err(Upload(Refused));
    }
    let scope = intent.completion_scope();
    let [_, identities @ ..] = intent.context.identities;
    let [environment, library, object, generation, _] = identities.map(uuid_text);
    let key = format!("media/{object}/{generation}");
    let until = UNIX_EPOCH
        .checked_add(Duration::from_secs(intent.expires_at))
        .ok_or(Refused)?;
    let sender = storage.sender;
    let upload = sender
        .open_upload(writer, &scope, &intent.lease, &intent.context, &key, until)
        .await
        .map_err(|_| Unconfirmed)?;
    let until = upload.usable_until();
    let sums: Vec<_> = receipts
        .receipts
        .iter()
        .map(|receipt| receipt.ciphertext_sha256)
        .collect();
    let (claim, completion) = match prior_claim(writer, auth, intent, receipts, &reload).await? {
        Some(claim) => (claim, None),
        None => {
            let header = Header::from_bytes(&intent.context.header);
            let plan = Plan::new(upload.target(), header, intent.context.plaintext_len)
                .map_err(|_| Refused)?;
            let binding = ResumeBinding {
                plan,
                configuration: identities[4],
                environment: &environment,
                library: &library,
                object: &object,
                generation: &generation,
                session: scope.session,
                envelope_scheme: 2,
            };
            let observed: Vec<_> = receipts
                .receipts
                .iter()
                .map(|receipt| ProgrammaticPartReceipt {
                    etag: &receipt.etag,
                    checksum: receipt.ciphertext_sha256,
                })
                .collect();
            let prepared = sender
                .confirm_programmatic_parts(&upload, &intent.context, binding, &observed)
                .await
                .map_err(|_| Unconfirmed)?;
            let claim = claim(writer, auth, intent, receipts, &reload).await?;
            let completion = claim.first.then_some(prepared);
            (claim, completion)
        }
    };
    let completed = match completion {
        Some(completion) => sender.complete(&upload, completion).await,
        None => sender.recover_programmatic_completion(&upload, &sums).await,
    }
    .map_err(|_| Unconfirmed)?;
    sender
        .confirm_head(&completed, &intent.context, until)
        .await
        .map_err(|_| Unconfirmed)?;
    ingest_session_complete::reserve_verification(writer, auth, intent, &claim, receipts, &reload)
        .await?;
    let result = async {
        let envelope = || EnrolledEnvelope {
            authorized_root: storage.root,
            context: &intent.context,
            trusted_record: &intent.record,
            retained_record: &intent.record,
        };
        let origin = sender
            .enroll_programmatic(
                &completed,
                envelope(),
                claim.map_id,
                &intent.plaintext_sha256,
                &sums,
                until,
            )
            .await
            .map_err(readback_error)?;
        if ingest_session_complete::already_stored(writer, intent).await? {
            return Err(Publish(Refused));
        }
        let candidate = store_candidate(
            writer,
            auth,
            intent,
            &origin.manifest,
            &claim,
            receipts,
            &reload,
        )
        .await
        .map_err(|_| Unconfirmed)?;
        let mut sidecars = Vec::with_capacity(origin.pages.len());
        for (index, page) in origin.pages.iter().enumerate() {
            let put = SidecarPut::new(
                storage.bucket,
                &intent.context,
                &origin.manifest,
                claim.map_id,
                index as u32,
                page,
            )
            .map_err(|_| Unconfirmed)?;
            sidecars.push(
                sender
                    .put_sidecar(put, until)
                    .await
                    .map_err(|_| Unconfirmed)?,
            );
        }
        let inventory = CompletedReadbackInventory::assemble(
            storage.bucket,
            identities[4],
            &intent.context,
            claim.map_id,
            &origin.manifest,
            &completed,
            &sidecars,
        )
        .map_err(|_| Unconfirmed)?;
        let verified = sender
            .verify_readback(&inventory, envelope(), until)
            .await
            .map_err(readback_error)?;
        let job = Job {
            id: scope.session,
            owner_id: scope.principal,
            environment: &environment,
            library_id: &library,
        };
        let prepared = PreparedUpload {
            scope,
            job: &job,
            request,
            context: &intent.context,
            intent: &candidate,
        };
        let opened = OpenedUpload::from_programmatic(prepared, intent.lease.clone(), upload);
        opened
            .commit_programmatic(
                writer,
                auth,
                &verified,
                storage.retain_until,
                async |id: &str, _: &CompletionScope<'_>| reload(id).await,
                async |tx: &mut Transaction<'_>, prepared: &PreparedUpload<'_>| {
                    publish(tx, prepared, &verified).await
                },
            )
            .await
            .map_err(Publish)?;
        Ok(())
    }
    .await;
    ingest_session_complete::settle_verification(
        writer,
        intent,
        &claim,
        receipts,
        result == Err(InvalidMedia),
        result == Err(Authentication),
    )
    .await?;
    result
}

fn readback_error(error: EnrolledReadbackError) -> CompletionError {
    use BodyReadbackError::Content;
    use EnrolledReadbackError::Body;
    match error {
        EnrolledReadbackError::Authentication
        | Body(Content(ReadbackError::Frame(RangeError::Authentication))) => Authentication,
        Body(Content(
            ReadbackError::MediaValidation
            | ReadbackError::PlaintextDigest
            | ReadbackError::Frame(RangeError::Header),
        )) => InvalidMedia,
        _ => Upload(Unconfirmed),
    }
}

async fn store_candidate(
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    manifest: &OriginManifest,
    claim: &CompletionClaim,
    request: &CompleteRequest<'_>,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<CandidateIntent, UploadError> {
    let map_id = claim.map_id;
    let [_, identities @ ..] = intent.context.identities;
    let [environment, library, object, _, _] = identities.map(uuid_text);
    let hashes: Vec<Vec<u8>> = manifest
        .candidate_page_hashes(
            &identities,
            intent.context.plaintext_len,
            &map_id,
            &intent.context.header,
        )
        .ok_or(Refused)?
        .iter()
        .map(|hash| hash.to_vec())
        .collect();
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    let expiry = ingest_session_complete::lock_authorized(&tx, auth, intent, reload).await?;
    // A validation interrupted after this point resumes with the candidate it already stored,
    // and only when this readback proves the same pages.
    let stored: Option<Vec<Vec<u8>>> = tx
        .query_typed_one(
            "SELECT CASE WHEN EXISTS (SELECT FROM public.storage_digest_map_intents
                                      WHERE map_id = $1::text::uuid AND object_id = $2::text::uuid)
                 THEN ARRAY(SELECT expected_hash FROM public.storage_digest_map_page_intents
                            WHERE map_id = $1::text::uuid ORDER BY page_index) END",
            &[(&uuid_text(map_id), Type::TEXT), (&object, Type::TEXT)],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .try_get(0)
        .map_err(|_| Unconfirmed)?;
    match &stored {
        None => ingest_session_complete::mark_validation(&tx, intent, claim, request).await?,
        Some(stored) if *stored == hashes => {}
        Some(_) => return Err(Refused),
    }
    let generation = tx
        .query_typed_one(
            "SELECT COALESCE(public.reserve_storage_digest($1::text::uuid, 3600),
                 (SELECT generation FROM public.storage_digest_reservations
                  WHERE object_id = $1::text::uuid AND expires_at > clock_timestamp()))",
            &[(&object, Type::TEXT)],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .try_get::<_, Option<i64>>(0)
        .map_err(|_| Unconfirmed)?
        .ok_or(Refused)?;
    if stored.is_none() {
        tx.query_typed_one(
            "SELECT public.store_storage_digest_candidate(
                 $1::text::uuid, $2::text::uuid, $3::text::uuid, $4::text::uuid, $5, $6)::text",
            &[
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&object, Type::TEXT),
                (&uuid_text(map_id), Type::TEXT),
                (&generation, Type::INT8),
                (&hashes, Type::BYTEA_ARRAY),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    }
    ingest_session_complete::commit(tx, &intent.session, expiry).await?;
    Ok(CandidateIntent {
        identities,
        plaintext_len: intent.context.plaintext_len,
        map_id,
        header: intent.context.header,
        reservation_generation: generation,
    })
}
