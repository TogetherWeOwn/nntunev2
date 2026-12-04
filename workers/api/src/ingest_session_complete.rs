//! Durable, scoped admission for provider completion and media validation.

use nntune_core::digest_geometry::{DigestGeometry, CIPHERTEXT_PART_BYTES};
use nntune_ingest::multipart::session_upload::begin;
use sha2::{Digest, Sha256};
use tokio_postgres::{types::Type, Client, Transaction};

use crate::{
    handlers::StoreError,
    ingest_session_auth::{Action, Job},
    ingest_session_caller::{
        authorize_scope, fresh_uuid, Authorization, CurrentAuthorization, UploadError,
        AUTHORITY_TIMEOUT_MS,
    },
    ingest_session_http::{Complete, Receipt},
    ingest_session_upload::UploadIntent,
    storage_digest_read::{uuid_text, ReadUuid},
    worker_entry::with_deadline,
};
use UploadError::{Refused, Unconfirmed};

/// The request must reproduce the source and receipt order reserved by the
/// session. The request hash also pins each opaque provider ETag.
pub struct CompleteRequest<'a> {
    library: [u8; 16],
    fingerprint: [u8; 32],
    hash: [u8; 32],
    pub receipts: Vec<&'a Receipt>,
}

impl<'a> CompleteRequest<'a> {
    pub fn new(body: &'a Complete) -> Result<Self, UploadError> {
        let request = body.source.request().map_err(|_| Refused)?;
        let geometry = DigestGeometry::new(request.file_bytes).ok_or(Refused)?;
        let count = geometry.sealed_len().div_ceil(CIPHERTEXT_PART_BYTES) as u32;
        let receipts: Vec<_> = body.receipts(count).map_err(|_| Refused)?.collect();
        Self::from_parts(body.source.library_id, &request, receipts)
    }

    pub(crate) fn from_parts(
        library: [u8; 16],
        request: &crate::ingest_session_request::Request<'_>,
        receipts: Vec<&'a Receipt>,
    ) -> Result<Self, UploadError> {
        let fingerprint = *request.fingerprint().map_err(|_| Refused)?.bytes();
        let mut hash = Sha256::new();
        hash.update(b"programmatic-ingest-complete-v1\0");
        hash.update(library);
        hash.update(fingerprint);
        for part in &receipts {
            hash.update(part.part_number.to_be_bytes());
            hash.update(part.ciphertext_sha256);
            hash.update([part.etag.len() as u8]);
            hash.update(part.etag.as_bytes());
        }
        Ok(Self {
            library,
            fingerprint,
            hash: hash.finalize().into(),
            receipts,
        })
    }

    pub fn matches(&self, intent: &UploadIntent) -> bool {
        let scope = intent.completion_scope();
        scope.library == self.library && scope.fingerprint == &self.fingerprint
    }

    /// A terminal replay checks the complete request identity without
    /// recovering a provider lease or returning inventory pins.
    #[cfg(target_arch = "wasm32")]
    pub(crate) async fn verify_completed(
        &self,
        reader: &Client,
        auth: Authorization<'_>,
        target: &crate::ingest_session_part::PartScope,
    ) -> Result<(), UploadError> {
        use nntune_ingest::multipart::session_outcome::CompletionScope;
        if self.library != target.library {
            return Err(Refused);
        }
        let (env, library, session) = (
            uuid_text(target.environment),
            uuid_text(target.library),
            uuid_text(target.session),
        );
        let scope = CompletionScope {
            environment: target.environment,
            library: target.library,
            principal: &auth.record.user_id,
            session: &session,
            fingerprint: &self.fingerprint,
            seal: [0; 16],
            revision: 0,
            offset: 0,
        };
        let job = Job {
            id: &session,
            owner_id: scope.principal,
            environment: &env,
            library_id: &library,
        };
        authorize_scope(auth, &scope, &job, Action::Upload)?;
        with_deadline(
            async {
                reader
                    .query_typed_opt(
                        "SELECT 1 FROM public.ingest_session_reservations s
                 JOIN public.storage_library_namespaces n ON n.id = s.library_id
                 JOIN public.ingest_session_completion_claims c ON c.session_id = s.id
                 WHERE n.environment_id = $1::text::uuid AND s.library_id = $2::text::uuid
                   AND s.id = $3::text::uuid AND s.principal_id = $4 AND s.fingerprint = $5
                   AND c.request_sha256 = $6 AND c.map_id = s.completed_map_id
                   AND s.terminal_reason = 'completed'",
                        &[
                            (&env, Type::TEXT),
                            (&library, Type::TEXT),
                            (&session, Type::TEXT),
                            (&scope.principal, Type::TEXT),
                            (&self.fingerprint.as_slice(), Type::BYTEA),
                            (&self.hash.as_slice(), Type::BYTEA),
                        ],
                    )
                    .await
                    .map_err(|_| Unconfirmed)?
                    .ok_or(Refused)
            },
            AUTHORITY_TIMEOUT_MS,
            Unconfirmed,
        )
        .await?;
        authorize_scope(auth, &scope, &job, Action::Upload).map(|_| ())
    }
}

pub struct CompletionClaim {
    pub map_id: [u8; 16],
    /// A recovered claim permits read-only reconciliation of the provider
    /// outcome. It never permits another CompleteMultipartUpload request.
    pub first: bool,
}

/// A matching prior claim skips ListParts and permits only reconciliation.
pub async fn prior_claim(
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    request: &CompleteRequest<'_>,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<Option<CompletionClaim>, UploadError> {
    if !request.matches(intent) {
        return Err(Refused);
    }
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    let expiry = lock_authorized(&tx, auth, intent, reload).await?;
    let prior = tx
        .query_typed_opt(
            "SELECT map_id, request_sha256 = $2 FROM public.ingest_session_completion_claims
         WHERE session_id = $1::text::uuid",
            &[
                (&intent.session, Type::TEXT),
                (&request.hash.as_slice(), Type::BYTEA),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    let prior = prior
        .map(|row| {
            if !row.try_get::<_, bool>(1).map_err(|_| Unconfirmed)? {
                return Err(Refused);
            }
            let ReadUuid(map_id) = row.try_get(0).map_err(|_| Unconfirmed)?;
            Ok(CompletionClaim {
                map_id,
                first: false,
            })
        })
        .transpose()?;
    commit(tx, &intent.session, expiry).await?;
    Ok(prior)
}

/// Commit the first exact request before the one-time provider submission.
/// A replay must continue by checking the object with the original marker.
pub async fn claim(
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    request: &CompleteRequest<'_>,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<CompletionClaim, UploadError> {
    if !request.matches(intent) {
        return Err(Refused);
    }
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    let expiry = lock_authorized(&tx, auth, intent, reload).await?;
    let rows = tx
        .query_typed(
            "SELECT part_number, ciphertext_sha256 FROM public.ingest_session_part_checksums
         WHERE session_id = $1::text::uuid ORDER BY part_number LIMIT 1640",
            &[(&intent.session, Type::TEXT)],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    if rows.len() != request.receipts.len() {
        return Err(Refused);
    }
    for (row, receipt) in rows.iter().zip(&request.receipts) {
        if row.try_get::<_, i32>(0).map_err(|_| Unconfirmed)? != receipt.part_number as i32
            || row.try_get::<_, &[u8]>(1).map_err(|_| Unconfirmed)? != receipt.ciphertext_sha256
        {
            return Err(Refused);
        }
    }
    let id = fresh_uuid()?;
    let first = tx.execute_typed(
        "INSERT INTO public.ingest_session_completion_claims (session_id, request_sha256, map_id)
         VALUES ($1::text::uuid, $2, $3::text::uuid) ON CONFLICT (session_id) DO NOTHING",
        &[(&intent.session, Type::TEXT), (&request.hash.as_slice(), Type::BYTEA), (&uuid_text(id), Type::TEXT)],
    ).await.map_err(|_| Unconfirmed)? == 1;
    let ReadUuid(map_id) = tx
        .query_typed_opt(
            "SELECT map_id FROM public.ingest_session_completion_claims
         WHERE session_id = $1::text::uuid AND request_sha256 = $2",
            &[
                (&intent.session, Type::TEXT),
                (&request.hash.as_slice(), Type::BYTEA),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .ok_or(Refused)?
        .try_get(0)
        .map_err(|_| Unconfirmed)?;
    commit(tx, &intent.session, expiry).await?;
    Ok(CompletionClaim { map_id, first })
}

/// A validated version can be enrolled once. If interrupted after this fence,
/// the caller reconciles or aborts rather than rewriting unconfirmed sidecars.
pub async fn start_validation(
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    claim: &CompletionClaim,
    request: &CompleteRequest<'_>,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<(), UploadError> {
    if !request.matches(intent) {
        return Err(Refused);
    }
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    let expiry = lock_authorized(&tx, auth, intent, reload).await?;
    mark_validation(&tx, intent, claim, request).await?;
    commit(tx, &intent.session, expiry).await
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn reserve_verification(
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    claim: &CompletionClaim,
    request: &CompleteRequest<'_>,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<(), UploadError> {
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    let expiry = lock_authorized(&tx, auth, intent, reload).await?;
    if tx
        .execute_typed(
            "UPDATE public.ingest_session_completion_claims SET verification_state = 'reserved'
         WHERE session_id = $1::text::uuid AND request_sha256 = $2 AND map_id = $3::text::uuid
           AND verification_state = 'available' AND NOT validation_started",
            &[
                (&intent.session, Type::TEXT),
                (&request.hash.as_slice(), Type::BYTEA),
                (&uuid_text(claim.map_id), Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?
        != 1
    {
        return Err(Refused);
    }
    // A lost acknowledgement leaves the reservation occupied. Only the
    // request that confirmed this commit may open the envelope or media.
    commit(tx, &intent.session, expiry).await
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn settle_verification(
    writer: &Client,
    intent: &UploadIntent,
    claim: &CompletionClaim,
    request: &CompleteRequest<'_>,
    invalid_media: bool,
    authentication_failed: bool,
) -> Result<(), UploadError> {
    // Settle the already authorized claim, even when its credential was
    // revoked during readback. This statement can only retire that session.
    let settled: bool = writer
        .query_typed_one(
            include_str!("ingest_session_verification_settle.sql"),
            &[
                (&intent.session, Type::TEXT),
                (&request.hash.as_slice(), Type::BYTEA),
                (&uuid_text(claim.map_id), Type::TEXT),
                (&invalid_media, Type::BOOL),
                (&authentication_failed, Type::BOOL),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .try_get(0)
        .map_err(|_| Unconfirmed)?;
    if settled {
        Ok(())
    } else {
        Err(Unconfirmed)
    }
}

/// Use the caller's locked transaction so digest contention leaves this
/// sidecar-write fence available for a later, read-only recovery attempt.
pub(crate) async fn mark_validation(
    tx: &Transaction<'_>,
    intent: &UploadIntent,
    claim: &CompletionClaim,
    request: &CompleteRequest<'_>,
) -> Result<(), UploadError> {
    if tx
        .execute_typed(
            "UPDATE public.ingest_session_completion_claims SET validation_started = true
         WHERE session_id = $1::text::uuid AND request_sha256 = $2 AND map_id = $3::text::uuid
           AND NOT validation_started",
            &[
                (&intent.session, Type::TEXT),
                (&request.hash.as_slice(), Type::BYTEA),
                (&uuid_text(claim.map_id), Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?
        != 1
    {
        return Err(Unconfirmed);
    }
    Ok(())
}

pub(crate) async fn lock_authorized(
    tx: &Transaction<'_>,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<i64, UploadError> {
    let scope = intent.completion_scope();
    let environment = uuid_text(scope.environment);
    let library = uuid_text(scope.library);
    let job = Job {
        id: scope.session,
        owner_id: scope.principal,
        environment: &environment,
        library_id: &library,
    };
    authorize_scope(auth, &scope, &job, Action::Upload)?;
    tx.query_typed_opt(
        include_str!("ingest_session_completion_lock.sql"),
        &[
            (&environment, Type::TEXT),
            (&library, Type::TEXT),
            (&scope.principal, Type::TEXT),
            (&scope.session, Type::TEXT),
            (&scope.fingerprint.as_slice(), Type::BYTEA),
            (&intent.lease, Type::TEXT),
            (&uuid_text(scope.seal), Type::TEXT),
        ],
    )
    .await
    .map_err(|_| Unconfirmed)?
    .ok_or(Refused)?;
    let current = with_deadline(reload(&auth.record.id), AUTHORITY_TIMEOUT_MS, StoreError)
        .await
        .map_err(|_| Unconfirmed)?
        .filter(|state| state.record.id == auth.record.id)
        .ok_or(Refused)?;
    authorize_scope(
        Authorization {
            record: &current.record,
            grant: &current.grant,
            ..auth
        },
        &scope,
        &job,
        Action::Upload,
    )
}

pub(crate) async fn commit(
    tx: Transaction<'_>,
    session: &str,
    expiry: i64,
) -> Result<(), UploadError> {
    tx.query_typed_opt(
        "SELECT 1 FROM public.ingest_session_reservations WHERE id = $1::text::uuid
         AND clock_timestamp() < LEAST(idle_deadline, absolute_deadline, to_timestamp($2::bigint::double precision))",
        &[(&session, Type::TEXT), (&expiry, Type::INT8)],
    ).await.map_err(|_| Unconfirmed)?.ok_or(Refused)?;
    tx.commit().await.map_err(|_| Unconfirmed)
}
