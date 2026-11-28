//! Durable ciphertext checksum registration before issuing an S3 capability.

use nntune_ingest::multipart::{session_upload::begin, PART_BYTES};
use tokio_postgres::{types::Type, Client};

use crate::{
    handlers::StoreError,
    ingest_session_auth::{authorize, Action, Job},
    ingest_session_caller::{Authorization, CurrentAuthorization, AUTHORITY_TIMEOUT_MS},
    native_rest::CredentialError,
    storage_digest_read::uuid_text,
    worker_entry::{now_millis, with_deadline},
};

#[derive(Debug, PartialEq, Eq)]
pub enum PartError {
    Authority(CredentialError),
    NotFound,
    Refused,
    Conflict,
    Unconfirmed,
}

pub struct PartScope {
    pub environment: [u8; 16],
    pub library: [u8; 16],
    pub session: [u8; 16],
}

pub struct PartCommitment {
    pub number: u32,
    pub checksum: [u8; 32],
}

/// Lock a current owned session and bind this part to its first checksum.
/// Return the fresh cutoff only after commit. The caller also needs a
/// confirmed durable S3 target, and cannot issue a URL on an uncertain commit.
pub async fn register(
    writer: &mut Client,
    auth: Authorization<'_>,
    scope: &PartScope,
    part: &PartCommitment,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<u64, PartError> {
    use PartError::{Conflict, NotFound, Refused, Unconfirmed};
    let (environment, library, session) = (
        uuid_text(scope.environment),
        uuid_text(scope.library),
        uuid_text(scope.session),
    );
    let owner = &auth.record.user_id;
    let job = Job {
        id: &session,
        owner_id: owner,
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
            Some((&session, &job)),
        )
        .map_err(PartError::Authority)
    };
    check(auth)?;
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    let row = tx
        .query_typed_opt(
            include_str!("ingest_session_part_lock.sql"),
            &[
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&owner, Type::TEXT),
                (&session, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .ok_or(NotFound)?;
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
    if !row.try_get::<_, bool>(1).map_err(|_| Unconfirmed)? {
        return Err(Conflict);
    }
    let length = u64::try_from(row.try_get::<_, i64>(0).map_err(|_| Unconfirmed)?)
        .map_err(|_| Unconfirmed)?;
    if !(1..=length.div_ceil(PART_BYTES as u64)).contains(&u64::from(part.number)) {
        return Err(Refused);
    }
    let number = i32::try_from(part.number).map_err(|_| Refused)?;
    let insert = tx.execute_typed(
        "INSERT INTO public.ingest_session_part_checksums (session_id, part_number, ciphertext_sha256)
         VALUES ($1::text::uuid, $2, $3) ON CONFLICT DO NOTHING",
        &[(&session, Type::TEXT), (&number, Type::INT4), (&part.checksum.as_slice(), Type::BYTEA)],
    ).await.map_err(|_| Unconfirmed)?;
    if insert == 0 {
        let same = tx
            .query_typed_one(
                "SELECT ciphertext_sha256 = $3 FROM public.ingest_session_part_checksums
             WHERE session_id = $1::text::uuid AND part_number = $2",
                &[
                    (&session, Type::TEXT),
                    (&number, Type::INT4),
                    (&part.checksum.as_slice(), Type::BYTEA),
                ],
            )
            .await
            .map_err(|_| Unconfirmed)?
            .try_get::<_, bool>(0)
            .map_err(|_| Unconfirmed)?;
        if !same {
            return Err(Conflict);
        }
    }
    let auth_until = i64::try_from(current.record.expires_at).map_err(|_| Refused)?;
    let expiry = tx
        .query_typed_opt(
            include_str!("ingest_session_part_progress.sql"),
            &[
                (&session, Type::TEXT),
                (&(insert == 1), Type::BOOL),
                (&auth_until, Type::INT8),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .ok_or(Conflict)?
        .try_get::<_, i64>(0)
        .map_err(|_| Unconfirmed)?;
    let expiry = u64::try_from(expiry).map_err(|_| Unconfirmed)?;
    check(current)?;
    tx.commit().await.map_err(|_| Unconfirmed)?;
    Ok(expiry)
}

pub async fn confirm_delivery(
    writer: &mut Client,
    auth: Authorization<'_>,
    scope: &PartScope,
    part: &PartCommitment,
    expires_at: u64,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<(), PartError> {
    let cutoff = register(writer, auth, scope, part, reload).await?;
    if expires_at > cutoff || expires_at <= now_millis() / 1000 {
        return Err(PartError::Conflict);
    }
    Ok(())
}
