//! A track published for a request is admitted to the service accounts that
//! asked for it, the way the owner's invite admits a member's library.

use tokio_postgres::{types::Type, Client, Transaction};

use super::{Admission, StoreError};
use crate::private_listening::PrivateListening;

/// Admits `track` (published by `ticket`) to each service-account supporter
/// of an open request for its recording, under the cohort's invite that
/// account redeemed. Best effort inside a savepoint: a refusal or a missing
/// grant leaves the ingest itself untouched and the track unadmitted.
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

/// Admits every published track of `mbid` to `account` under the cohort's
/// invite the account redeemed. An account already holding it is `Admitted`.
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
