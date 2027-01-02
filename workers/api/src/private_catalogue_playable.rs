use tokio_postgres::types::Type;

use crate::{
    catalogue::Audio, handlers::StoreError, lyrics_search::EveryPlayable, postgres::PgQuery,
    private_listening::PrivateListening, private_playback::browser::BrowserScope,
    storage_digest_read::uuid_text,
};

pub(crate) const CATALOGUE_MAX: usize = 40_000;

// Playback and lyrics both read the published tracks through private_catalogue_published_*.sql.
// Playback adds what it needs to open the file. Lyrics add nothing, so every track that plays has them.
// `copies` is the tracks to look among. OFFSET 0 keeps the checks to one copy at a time, by index, so
// the size of the rest of the library doesn't matter.
macro_rules! playable_sql {
    ($copies:literal, $found:literal) => {
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            "), copies AS ",
            $copies,
            ", found AS (SELECT c.* FROM copies c CROSS JOIN LATERAL (SELECT\n",
            include_str!("private_catalogue_published_from.sql"),
            include_str!("private_catalogue_playable.sql"),
            include_str!("private_catalogue_published_rule.sql"),
            "  AND s.track_id = c.id OFFSET 0) published\n\
             ) SELECT mbid::text AS mbid, release_id::text AS release_mbid, id::text AS track_id,\n\
             medium_no::smallint AS medium_no, track_no::smallint AS track_no FROM (",
            $found,
            " LIMIT $11) f ORDER BY f.mbid, f.accepted_seq"
        )
    };
}

// More than the limit is refused, so which copies come first doesn't matter, and
// not sorting them all lets the read stop there.
const LIBRARY_SQL: &str = playable_sql!(
    "(SELECT t.*, s.accepted_seq FROM public.catalogue_s3_sources s \
     CROSS JOIN LATERAL (SELECT * FROM public.tracks WHERE id = s.track_id OFFSET 0) t)",
    "SELECT * FROM found"
);
// Past the limit the releases asked for keep their first songs, then every song keeps
// a copy, starting with those elsewhere, which can be a song's only one. One song can
// be elsewhere more often than a read returns, so the rest of those go last.
const ASKED_SQL: &str = playable_sql!(
    "(SELECT t.*, s.accepted_seq, t.release_id = ANY($12::text[]::uuid[]) AS asked FROM public.tracks t \
     CROSS JOIN LATERAL (SELECT * FROM public.catalogue_s3_sources WHERE track_id = t.id OFFSET 0) s \
     WHERE t.mbid = ANY($5::text[]::uuid[]) OR t.release_id = ANY($12::text[]::uuid[]))",
    "SELECT * FROM (SELECT *, \
       row_number() OVER (PARTITION BY release_id ORDER BY medium_no, track_no, accepted_seq) AS place, \
       row_number() OVER (PARTITION BY mbid ORDER BY accepted_seq, id) AS copy FROM found) f \
     ORDER BY NOT (asked AND place = 1), copy > 1, asked = (copy = 1), place"
);

// The audit needs existence anywhere and the exact positions on the chosen editions.
// Keep one outside copy per recording and one copy per position on those editions.
// Unlike the member catalogue list, this read must not cap the combined result.
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
const AUDIT_SQL: &str = playable_sql!(
    "(SELECT t.*, s.accepted_seq, coalesce(t.release_id = ANY($12::text[]::uuid[]), false) AS asked \
     FROM public.tracks t CROSS JOIN LATERAL (SELECT * FROM public.catalogue_s3_sources \
       WHERE track_id = t.id OFFSET 0) s WHERE t.mbid = ANY($5::text[]::uuid[]))",
    "SELECT DISTINCT ON (mbid, CASE WHEN asked THEN release_id END, \
       CASE WHEN asked THEN medium_no END, CASE WHEN asked THEN track_no END) * FROM found \
     ORDER BY mbid, CASE WHEN asked THEN release_id END, CASE WHEN asked THEN medium_no END, \
       CASE WHEN asked THEN track_no END, accepted_seq, id"
);

#[cfg(any(
    target_arch = "wasm32",
    all(test, feature = "postgres-tests", feature = "encrypted-upload-caller")
))]
const PUBLISHED: &str = concat!(
    "WITH access(allowed) AS (",
    include_str!("private_listening_access.sql"),
    ") SELECT t.id::text, t.mbid::text, t.release_id::text, t.duration_ms\n",
    include_str!("private_catalogue_published_from.sql"),
    "WHERE t.id IN (SELECT $5::text::uuid UNION ALL \
     SELECT m.id FROM public.tracks m WHERE m.mbid = $5::text::uuid)\n",
    include_str!("private_catalogue_published_rule.sql"),
    "ORDER BY s.accepted_seq, t.id LIMIT 1"
);

/// A published track that the caller may read about. Only this module makes one, so what is looked
/// up for a track, such as its lyrics, cannot follow a rule of its own for which tracks exist.
#[cfg(any(
    target_arch = "wasm32",
    all(test, feature = "postgres-tests", feature = "encrypted-upload-caller")
))]
pub(crate) struct PublishedTrack {
    id: String,
    recording: Option<String>,
    release: Option<String>,
    duration_ms: Option<i32>,
}

#[cfg(any(
    target_arch = "wasm32",
    all(test, feature = "postgres-tests", feature = "encrypted-upload-caller")
))]
impl PublishedTrack {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    /// The release and recording that name it in the mirror.
    pub(crate) fn pair(&self) -> Option<(String, String)> {
        self.release.clone().zip(self.recording.clone())
    }

    pub(crate) fn duration_ms(&self) -> Option<i32> {
        self.duration_ms
    }
}

/// The published track for `id`, a track id or a recording MBID. The earliest publication wins, so
/// a recording keeps one cache key.
#[cfg(any(
    target_arch = "wasm32",
    all(test, feature = "postgres-tests", feature = "encrypted-upload-caller")
))]
pub(crate) async fn published_track(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: crate::private_catalogue_read::PublicationScope<'_>,
    id: &str,
) -> Result<Option<PublishedTrack>, StoreError> {
    let expires_at = i64::try_from(policy.expires_at).map_err(|_| StoreError)?;
    let rows = db
        .query_typed(
            PUBLISHED,
            &[
                (&user, Type::TEXT),
                (&policy.owner_user_id, Type::TEXT),
                (&policy.invite_ids, Type::INT8_ARRAY),
                (&expires_at, Type::INT8),
                (&id, Type::TEXT),
                (&uuid_text(scope.environment), Type::TEXT),
                (&uuid_text(scope.library), Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.first()
        .map(|row| {
            Ok(PublishedTrack {
                id: row.try_get(0).map_err(|_| StoreError)?,
                recording: row.try_get(1).map_err(|_| StoreError)?,
                release: row.try_get(2).map_err(|_| StoreError)?,
                duration_ms: row.try_get(3).map_err(|_| StoreError)?,
            })
        })
        .transpose()
}

/// The copies this caller can play: of `recordings` and on `releases`.
pub(crate) async fn playable_tracks(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    recordings: &[&str],
    releases: &[&str],
) -> Result<Vec<(String, Audio)>, StoreError> {
    read(
        db,
        user,
        policy,
        scope,
        Some(recordings),
        releases,
        Read::Asked,
    )
    .await
}

/// `None` when the catalogue has outgrown `CATALOGUE_MAX`.
pub(crate) async fn every_playable(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
) -> Result<Option<EveryPlayable>, StoreError> {
    let all = read(db, user, policy, scope, None, &[], Read::Library).await?;
    Ok((all.len() <= CATALOGUE_MAX).then(|| EveryPlayable::new(all.into_iter().collect())))
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) async fn audit_tracks(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    recordings: &[&str],
    editions: &[&str],
) -> Result<Vec<(String, Audio)>, StoreError> {
    read(
        db,
        user,
        policy,
        scope,
        Some(recordings),
        editions,
        Read::Audit,
    )
    .await
}

enum Read {
    Asked,
    Library,
    #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
    Audit,
}

async fn read(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    recordings: Option<&[&str]>,
    releases: &[&str],
    read: Read,
) -> Result<Vec<(String, Audio)>, StoreError> {
    let publication = scope.publication;
    let capped = (CATALOGUE_MAX + 1) as i64;
    let (sql, limit) = match read {
        Read::Asked => (ASKED_SQL, Some(capped)),
        Read::Library => (LIBRARY_SQL, Some(capped)),
        #[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
        Read::Audit => (AUDIT_SQL, None),
    };
    let rows = db
        .query_typed(
            sql,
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
                (&limit, Type::INT8),
                (&releases, Type::TEXT_ARRAY),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            let get = |column| row.try_get(column).map_err(|_| StoreError);
            let at = |column| {
                row.try_get::<_, Option<i16>>(column)
                    .map_err(|_| StoreError)
            };
            let audio = Audio {
                release: get("release_mbid")?,
                track_id: get("track_id")?,
                position: at("medium_no")?.zip(at("track_no")?),
            };
            Ok((get("mbid")?.unwrap_or_default(), audio))
        })
        .collect()
}
