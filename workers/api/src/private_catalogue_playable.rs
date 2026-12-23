use tokio_postgres::types::Type;

use crate::{
    catalogue::Audio, handlers::StoreError, lyrics_search::EveryPlayable, postgres::PgQuery,
    private_listening::PrivateListening, private_playback::browser::BrowserScope,
    storage_digest_read::uuid_text,
};

pub(crate) const CATALOGUE_MAX: usize = 40_000;

pub(crate) async fn playable_tracks(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    recordings: &[&str],
) -> Result<Vec<(String, Audio)>, StoreError> {
    read(db, user, policy, scope, Some(recordings)).await
}

/// `None` when the catalogue has outgrown `CATALOGUE_MAX`.
pub(crate) async fn every_playable(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
) -> Result<Option<EveryPlayable>, StoreError> {
    let all = read(db, user, policy, scope, None).await?;
    Ok((all.len() <= CATALOGUE_MAX).then(|| EveryPlayable::new(all.into_iter().collect())))
}

async fn read(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    recordings: Option<&[&str]>,
) -> Result<Vec<(String, Audio)>, StoreError> {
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
            let get = |column| row.try_get(column).map_err(|_| StoreError);
            let audio = Audio {
                release: get("release_mbid")?,
                track_id: get("track_id")?,
            };
            Ok((get("mbid")?.unwrap_or_default(), audio))
        })
        .collect()
}
