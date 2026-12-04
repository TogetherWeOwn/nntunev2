//! Off-route creation. The reservation winner wraps its fresh FileKey with
//! the Worker root and keeps the raw key in memory until the one-time response.

use nntune_core::{
    digest_geometry::DigestGeometry,
    media::FileKey,
    media_envelope::{wrap_session_file_key, EnvelopeContext},
    origin_sealer::OriginSealer,
};
use nntune_ingest::multipart::session_upload::begin;
use tokio_postgres::{types::Type, Client};

use crate::{
    handlers::StoreError,
    ingest_session_auth::{authorize, Action},
    ingest_session_caller::{
        fresh_uuid, Authorization, CurrentAuthorization, UploadError, AUTHORITY_TIMEOUT_MS,
    },
    ingest_session_request::{replay, Request},
    storage_digest_read::{uuid_text, ReadUuid},
    worker_entry::{now_millis, with_deadline},
};
use UploadError::{Refused, Unconfirmed};

/// Select the environment, provider configuration and root version from
/// trusted Worker configuration. The requested library must match the grant.
pub struct CreateScope {
    pub environment: [u8; 16],
    pub library: [u8; 16],
    pub configuration: [u8; 16],
    pub root_version: [u8; 16],
}

pub enum CreateResult {
    New(CreatedSession),
    Replay([u8; 16]),
}

/// A confirmed commit. Keep this value request-local and deliver the FileKey
/// once over authorized HTTPS. Replay can only return the session ID.
pub struct CreatedSession {
    pub context: EnvelopeContext,
    sealer: OriginSealer,
}

impl CreatedSession {
    pub fn into_file_key(self) -> FileKey {
        self.sealer.into_file_key()
    }

    #[cfg(target_arch = "wasm32")]
    pub(crate) fn into_sealer(self) -> OriginSealer {
        self.sealer
    }
}

pub async fn create(
    writer: &mut Client,
    auth: Authorization<'_>,
    scope: &CreateScope,
    request: &Request<'_>,
    idempotency_key: &str,
    worker_root: &[u8; 32],
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<CreateResult, UploadError> {
    let environment = uuid_text(scope.environment);
    let library = uuid_text(scope.library);
    let check_create = |auth: Authorization<'_>| {
        authorize(
            (Some(auth.record), Some(auth.bearer)),
            auth.peppers,
            now_millis() / 1000,
            Some(auth.grant),
            (&environment, &library),
            Action::Create,
            None,
        )
        .map_err(|_| Refused)
    };
    check_create(auth)?;
    let fingerprint = request.fingerprint().map_err(|_| Refused)?;
    replay(idempotency_key, &fingerprint, None).map_err(|_| Refused)?;
    let geometry = DigestGeometry::new(request.file_bytes).ok_or(Refused)?;
    let fresh = fresh_uuid()?;
    let object = uuid_text(fresh);
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    let reservation = tx
        .query_typed_opt(
            include_str!("ingest_session_reserve.sql"),
            &[
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&auth.record.user_id, Type::TEXT),
                (&idempotency_key, Type::TEXT),
                (&fingerprint.bytes().as_slice(), Type::BYTEA),
                (&object, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .ok_or(Refused)?;
    let ReadUuid(session) = reservation.try_get(0).map_err(|_| Unconfirmed)?;
    // The reservation may have waited on a competing create. Fetch current
    // authority using the separate, non-locking reader after the wait.
    let current = with_deadline(reload(&auth.record.id), AUTHORITY_TIMEOUT_MS, StoreError)
        .await
        .map_err(|_| Unconfirmed)?
        .filter(|current| {
            current.record.id == auth.record.id && current.record.user_id == auth.record.user_id
        })
        .ok_or(Refused)?;
    let current = Authorization {
        record: &current.record,
        grant: &current.grant,
        ..auth
    };
    check_create(current)?;
    if session != fresh {
        tx.commit().await.map_err(|_| Unconfirmed)?;
        return Ok(CreateResult::Replay(session));
    }

    // Programmatic sessions use their own reservation UUID as object identity.
    // Existing fixture reservations can never be mistaken for a new winner.
    let generation = fresh_uuid()?;
    let sealer = OriginSealer::new(request.file_bytes).map_err(|_| Unconfirmed)?;
    let context = EnvelopeContext {
        identities: [
            scope.root_version,
            scope.environment,
            scope.library,
            fresh,
            generation,
            scope.configuration,
        ],
        plaintext_len: request.file_bytes,
        header: sealer.header().to_bytes(),
    };
    let record =
        wrap_session_file_key(worker_root, &context, sealer.key()).map_err(|_| Unconfirmed)?;
    tx.execute_typed(
        "INSERT INTO public.storage_object_intents
            (object_id, generation_id, environment_id, library_id,
             provider_configuration_version_id, plaintext_bytes, envelope_bytes, header_tag)
         VALUES ($1::text::uuid, $2::text::uuid, $3::text::uuid, $4::text::uuid,
                 $5::text::uuid, $6, $7, $8)",
        &[
            (&object, Type::TEXT),
            (&uuid_text(generation), Type::TEXT),
            (&environment, Type::TEXT),
            (&library, Type::TEXT),
            (&uuid_text(scope.configuration), Type::TEXT),
            (&(geometry.plaintext_len() as i64), Type::INT8),
            (&(geometry.sealed_len() as i64), Type::INT8),
            (&context.header.as_slice(), Type::BYTEA),
        ],
    )
    .await
    .map_err(|_| Unconfirmed)?;
    tx.execute_typed(
        "INSERT INTO public.storage_object_envelope_intents (object_id, root_version_id, wrapped_record)
         VALUES ($1::text::uuid, $2::text::uuid, $3)",
        &[
            (&object, Type::TEXT),
            (&uuid_text(scope.root_version), Type::TEXT),
            (&record.as_slice(), Type::BYTEA),
        ],
    )
    .await
    .map_err(|_| Unconfirmed)?;
    // A claim is needed for enrolled verification and winner admission. Its
    // bytes only become eligible after independent authenticated readback.
    tx.execute_typed(
        "INSERT INTO public.storage_plaintext_digest_claim_intents
            (object_id, environment_id, library_id, plaintext_bytes, plaintext_sha256)
         VALUES ($1::text::uuid, $2::text::uuid, $3::text::uuid, $4, $5)",
        &[
            (&object, Type::TEXT),
            (&environment, Type::TEXT),
            (&library, Type::TEXT),
            (&(geometry.plaintext_len() as i64), Type::INT8),
            (&request.content_sha256.as_slice(), Type::BYTEA),
        ],
    )
    .await
    .map_err(|_| Unconfirmed)?;
    check_create(current)?;
    let auth_until = i64::try_from(current.record.expires_at).map_err(|_| Refused)?;
    tx.query_typed_opt(
        "SELECT 1 WHERE clock_timestamp() < to_timestamp($1::bigint::double precision)",
        &[(&auth_until, Type::INT8)],
    )
    .await
    .map_err(|_| Unconfirmed)?
    .ok_or(Refused)?;
    tx.commit().await.map_err(|_| Unconfirmed)?;
    Ok(CreateResult::New(CreatedSession { context, sealer }))
}
