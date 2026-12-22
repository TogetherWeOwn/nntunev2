use tokio_postgres::types::Type;

use crate::{
    catalogue::Audio, handlers::StoreError, postgres::PgQuery, private_listening::PrivateListening,
    private_playback::browser::BrowserScope, storage_digest_read::uuid_text,
};

pub(crate) const CATALOGUE_MAX: usize = 40_000;

macro_rules! playable_sql {
    ($copies:literal, $found:literal) => {
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            "), copies AS ",
            $copies,
            ", found AS (",
            include_str!("private_catalogue_playable.sql"),
            ") SELECT mbid::text AS mbid, release_id::text AS release_mbid, id::text AS track_id FROM (",
            $found,
            " LIMIT $11) f ORDER BY f.mbid, f.accepted_seq",
        )
    };
}

// More than the limit is refused, so which copies come first doesn't matter, and
// not sorting them all lets the read stop there.
const LIBRARY_SQL: &str = playable_sql!(
    "(SELECT t.*, s.object_id, s.accepted_seq FROM public.catalogue_s3_sources s \
     CROSS JOIN LATERAL (SELECT * FROM public.tracks WHERE id = s.track_id OFFSET 0) t)",
    "SELECT * FROM found"
);
// Past the limit the releases asked for keep their first songs. Then every song
// keeps a copy elsewhere, which can be its only one, and a copy on one of them. One
// song can be elsewhere more often than a read returns, so the rest of those go last.
const ASKED_SQL: &str = playable_sql!(
    "(SELECT t.*, s.object_id, s.accepted_seq, t.release_id = ANY($12::text[]::uuid[]) AS asked FROM public.tracks t \
     CROSS JOIN LATERAL (SELECT * FROM public.catalogue_s3_sources WHERE track_id = t.id OFFSET 0) s \
     WHERE t.mbid = ANY($5::text[]::uuid[]) OR t.release_id = ANY($12::text[]::uuid[]))",
    "SELECT * FROM (SELECT *, \
       row_number() OVER (PARTITION BY release_id ORDER BY medium_no, track_no, accepted_seq) AS place, \
       row_number() OVER (PARTITION BY mbid, asked ORDER BY accepted_seq, id) AS copy FROM found) f \
     ORDER BY NOT (asked AND place = 1), copy > 1, asked = (copy = 1), place"
);

/// The copies this caller can play: of `recordings` and on `releases`, or with no
/// `recordings`, in the whole library.
pub(crate) async fn playable_tracks(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    recordings: Option<&[&str]>,
    releases: &[&str],
) -> Result<Vec<(String, Audio)>, StoreError> {
    let publication = scope.publication;
    let rows = db
        .query_typed(
            if recordings.is_some() {
                ASKED_SQL
            } else {
                LIBRARY_SQL
            },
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
                (&releases, Type::TEXT_ARRAY),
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
