use tokio_postgres::{types::Type, Client, Transaction};

use super::{Admission, StoreError};
use crate::private_listening::PrivateListening;

// Every playability reader requires `accepted_seq > 0`, so a negated sequence
// held a track published before staged imports out of sight until its whole
// release was in. New imports are staged instead and never held.
const RELEASE_SQL: &str = "UPDATE public.catalogue_s3_sources SET accepted_seq = -accepted_seq
     WHERE source_job_id = ANY($1::text[]) AND accepted_seq < 0
     RETURNING track_id::text, source_job_id";

/// Admit requesters and release held and staged tracks together, once.
/// A placement change returns None and rolls back visibility and admissions.
pub(crate) async fn release_held(
    writer: &mut Client,
    policy: Option<&PrivateListening>,
    owner: &str,
    tickets: &[String],
    publish: impl AsyncFnOnce(&mut Transaction<'_>) -> Result<bool, ()>,
) -> Result<Option<u64>, ()> {
    let mut tx = writer
        .build_transaction()
        .isolation_level(tokio_postgres::IsolationLevel::ReadCommitted)
        .start()
        .await
        .map_err(drop)?;
    let rows = tx
        .query_typed(RELEASE_SQL, &[(&tickets, Type::TEXT_ARRAY)])
        .await
        .map_err(drop)?;
    for row in &rows {
        let (track, ticket): (String, String) = (row.get(0), row.get(1));
        admit_requesters(&mut tx, policy, owner, (&track, &ticket)).await;
    }
    // A changed listing or a withdrawn original rolls back both visibility
    // and admissions, including changes made while this release was waiting.
    if !publish(&mut tx).await? {
        return Ok(None);
    }
    tx.commit().await.map_err(drop)?;
    Ok(Some(rows.len() as u64))
}

pub(super) async fn admit_requesters(
    tx: &mut Transaction<'_>,
    policy: Option<&PrivateListening>,
    owner: &str,
    (track, ticket): (&str, &str),
) -> u64 {
    let Some(policy) = policy.filter(|policy| policy.owner_user_id == owner) else {
        return 0;
    };
    let Ok(expires) = i64::try_from(policy.expires_at) else {
        return 0;
    };
    let Ok(savepoint) = tx.transaction().await else {
        return 0;
    };
    let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 5] = [
        (&track, Type::TEXT),
        (&owner, Type::TEXT),
        (&policy.invite_ids, Type::INT8_ARRAY),
        (&ticket, Type::TEXT),
        (&expires, Type::INT8),
    ];
    let sql = include_str!("service_admission.sql");
    match savepoint.execute_typed(sql, &params).await {
        Ok(admitted) if savepoint.commit().await.is_ok() => admitted,
        _ => 0,
    }
}

pub(crate) async fn admit_recording(
    writer: &Client,
    policy: Option<&PrivateListening>,
    owner: &str,
    (account, mbid): (&str, &str),
) -> Result<Admission, StoreError> {
    let Some(policy) = policy.filter(|policy| policy.owner_user_id == owner) else {
        return Ok(Admission::Unpublished);
    };
    let expires = i64::try_from(policy.expires_at).map_err(|_| StoreError)?;
    let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 5] = [
        (&mbid, Type::TEXT),
        (&account, Type::TEXT),
        (&policy.invite_ids, Type::INT8_ARRAY),
        (&owner, Type::TEXT),
        (&expires, Type::INT8),
    ];
    let row = writer
        .query_typed_one(include_str!("service_admission_recording.sql"), &params)
        .await
        .map_err(|_| StoreError)?;
    let count = |column: &str| row.try_get::<_, i64>(column).map_err(|_| StoreError);
    Ok(match (count("published")?, count("eligible")?) {
        (0, _) => Admission::Unpublished,
        (_, 0) => Admission::Unadmittable,
        _ => Admission::Admitted,
    })
}
