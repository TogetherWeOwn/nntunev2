//! Which recordings a caller can play in the browser, and the published
//! track id that play opens.

use std::collections::HashMap;

use tokio_postgres::types::Type;

use crate::{
    handlers::StoreError, postgres::PgQuery, private_listening::PrivateListening,
    private_playback::browser::BrowserScope, storage_digest_read::uuid_text,
};

/// The most playable recordings a whole-catalogue read accepts; one more and it fails
/// instead of returning a partial answer.
pub(crate) const CATALOGUE_MAX: usize = 20_000;

/// Recording MBID to the newest published track id, for the recordings this
/// caller's browser play would open: those of `recordings`, or with `None` the
/// whole catalogue, at most [`CATALOGUE_MAX`] plus one row. Empty for a caller
/// outside the private-listening cohort.
pub(crate) async fn playable_tracks(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    recordings: Option<&[&str]>,
) -> Result<HashMap<String, String>, StoreError> {
    let publication = scope.publication;
    let rows = db
        .query_typed(
            concat!(
                "WITH access(allowed) AS (",
                include_str!("private_listening_access.sql"),
                ") ",
                include_str!("private_catalogue_playable.sql"),
            ),
            &[
                (&user, Type::TEXT),
                (&policy.owner_user_id, Type::TEXT),
                (&policy.invite_ids, Type::INT8_ARRAY),
                (
                    &i64::try_from(policy.expires_at).map_err(|_| StoreError)?,
                    Type::INT8,
                ),
                (&recordings, Type::TEXT_ARRAY),
                (&uuid_text(publication.environment), Type::TEXT),
                (&uuid_text(publication.library), Type::TEXT),
                (&uuid_text(scope.root_version), Type::TEXT),
                (&uuid_text(publication.provider_configuration), Type::TEXT),
                (&publication.bucket, Type::TEXT),
                (
                    &i64::try_from(CATALOGUE_MAX + 1).map_err(|_| StoreError)?,
                    Type::INT8,
                ),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get("mbid").map_err(|_| StoreError)?,
                row.try_get("track_id").map_err(|_| StoreError)?,
            ))
        })
        .collect()
}
