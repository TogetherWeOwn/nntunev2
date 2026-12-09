//! Explicit release admission for a selected private-listening invite.
//! The protected caller supplies the authorized issuer and publisher result.

use serde::Deserialize;
use tokio_postgres::{types::Type, Transaction};

use crate::{
    catalogue::{LibraryEntry, TrackCursor, TrackDbRow, CATALOGUE_MAX_PAGE_SIZE},
    handlers::StoreError,
    meter_sink::is_uuid_shaped,
    postgres::PgQuery,
    private_listening::PrivateListening,
    private_playback::browser::BrowserScope,
    storage_digest_read::uuid_text,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Scope {
    environment_id: String,
    library_id: String,
}

fn canonical_uuid(value: &str) -> bool {
    is_uuid_shaped(value) && !value.bytes().any(|b| b.is_ascii_uppercase())
}

impl Scope {
    pub(crate) fn valid(&self) -> bool {
        canonical_uuid(&self.environment_id) && canonical_uuid(&self.library_id)
    }

    #[cfg(feature = "encrypted-upload-caller")]
    pub(crate) fn matches(&self, environment: [u8; 16], library: [u8; 16]) -> bool {
        use crate::storage_digest_read::uuid_text;
        self.environment_id.replace('-', "") == uuid_text(environment)
            && self.library_id.replace('-', "") == uuid_text(library)
    }
}

#[derive(Clone, Copy)]
pub struct Admission<'a> {
    pub issuer: &'a str,
    pub recipient: &'a str,
    pub invite_id: i64,
    pub track_id: &'a str,
    pub job_id: &'a str,
    pub plaintext_sha256: &'a [u8; 32],
}

/// Call from the protected issuer flow with the exact publisher result.
/// The caller owns step-up, transaction deadlines and commit. A successful
/// result is usable only after commit. A refusal leaves admission unchanged.
pub async fn stage_admission(
    tx: &Transaction<'_>,
    policy: Option<&PrivateListening>,
    admission: Admission<'_>,
) -> Result<bool, StoreError> {
    let Some((policy, scope)) =
        policy.and_then(|policy| policy.library_scope.as_ref().map(|scope| (policy, scope)))
    else {
        return Ok(false);
    };
    if policy.owner_user_id != admission.issuer
        || !policy.invite_ids.contains(&admission.invite_id)
        || !canonical_uuid(admission.track_id)
        || !crate::ledger::is_valid_key_field(admission.recipient, 128)
        || !crate::ledger::is_valid_key_field(admission.job_id, 64)
    {
        return Ok(false);
    }
    tx.query_typed_one(
        include_str!("private_library_admit.sql"),
        &[
            (&admission.recipient, Type::TEXT),
            (&admission.issuer, Type::TEXT),
            (&admission.invite_id, Type::INT8),
            (&admission.track_id, Type::TEXT),
            (&admission.job_id, Type::TEXT),
            (&scope.environment_id, Type::TEXT),
            (&scope.library_id, Type::TEXT),
            (&admission.plaintext_sha256.as_slice(), Type::BYTEA),
            (
                &i64::try_from(policy.expires_at).map_err(|_| StoreError)?,
                Type::INT8,
            ),
        ],
    )
    .await
    .map_err(|_| StoreError)?
    .try_get(0)
    .map_err(|_| StoreError)
}

/// A live Subsonic credential of a member in the listening cohort. Which tracks it can
/// play is the shared catalogue, decided where playback resolves the track.
pub(crate) async fn subsonic_access(
    db: &impl PgQuery,
    user: &str,
    credential: &str,
    track: &str,
    policy: &PrivateListening,
) -> Result<bool, StoreError> {
    if !canonical_uuid(credential) || !canonical_uuid(track) {
        return Ok(false);
    }
    db.query_typed_one(
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            ") ",
            "SELECT (SELECT allowed FROM access) AND EXISTS (SELECT FROM public.subsonic_credentials c ",
            "WHERE c.id = $4::text::uuid AND c.user_id = $1 AND c.scope = 'subsonic' ",
            "AND c.revoked_at IS NULL)"
        ),
        &[
            (&user, Type::TEXT),
            (&policy.owner_user_id, Type::TEXT),
            (&policy.invite_ids, Type::INT8_ARRAY),
            (&credential, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| StoreError)?
    .try_get(0)
    .map_err(|_| StoreError)
}

/// A service account's live `stream:read` native key may play only the
/// tracks the owner admitted to that account, under the same invitation,
/// publication and retention rules as [`subsonic_access`]. Member upload
/// namespaces never match (`owner_id IS NULL`).
pub(crate) async fn service_key_access(
    db: &impl PgQuery,
    user: &str,
    credential: &str,
    track: &str,
    policy: &PrivateListening,
) -> Result<bool, StoreError> {
    let Some(scope) = policy.library_scope.as_ref() else {
        return Ok(false);
    };
    if !crate::ledger::is_valid_key_field(credential, 128) || !canonical_uuid(track) {
        return Ok(false);
    }
    db.query_typed_one(
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            ") ",
            "SELECT (",
            include_str!("private_library_service_key.sql"),
            ") AND EXISTS (SELECT 1 ",
            include_str!("private_library_page.sql"),
            ")"
        ),
        &[
            (&user, Type::TEXT),
            (&policy.owner_user_id, Type::TEXT),
            (&policy.invite_ids, Type::INT8_ARRAY),
            (&scope.environment_id, Type::TEXT),
            (&scope.library_id, Type::TEXT),
            (
                &i64::try_from(policy.expires_at).map_err(|_| StoreError)?,
                Type::INT8,
            ),
            (&Some(track), Type::TEXT),
            (&credential, Type::TEXT),
            (&crate::native_rest::SCOPE_STREAM_READ, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| StoreError)?
    .try_get(0)
    .map_err(|_| StoreError)
}

pub struct ServiceTrackQuery<'a> {
    pub recordings: Option<&'a [&'a str]>,
    pub cursor: Option<&'a TrackCursor>,
    pub limit: Option<usize>,
}

pub(crate) async fn service_tracks(
    db: &impl PgQuery,
    user: &str,
    credential: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    query: ServiceTrackQuery<'_>,
) -> Result<Vec<(String, TrackDbRow)>, StoreError> {
    let Some(library) = &policy.library_scope else {
        return Ok(Vec::new());
    };
    let publication = scope.publication;
    let limit = query.limit.map(i64::try_from).transpose();
    let rows = db
        .query_typed(
            concat!(
                "WITH access(allowed) AS (",
                include_str!("private_listening_access.sql"),
                ") SELECT t.id::text, t.mbid::text, t.release_id::text, t.title, t.duration_ms, ",
                "t.medium_no::int2, t.track_no::int2 ",
                include_str!("private_library_page.sql"),
                " AND (",
                include_str!("private_library_service_key.sql"),
                ") ",
                include_str!("private_library_service_tracks.sql"),
            ),
            &[
                (&user, Type::TEXT),
                (&policy.owner_user_id, Type::TEXT),
                (&policy.invite_ids, Type::INT8_ARRAY),
                (&library.environment_id, Type::TEXT),
                (&library.library_id, Type::TEXT),
                (
                    &i64::try_from(policy.expires_at).map_err(|_| StoreError)?,
                    Type::INT8,
                ),
                (&None::<&str>, Type::TEXT),
                (&credential, Type::TEXT),
                (&crate::native_rest::SCOPE_STREAM_READ, Type::TEXT),
                (&query.recordings, Type::TEXT_ARRAY),
                (&query.cursor.map(|c| c.release_mbid.as_str()), Type::TEXT),
                (&query.cursor.map(|c| c.medium_no), Type::INT2),
                (&query.cursor.map(|c| c.track_no), Type::INT2),
                (&limit.map_err(|_| StoreError)?, Type::INT8),
                (&uuid_text(publication.provider_configuration), Type::TEXT),
                (&publication.bucket, Type::TEXT),
                (&uuid_text(scope.root_version), Type::TEXT),
                (&uuid_text(publication.environment), Type::TEXT),
                (&uuid_text(publication.library), Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    rows.iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(|_| StoreError)?,
                TrackDbRow {
                    recording_mbid: row.try_get(1).map_err(|_| StoreError)?,
                    release_mbid: row.try_get(2).map_err(|_| StoreError)?,
                    title: row.try_get(3).map_err(|_| StoreError)?,
                    duration_ms: row.try_get(4).map_err(|_| StoreError)?,
                    medium_no: row.try_get(5).map_err(|_| StoreError)?,
                    track_no: row.try_get(6).map_err(|_| StoreError)?,
                    release_title: String::new(),
                    artist_mbid: None,
                    artist_name: None,
                },
            ))
        })
        .collect()
}

pub(crate) async fn art_releases(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
) -> Result<Vec<String>, StoreError> {
    let Some(scope) = &policy.library_scope else {
        return Ok(Vec::new());
    };
    db.query_typed(
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            ") SELECT DISTINCT t.release_id::text ",
            include_str!("private_library_page.sql"),
        ),
        &[
            (&user, Type::TEXT),
            (&policy.owner_user_id, Type::TEXT),
            (&policy.invite_ids, Type::INT8_ARRAY),
            (&scope.environment_id, Type::TEXT),
            (&scope.library_id, Type::TEXT),
            (
                &i64::try_from(policy.expires_at).map_err(|_| StoreError)?,
                Type::INT8,
            ),
            (&None::<&str>, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| StoreError)?
    .iter()
    .map(|row| row.try_get(0).map_err(|_| StoreError))
    .collect()
}

/// An admitted publication of recording `mbid`, for API callers that name tracks by
/// recording. `page` keeps its exact track-id match because playback access checks share it.
#[cfg(target_arch = "wasm32")]
pub(crate) async fn recording_entry(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    mbid: &str,
) -> Result<Option<LibraryEntry>, StoreError> {
    let tracks = db
        .query_typed(
            "SELECT t.id::text FROM public.tracks t \
             JOIN public.catalogue_s3_sources s ON s.track_id = t.id \
             WHERE t.mbid = $1::text::uuid ORDER BY EXISTS (SELECT 1 \
               FROM public.private_library_admissions a \
               WHERE a.track_id = t.id AND a.recipient_id = $2) DESC, t.id LIMIT 8",
            &[(&mbid, Type::TEXT), (&user, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    for track in tracks {
        let id: String = track.try_get(0).map_err(|_| StoreError)?;
        let Some(rows) = page(db, user, policy, None, Some(&id)).await? else {
            break;
        };
        if let Some(entry) = rows.into_iter().next() {
            return Ok(Some(entry));
        }
    }
    Ok(None)
}

pub(crate) async fn page(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    max_title_bytes: Option<i32>,
    track_id: Option<&str>,
) -> Result<Option<Vec<LibraryEntry>>, StoreError> {
    let Some(scope) = &policy.library_scope else {
        return Ok(Some(Vec::new()));
    };
    let limit = i64::try_from(CATALOGUE_MAX_PAGE_SIZE).map_err(|_| StoreError)?;
    // The owner reads their own verified publications. Invitees still need
    // a separate admission for the exact publication they were granted.
    let statement = if user == policy.owner_user_id {
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            "), page AS (",
            include_str!("private_library_projection.sql"),
            ", s.accepted_seq, s.track_id ",
            include_str!("private_library_owner_page.sql"),
            include_str!("private_library_page_end.sql")
        )
    } else {
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            "), page AS (",
            // The source title is NOT NULL. A NULL projection rejects the
            // page without transferring an oversized title to the Worker.
            include_str!("private_library_projection.sql"),
            ", a.accepted_seq, a.track_id ",
            include_str!("private_library_page.sql"),
            include_str!("private_library_page_end.sql")
        )
    };
    let rows = db
        .query_typed(
            statement,
            &[
                (&user, Type::TEXT),
                (&policy.owner_user_id, Type::TEXT),
                (&policy.invite_ids, Type::INT8_ARRAY),
                (&scope.environment_id, Type::TEXT),
                (&scope.library_id, Type::TEXT),
                (
                    &i64::try_from(policy.expires_at).map_err(|_| StoreError)?,
                    Type::INT8,
                ),
                (&track_id, Type::TEXT),
                (&limit, Type::INT8),
                (&max_title_bytes, Type::INT4),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    entries(&rows)
}

/// Library entries from a page statement's rows. `None` when the caller has no access; an empty
/// list for an authorized caller with nothing visible.
fn entries(rows: &[tokio_postgres::Row]) -> Result<Option<Vec<LibraryEntry>>, StoreError> {
    let first = rows.first().ok_or(StoreError)?;
    if !first
        .try_get::<_, bool>("allowed")
        .map_err(|_| StoreError)?
    {
        return Ok(None);
    }
    // The left join supplies one row with a null track ID for an authorized
    // account with no visible publications.
    if first
        .try_get::<_, Option<&str>>(0)
        .map_err(|_| StoreError)?
        .is_none()
    {
        return Ok(Some(Vec::new()));
    }
    rows.iter()
        .map(|row| {
            let id: String = row.try_get(0).map_err(|_| StoreError)?;
            let position = |column| -> Result<Option<i16>, StoreError> {
                Ok(i16::try_from(row.try_get::<_, i32>(column).map_err(|_| StoreError)?).ok())
            };
            Ok(LibraryEntry {
                occurrence_key: format!("private:{id}"),
                id,
                like_target_id: None,
                recording_mbids: row
                    .try_get::<_, Option<String>>(1)
                    .map_err(|_| StoreError)?
                    .into_iter()
                    .collect(),
                release_mbid: row.try_get(2).map_err(|_| StoreError)?,
                title: Some(row.try_get::<_, String>(3).map_err(|_| StoreError)?),
                duration_ms: row.try_get(4).map_err(|_| StoreError)?,
                track_no: position(5usize)?,
                medium_no: position(6usize)?,
                artist: None,
                artist_mbid: None,
                album_artist: None,
                album_artist_mbid: None,
                release: None,
                art_url: None,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// The newest `limit` playable tracks of the shared catalogue for a caller in the listening
/// cohort: every track browser play opens, whoever published it. `release` narrows the page
/// to one release, so an album older than the newest `limit` tracks still opens by id.
pub(crate) async fn shared_page(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    max_title_bytes: Option<i32>,
    limit: i64,
    release: Option<&str>,
) -> Result<Option<Vec<LibraryEntry>>, StoreError> {
    let publication = scope.publication;
    let expires = i64::try_from(policy.expires_at).map_err(|_| StoreError)?;
    let rows = db
        .query_typed(
            concat!(
                "WITH access(allowed) AS (",
                include_str!("private_listening_access.sql"),
                "), page AS (SELECT * FROM (SELECT DISTINCT ON (s.track_id) ",
                "t.id::text, t.mbid::text, t.release_id::text, ",
                "CASE WHEN octet_length(t.title) > $9 THEN NULL ELSE t.title END AS title, ",
                "t.duration_ms, t.track_no, t.medium_no, s.accepted_seq, s.track_id ",
                include_str!("private_library_shared.sql"),
                " AND ($12::text IS NULL OR t.release_id = $12::text::uuid)",
                ") d ORDER BY accepted_seq DESC, track_id LIMIT $8) ",
                "SELECT page.*, access.allowed FROM access LEFT JOIN page ON true ",
                "ORDER BY page.accepted_seq DESC, page.track_id"
            ),
            &[
                (&user, Type::TEXT),
                (&policy.owner_user_id, Type::TEXT),
                (&policy.invite_ids, Type::INT8_ARRAY),
                (&expires, Type::INT8),
                (&uuid_text(publication.environment), Type::TEXT),
                (&uuid_text(publication.library), Type::TEXT),
                (&uuid_text(scope.root_version), Type::TEXT),
                (&limit, Type::INT8),
                (&max_title_bytes, Type::INT4),
                (&uuid_text(publication.provider_configuration), Type::TEXT),
                (&publication.bucket, Type::TEXT),
                (&release, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    entries(&rows)
}

/// Whether the shared catalogue has a playable track on any of `releases`.
pub(crate) async fn shared_has_release(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    scope: BrowserScope<'_>,
    releases: &[String],
) -> Result<bool, StoreError> {
    let publication = scope.publication;
    let expires = i64::try_from(policy.expires_at).map_err(|_| StoreError)?;
    db.query_typed_one(
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            ") SELECT EXISTS (SELECT 1 ",
            include_str!("private_library_shared.sql"),
            " AND t.release_id = ANY($8::text[]::uuid[]))",
        ),
        &[
            (&user, Type::TEXT),
            (&policy.owner_user_id, Type::TEXT),
            (&policy.invite_ids, Type::INT8_ARRAY),
            (&expires, Type::INT8),
            (&uuid_text(publication.environment), Type::TEXT),
            (&uuid_text(publication.library), Type::TEXT),
            (&uuid_text(scope.root_version), Type::TEXT),
            (&releases, Type::TEXT_ARRAY),
            (&None::<i32>, Type::INT4),
            (&uuid_text(publication.provider_configuration), Type::TEXT),
            (&publication.bucket, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| StoreError)?
    .try_get(0)
    .map_err(|_| StoreError)
}
