//! Explicit release admission for a selected private-listening invite.
//! The protected caller supplies the authorized issuer and publisher result.

use serde::Deserialize;
use tokio_postgres::{types::Type, Transaction};

use crate::{
    catalogue::{LibraryEntry, CATALOGUE_MAX_PAGE_SIZE},
    handlers::StoreError,
    meter_sink::is_uuid_shaped,
    postgres::PgQuery,
    private_listening::PrivateListening,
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

pub(crate) async fn subsonic_access(
    db: &impl PgQuery,
    user: &str,
    credential: &str,
    track: &str,
    policy: &PrivateListening,
) -> Result<bool, StoreError> {
    let Some(scope) = policy.library_scope.as_ref() else {
        return Ok(false);
    };
    if !canonical_uuid(credential) || !canonical_uuid(track) {
        return Ok(false);
    }
    db.query_typed_one(
        concat!(
            "WITH access(allowed) AS (",
            include_str!("private_listening_access.sql"),
            ") ",
            "SELECT EXISTS (SELECT FROM public.subsonic_credentials c ",
            "WHERE c.id = $8::text::uuid AND c.user_id = $1 AND c.scope = 'subsonic' ",
            "AND c.revoked_at IS NULL) AND EXISTS (SELECT 1 ",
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
            "SELECT EXISTS (SELECT FROM public.native_rest_credentials c ",
            "WHERE c.id = $8 AND c.user_id = $1 AND c.revoked_at IS NULL ",
            "AND c.created_at <= extract(epoch FROM statement_timestamp()) ",
            "AND c.expires_at >= extract(epoch FROM statement_timestamp()) ",
            "AND $9 = ANY (c.scopes)) ",
            "AND EXISTS (SELECT FROM public.service_accounts s WHERE s.user_id = $1) ",
            "AND EXISTS (SELECT 1 ",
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

pub(crate) async fn page(
    db: &impl PgQuery,
    user: &str,
    policy: &PrivateListening,
    max_title_bytes: Option<i32>,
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
            " ORDER BY s.accepted_seq DESC, s.track_id LIMIT $8",
            ") SELECT page.*, access.allowed FROM access LEFT JOIN page ON true ",
            "ORDER BY page.accepted_seq DESC, page.track_id"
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
            " ORDER BY a.accepted_seq DESC, a.track_id LIMIT $8",
            ") SELECT page.*, access.allowed FROM access LEFT JOIN page ON true ",
            "ORDER BY page.accepted_seq DESC, page.track_id"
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
                (&None::<&str>, Type::TEXT),
                (&limit, Type::INT8),
                (&max_title_bytes, Type::INT4),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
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
                release: None,
                art_url: None,
            })
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}
