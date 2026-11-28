//! Scoped status and abort for programmatic reservations.

use std::time::{SystemTime, UNIX_EPOCH};

use nntune_ingest::multipart::session_upload::begin;
use serde::Serialize;
use tokio_postgres::{types::Type, Client, Row};

use crate::{
    handlers::StoreError,
    ingest_session_auth::{authorize, Action, Job},
    ingest_session_caller::{Authorization, CurrentAuthorization, AUTHORITY_TIMEOUT_MS},
    ingest_session_part::PartScope,
    storage_digest_read::uuid_text,
    worker_entry::{now_millis, with_deadline},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Active,
    Aborted,
    Expired,
    Completed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Status {
    pub state: State,
    pub expires_at: u64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LifecycleError {
    Forbidden,
    Missing,
    Conflict,
    Unconfirmed,
}

use LifecycleError::{Conflict, Forbidden, Missing, Unconfirmed};

struct Scoped<'a> {
    environment: String,
    library: String,
    session: String,
    owner: &'a str,
}

impl<'a> Scoped<'a> {
    fn new(scope: &PartScope, owner: &'a str) -> Self {
        Self {
            environment: uuid_text(scope.environment),
            library: uuid_text(scope.library),
            session: uuid_text(scope.session),
            owner,
        }
    }

    fn authorize(&self, auth: Authorization<'_>, action: Action) -> Result<(), LifecycleError> {
        let job = Job {
            id: &self.session,
            owner_id: self.owner,
            environment: &self.environment,
            library_id: &self.library,
        };
        authorize(
            (Some(auth.record), Some(auth.bearer)),
            auth.peppers,
            now_millis() / 1000,
            Some(auth.grant),
            (&self.environment, &self.library),
            action,
            Some((&self.session, &job)),
        )
        .map_err(|_| Forbidden)
    }

    async fn status(&self, client: &Client) -> Result<Status, LifecycleError> {
        let row = client
            .query_typed_opt(
                include_str!("ingest_session_programmatic_status.sql"),
                &[
                    (&self.environment, Type::TEXT),
                    (&self.library, Type::TEXT),
                    (&self.owner, Type::TEXT),
                    (&self.session, Type::TEXT),
                ],
            )
            .await
            .map_err(|_| Unconfirmed)?
            .ok_or(Missing)?;
        decode_status(&row)
    }
}

fn decode_status(row: &Row) -> Result<Status, LifecycleError> {
    let state = match row.try_get::<_, &str>(0).map_err(|_| Unconfirmed)? {
        "active" => State::Active,
        "aborted" => State::Aborted,
        "expired" => State::Expired,
        "completed" => State::Completed,
        _ => return Err(Unconfirmed),
    };
    let expires_at = row
        .try_get::<_, SystemTime>(1)
        .map_err(|_| Unconfirmed)?
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Unconfirmed)?
        .as_secs();
    Ok(Status { state, expires_at })
}

pub async fn status(
    client: &Client,
    auth: Authorization<'_>,
    scope: &PartScope,
) -> Result<Status, LifecycleError> {
    let scoped = Scoped::new(scope, &auth.record.user_id);
    scoped.authorize(auth, Action::Status)?;
    let result = scoped.status(client).await?;
    scoped.authorize(auth, Action::Status)?;
    Ok(result)
}

/// Recheck current abort authority after taking the same reservation lock as
/// completion and part registration. Existing aborts replay idempotently.
pub async fn abort(
    writer: &mut Client,
    auth: Authorization<'_>,
    scope: &PartScope,
    reload: impl AsyncFnOnce(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> Result<Status, LifecycleError> {
    let scoped = Scoped::new(scope, &auth.record.user_id);
    scoped.authorize(auth, Action::Abort)?;
    let tx = begin(writer).await.map_err(|_| Unconfirmed)?;
    tx.query_typed_opt(
        include_str!("ingest_session_part_lock.sql"),
        &[
            (&scoped.environment, Type::TEXT),
            (&scoped.library, Type::TEXT),
            (&scoped.owner, Type::TEXT),
            (&scoped.session, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| Unconfirmed)?
    .ok_or(Missing)?;
    let current = with_deadline(reload(&auth.record.id), AUTHORITY_TIMEOUT_MS, StoreError)
        .await
        .map_err(|_| Unconfirmed)?
        .filter(|state| state.record.id == auth.record.id)
        .ok_or(Forbidden)?;
    let current = Authorization {
        record: &current.record,
        grant: &current.grant,
        ..auth
    };
    scoped.authorize(current, Action::Abort)?;
    let auth_until = i64::try_from(current.record.expires_at).map_err(|_| Forbidden)?;
    let row = tx
        .query_typed_opt(
            include_str!("ingest_session_programmatic_abort.sql"),
            &[(&scoped.session, Type::TEXT), (&auth_until, Type::INT8)],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .ok_or(Conflict)?;
    let result = decode_status(&row)?;
    scoped.authorize(current, Action::Abort)?;
    tx.commit().await.map_err(|_| Unconfirmed)?;
    Ok(result)
}
