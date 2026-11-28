//! Recover a committed programmatic upload intent and its scoped write lease.

use nntune_core::media_envelope::{matches_scheme2, EnvelopeContext};
use nntune_ingest::multipart::{session_outcome::CompletionScope, session_upload::begin};
use tokio_postgres::{types::Type, Client};

use crate::{
    handlers::StoreError,
    ingest_session_auth::{authorize, Action, Job},
    ingest_session_caller::{
        acquire, fresh_uuid, Authorization, CurrentAuthorization, UploadError, AUTHORITY_TIMEOUT_MS,
    },
    ingest_session_key::CreateScope,
    ingest_session_part::PartError,
    native_rest::CredentialError,
    storage_digest_read::{uuid_text, ReadUuid},
    worker_entry::{now_millis, with_deadline},
};
use UploadError::Unconfirmed;

impl From<UploadError> for PartError {
    fn from(error: UploadError) -> Self {
        match error {
            UploadError::Refused => Self::Conflict,
            UploadError::Unconfirmed => Self::Unconfirmed,
        }
    }
}

/// Exact durable inputs. The provider ID is recovered separately through the
/// handoff and only the holder of the current scoped authority may use these.
pub struct UploadIntent {
    pub context: EnvelopeContext,
    pub record: [u8; 230],
    pub plaintext_sha256: [u8; 32],
    pub lease: String,
    pub expires_at: u64,
    pub provider_open: bool,
    pub session: String,
    principal: String,
    fingerprint: [u8; 32],
}

impl UploadIntent {
    pub fn completion_scope(&self) -> CompletionScope<'_> {
        let [_, environment, library, _, seal, _] = self.context.identities;
        CompletionScope {
            environment,
            library,
            principal: &self.principal,
            session: &self.session,
            fingerprint: &self.fingerprint,
            seal,
            revision: 0,
            offset: 0,
        }
    }
}

pub async fn load_upload(
    writer: &mut Client,
    auth: Authorization<'_>,
    scope: &CreateScope,
    session: [u8; 16],
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<UploadIntent, PartError> {
    let environment = uuid_text(scope.environment);
    let library = uuid_text(scope.library);
    let session_id = uuid_text(session);
    let principal = &auth.record.user_id;
    let job = Job {
        id: &session_id,
        owner_id: principal,
        environment: &environment,
        library_id: &library,
    };
    let check = |auth: Authorization<'_>| {
        authorize(
            (Some(auth.record), Some(auth.bearer)),
            auth.peppers,
            now_millis() / 1000,
            Some(auth.grant),
            (&environment, &library),
            Action::Upload,
            Some((&session_id, &job)),
        )
        .map_err(PartError::Authority)
    };
    check(auth)?;
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    let row = tx
        .query_typed_opt(
            include_str!("ingest_session_upload_lock.sql"),
            &[
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&principal, Type::TEXT),
                (&session_id, Type::TEXT),
                (&uuid_text(scope.root_version), Type::TEXT),
                (&uuid_text(scope.configuration), Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .ok_or(PartError::Conflict)?;
    let current = with_deadline(reload(&auth.record.id), AUTHORITY_TIMEOUT_MS, StoreError)
        .await
        .map_err(|_| Unconfirmed)?
        .filter(|state| state.record.id == auth.record.id)
        .ok_or(PartError::Authority(CredentialError::Unauthenticated))?;
    let current = Authorization {
        record: &current.record,
        grant: &current.grant,
        ..auth
    };
    check(current)?;
    let ReadUuid(generation) = row.try_get(2).map_err(|_| Unconfirmed)?;
    let context = EnvelopeContext {
        identities: [
            scope.root_version,
            scope.environment,
            scope.library,
            session,
            generation,
            scope.configuration,
        ],
        plaintext_len: u64::try_from(row.try_get::<_, i64>(3).map_err(|_| Unconfirmed)?)
            .map_err(|_| Unconfirmed)?,
        header: bytes(&row, 4)?,
    };
    let record = bytes(&row, 5)?;
    if !matches_scheme2(&record, &context) {
        return Err(PartError::Unconfirmed);
    }
    let persisted: Option<ReadUuid> = row.try_get(1).map_err(|_| Unconfirmed)?;
    let lease = match &persisted {
        Some(ReadUuid(bytes)) => uuid_text(*bytes),
        None => uuid_text(fresh_uuid()?),
    };
    let expires_at = u64::try_from(row.try_get::<_, i64>(7).map_err(|_| Unconfirmed)?)
        .map_err(|_| Unconfirmed)?
        .min(current.record.expires_at);
    let intent = UploadIntent {
        context,
        record,
        plaintext_sha256: bytes(&row, 6)?,
        lease,
        expires_at,
        provider_open: row.try_get(8).map_err(|_| Unconfirmed)?,
        session: session_id.clone(),
        principal: auth.record.user_id.clone(),
        fingerprint: bytes(&row, 0)?,
    };
    if persisted.is_none() {
        acquire(&tx, &intent.completion_scope(), &intent.lease).await?;
    }
    check(current)?;
    if now_millis() / 1000 >= expires_at {
        return Err(PartError::Conflict);
    }
    tx.commit().await.map_err(|_| Unconfirmed)?;
    Ok(intent)
}

fn bytes<const N: usize>(row: &tokio_postgres::Row, index: usize) -> Result<[u8; N], UploadError> {
    row.try_get::<_, &[u8]>(index)
        .map_err(|_| Unconfirmed)?
        .try_into()
        .map_err(|_| Unconfirmed)
}
