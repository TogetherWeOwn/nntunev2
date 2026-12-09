//! Whole-catalogue reads of the shared playable tracks for the Subsonic browse routes. Each
//! wraps private_library_shared.sql unchanged, so "playable" is exactly what browser play
//! opens, plus the Subsonic rule that a track whose title is wider than `title_limit` is skipped.
//! Statements bind $1-$7, $9, $10 and $11 as that file expects; $8 and $12 on are per statement.

use tokio_postgres::types::{ToSql, Type};

use crate::{
    catalogue::LibraryEntry, handlers::StoreError, postgres::PgQuery,
    private_listening::PrivateListening, private_playback::browser::BrowserScope,
    storage_digest_read::uuid_text,
};

/// The most playable releases a browse read accepts. One more and it fails instead of answering
/// from a partial catalogue.
pub(crate) const RELEASES_MAX: usize = crate::private_catalogue_playable::CATALOGUE_MAX;

type Param<'a> = (&'a (dyn ToSql + Sync), Type);

pub(crate) struct Shared<'a> {
    user: &'a str,
    policy: &'a PrivateListening,
    expires: i64,
    environment: String,
    library: String,
    root: String,
    provider: String,
    bucket: &'a str,
    title_limit: i32,
}

impl<'a> Shared<'a> {
    pub(crate) fn new(
        user: &'a str,
        policy: &'a PrivateListening,
        scope: BrowserScope<'a>,
        title_limit: i32,
    ) -> Result<Self, StoreError> {
        let publication = scope.publication;
        Ok(Self {
            user,
            policy,
            expires: i64::try_from(policy.expires_at).map_err(|_| StoreError)?,
            environment: uuid_text(publication.environment),
            library: uuid_text(publication.library),
            root: uuid_text(scope.root_version),
            provider: uuid_text(publication.provider_configuration),
            bucket: publication.bucket,
            title_limit,
        })
    }

    fn binds<'b>(&'b self, slot8: Param<'b>, extra: &[Param<'b>]) -> Vec<Param<'b>> {
        let mut binds: Vec<Param<'b>> = vec![
            (&self.user, Type::TEXT),
            (&self.policy.owner_user_id, Type::TEXT),
            (&self.policy.invite_ids, Type::INT8_ARRAY),
            (&self.expires, Type::INT8),
            (&self.environment, Type::TEXT),
            (&self.library, Type::TEXT),
            (&self.root, Type::TEXT),
            slot8,
            (&self.title_limit, Type::INT4),
            (&self.provider, Type::TEXT),
            (&self.bucket, Type::TEXT),
        ];
        binds.extend_from_slice(extra);
        binds
    }
}

const RELEASE_STATS: &str = concat!(
    "WITH access(allowed) AS (",
    include_str!("private_listening_access.sql"),
    ") SELECT release_id, count(*), coalesce(sum(duration_ms / 1000), 0)::int8 FROM ",
    "(SELECT DISTINCT ON (s.track_id) t.release_id::text AS release_id, t.duration_ms ",
    include_str!("private_library_shared.sql"),
    " AND octet_length(t.title) <= $9) d GROUP BY release_id ORDER BY release_id LIMIT $8"
);

const TRACK_COUNT: &str = concat!(
    "WITH access(allowed) AS (",
    include_str!("private_listening_access.sql"),
    ") SELECT count(DISTINCT s.track_id) ",
    include_str!("private_library_shared.sql"),
    " AND octet_length(t.title) <= $9"
);

// $8 offset, $12 limit, $13 one release or NULL, $14 a title fragment or NULL, and with $14
// also the tracks of the releases in $15.
const TRACK_WINDOW: &str = concat!(
    "WITH access(allowed) AS (",
    include_str!("private_listening_access.sql"),
    ") SELECT id, mbid, release_id, title, duration_ms, track_no, medium_no FROM ",
    "(SELECT DISTINCT ON (s.track_id) t.id::text AS id, t.mbid::text AS mbid, ",
    "t.release_id::text AS release_id, t.title, t.duration_ms, t.track_no, t.medium_no, ",
    "s.track_id ",
    include_str!("private_library_shared.sql"),
    " AND octet_length(t.title) <= $9",
    " AND ($13::text IS NULL OR t.release_id = $13::text::uuid)",
    " AND ($14::text IS NULL OR strpos(lower(t.title), lower($14)) > 0",
    " OR t.release_id = ANY($15::text[]::uuid[]))",
    ") d ORDER BY track_id OFFSET $8 LIMIT $12"
);

/// Every playable release with its track count and summed whole seconds, by release id.
pub(crate) async fn release_stats(
    db: &impl PgQuery,
    shared: &Shared<'_>,
) -> Result<Vec<(String, i64, i64)>, StoreError> {
    let limit = i64::try_from(RELEASES_MAX + 1).map_err(|_| StoreError)?;
    let rows = db
        .query_typed(RELEASE_STATS, &shared.binds((&limit, Type::INT8), &[]))
        .await
        .map_err(|_| StoreError)?;
    if rows.len() > RELEASES_MAX {
        return Err(StoreError);
    }
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(|_| StoreError)?,
                row.try_get(1).map_err(|_| StoreError)?,
                row.try_get(2).map_err(|_| StoreError)?,
            ))
        })
        .collect()
}

pub(crate) async fn track_count(db: &impl PgQuery, shared: &Shared<'_>) -> Result<i64, StoreError> {
    db.query_typed_one(TRACK_COUNT, &shared.binds((&None::<i64>, Type::INT8), &[]))
        .await
        .map_err(|_| StoreError)?
        .try_get(0)
        .map_err(|_| StoreError)
}

/// Which playable tracks a window covers, in song id order.
pub(crate) struct TrackWindow<'a> {
    pub offset: i64,
    pub limit: i64,
    pub release: Option<&'a str>,
    /// Tracks whose title holds this, or that sit on one of `releases`.
    pub title: Option<&'a str>,
    pub releases: &'a [String],
}

pub(crate) async fn tracks(
    db: &impl PgQuery,
    shared: &Shared<'_>,
    window: TrackWindow<'_>,
) -> Result<Vec<LibraryEntry>, StoreError> {
    let binds = shared.binds(
        (&window.offset, Type::INT8),
        &[
            (&window.limit, Type::INT8),
            (&window.release, Type::TEXT),
            (&window.title, Type::TEXT),
            (&window.releases, Type::TEXT_ARRAY),
        ],
    );
    let rows = db
        .query_typed(TRACK_WINDOW, &binds)
        .await
        .map_err(|_| StoreError)?;
    rows.iter().map(crate::private_library::entry).collect()
}
