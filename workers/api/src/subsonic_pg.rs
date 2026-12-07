//! Hyperdrive persistence for the production credential core. Not an HTTP mount.
use super::{PgStore, StoreError, TOTAL_TIMEOUT_MS};
use crate::field_envelope::FieldEnvelope;
use crate::postgres::{PgConnect, PgQuery, PgTransaction};
use crate::subsonic_auth::{
    AuthError, AuthMode, CredentialRecord, CredentialStore, Principal, Reindex, TokenEnvelope,
};
use nntune_subsonic::{
    construction_budget::ConstructionBudget, staging_rejection::StagingRejection, Identity,
    UserAccount,
};
use tokio_postgres::{types::Type, Row};

macro_rules! lookup_sql {
    (bounded, $predicate:literal) => {
        lookup_sql!("CASE WHEN octet_length(c.user_id) BETWEEN 1 AND 128 THEN c.user_id END", $predicate)
    };
    ($user_id:literal, $predicate:literal) => {
        concat!(
            "SELECT c.id::text AS id, ", $user_id,
            " AS user_id, c.subsonic_username, c.scope, c.auth_mode, c.api_key_hmac, \
             c.pepper_version, c.token_secret_encrypted, c.token_envelope_version, \
             c.token_payload_format, c.token_kek_version, c.token_dek_wrapped_nonce, \
             c.token_dek_wrapped, c.token_payload_nonce \
             FROM subsonic_credentials c JOIN users u ON u.id = c.user_id \
             WHERE c.scope = 'subsonic' AND c.revoked_at IS NULL AND u.deleting_at IS NULL AND ",
            $predicate, " LIMIT 2"
        )
    };
}

// Compare all security-relevant selected material, not just id or last_used_at.
macro_rules! update_sql {
    ($update:literal, $suffix:literal) => {
        concat!(
            $update,
            " WHERE id = $1::text::uuid AND user_id = $2 AND subsonic_username = $3 \
             AND scope = 'subsonic' AND revoked_at IS NULL AND auth_mode = $4 \
             AND api_key_hmac IS NOT DISTINCT FROM $5 AND pepper_version IS NOT DISTINCT FROM $6 \
             AND token_secret_encrypted IS NOT DISTINCT FROM $7 \
             AND token_envelope_version IS NOT DISTINCT FROM $8 \
             AND token_payload_format IS NOT DISTINCT FROM $9 \
             AND token_kek_version IS NOT DISTINCT FROM $10 \
             AND token_dek_wrapped_nonce IS NOT DISTINCT FROM $11 \
             AND token_dek_wrapped IS NOT DISTINCT FROM $12 \
             AND token_payload_nonce IS NOT DISTINCT FROM $13",
            $suffix, " RETURNING id"
        )
    };
}

fn copy_credential_bytes(
    budget: &mut Option<&mut ConstructionBudget>,
    source: &[u8],
) -> Result<Vec<u8>, StoreError> {
    let Some(budget) = budget else {
        return Ok(source.to_vec());
    };
    let mut bytes = budget
        .allocate_exact(source.len())
        .map_err(|_| StoreError)?;
    bytes.extend_from_slice(source);
    Ok(bytes)
}

fn record(
    row: &Row,
    mut budget: Option<&mut ConstructionBudget>,
) -> Result<CredentialRecord, StoreError> {
    // Borrow directly from the bounded driver row. In staging, a NULL owner
    // sentinel must fail before any credential bytes are copied.
    let user_id: &str = row.try_get("user_id").map_err(|_| StoreError)?;
    let mode: &str = row.try_get("auth_mode").map_err(|_| StoreError)?;
    let auth_mode = match mode {
        "apikey" => AuthMode::ApiKey,
        "token" => AuthMode::Token,
        "both" => AuthMode::Both,
        _ => return Err(StoreError),
    };
    let ciphertext: Option<&[u8]> = row
        .try_get("token_secret_encrypted")
        .map_err(|_| StoreError)?;
    let token = if let Some(ciphertext) = ciphertext {
        let wrap_nonce: &[u8] = row
            .try_get("token_dek_wrapped_nonce")
            .map_err(|_| StoreError)?;
        let nonce: &[u8] = row.try_get("token_payload_nonce").map_err(|_| StoreError)?;
        let wrapped: &[u8] = row.try_get("token_dek_wrapped").map_err(|_| StoreError)?;
        Some(TokenEnvelope {
            envelope_version: u16::try_from(
                row.try_get::<_, i16>("token_envelope_version")
                    .map_err(|_| StoreError)?,
            )
            .map_err(|_| StoreError)?,
            payload_format: u16::try_from(
                row.try_get::<_, i16>("token_payload_format")
                    .map_err(|_| StoreError)?,
            )
            .map_err(|_| StoreError)?,
            kek_version: u32::try_from(
                row.try_get::<_, i32>("token_kek_version")
                    .map_err(|_| StoreError)?,
            )
            .map_err(|_| StoreError)?,
            envelope: FieldEnvelope {
                dek_wrapped_nonce: wrap_nonce.try_into().map_err(|_| StoreError)?,
                dek_wrapped: copy_credential_bytes(&mut budget, wrapped)?,
                payload_nonce: nonce.try_into().map_err(|_| StoreError)?,
                ciphertext: copy_credential_bytes(&mut budget, ciphertext)?,
            },
        })
    } else {
        None
    };
    let mut copy_text = |text: &str| {
        if budget.is_none() {
            return Ok(text.to_owned());
        }
        String::from_utf8(copy_credential_bytes(&mut budget, text.as_bytes())?)
            .map_err(|_| StoreError)
    };
    let api_key_hmac: Option<&str> = row.try_get("api_key_hmac").map_err(|_| StoreError)?;
    Ok(CredentialRecord {
        id: copy_text(row.try_get("id").map_err(|_| StoreError)?)?,
        user_id: copy_text(user_id)?,
        username: copy_text(row.try_get("subsonic_username").map_err(|_| StoreError)?)?,
        scope: copy_text(row.try_get("scope").map_err(|_| StoreError)?)?,
        auth_mode,
        revoked: false,
        owner_active: true,
        api_key_hmac: api_key_hmac.map(copy_text).transpose()?,
        pepper_version: row
            .try_get::<_, Option<i32>>("pepper_version")
            .map_err(|_| StoreError)?
            .map(u32::try_from)
            .transpose()
            .map_err(|_| StoreError)?,
        token,
    })
}

/// Migration 0037 may still be pending in production. Until it lands there
/// are no compat credentials, so lifecycle reads/revokes are empty no-ops
/// instead of missing-relation errors. A probe failure stays loud.
async fn compat_table_present(client: &mut impl PgConnect) -> Result<bool, StoreError> {
    // Unqualified like the queries below: the probe must resolve the same
    // table the compat queries reach through the active search_path.
    let row = client
        .query_typed_one(
            "SELECT to_regclass('subsonic_credentials') IS NOT NULL",
            &[],
        )
        .await
        .map_err(|_| StoreError)?;
    row.try_get::<_, bool>(0).map_err(|_| StoreError)
}

async fn transaction(client: &mut impl PgConnect) -> Result<PgTransaction<'_>, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    // Hyperdrive transaction pooling requires the timeout on this transaction.
    tx.set_local_statement_timeout(TOTAL_TIMEOUT_MS)
        .await
        .map_err(|_| StoreError)?;
    Ok(tx)
}

async fn staging_transaction(client: &mut impl PgConnect) -> Result<PgTransaction<'_>, StoreError> {
    let tx = client.transaction().await.map_err(|_| StoreError)?;
    tx.set_local_subsonic_timeouts()
        .await
        .map_err(|_| StoreError)?;
    Ok(tx)
}

async fn lookup(
    client: &mut impl PgConnect,
    version: Option<u32>,
    value: &str,
) -> Result<Option<CredentialRecord>, StoreError> {
    let tx = transaction(client).await?;
    let selected = lookup_record(&tx, version, value, None).await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(selected)
}

/// Unmounted lookup on the existing app client. Expiry does not prove driver cancellation.
pub async fn load_staging_credential(
    client: &mut impl PgConnect,
    budget: &mut ConstructionBudget,
    version: Option<u32>,
    value: &str,
) -> Result<Option<CredentialRecord>, AuthError> {
    super::with_deadline(
        async {
            let tx = staging_transaction(client).await?;
            let selected = lookup_record(&tx, version, value, Some(budget)).await?;
            tx.commit().await.map_err(|_| StoreError)?;
            Ok(selected)
        },
        1_000,
        StoreError,
    )
    .await
    .map_err(|_| AuthError::Unavailable)
}

async fn lookup_record(
    tx: &PgTransaction<'_>,
    version: Option<u32>,
    value: &str,
    budget: Option<&mut ConstructionBudget>,
) -> Result<Option<CredentialRecord>, StoreError> {
    // The UUID cast and the credential table's checks bound all other fields.
    // The owner is unconstrained in that schema: project a same-row sentinel
    // rather than transferring an oversized identifier or treating it as absent.
    let staged = budget.is_some();
    let row = if let Some(version) = version {
        const KEY: &str = lookup_sql!("c.user_id", "c.pepper_version = $1 AND c.api_key_hmac = $2");
        const STAGED_KEY: &str =
            lookup_sql!(bounded, "c.pepper_version = $1 AND c.api_key_hmac = $2");
        tx.query_typed_opt(
            if staged { STAGED_KEY } else { KEY },
            &[
                (&i32::try_from(version).map_err(|_| StoreError)?, Type::INT4),
                (&value, Type::TEXT),
            ],
        )
        .await
    } else {
        const USERNAME: &str = lookup_sql!("c.user_id", "c.subsonic_username = $1");
        const STAGED_USERNAME: &str = lookup_sql!(bounded, "c.subsonic_username = $1");
        tx.query_typed_opt(
            if staged { STAGED_USERNAME } else { USERNAME },
            &[(&value, Type::TEXT)],
        )
        .await
    }
    .map_err(|_| StoreError)?;
    row.as_ref().map(|row| record(row, budget)).transpose()
}

const ACCOUNT_FIELD_BYTES: i32 = 1_024;

fn account_fields(
    budget: &mut ConstructionBudget,
    username: &str,
    email: &str,
    is_admin: bool,
    is_manager: bool,
) -> Result<(Identity, UserAccount), StagingRejection> {
    let capacity = StagingRejection::BusyOrCapacity;
    if [username, email]
        .iter()
        .any(|text| text.len() > ACCOUNT_FIELD_BYTES as usize)
    {
        return Err(capacity);
    }
    let mut copy = |text: &str| {
        let mut bytes = budget.allocate_exact(text.len()).map_err(|_| capacity)?;
        bytes.extend_from_slice(text.as_bytes());
        String::from_utf8(bytes).map_err(|_| capacity)
    };
    Ok((
        Identity {
            username: copy(username)?,
            email: copy(email)?,
            is_admin,
        },
        UserAccount {
            email: copy(email)?,
            is_admin,
            is_manager,
        },
    ))
}

/// Read account state after authentication and before member catalogue work.
/// The caller supplies the already connected staging app client. The deadline
/// bounds this lookup, not the driver's cancellation or teardown.
pub async fn load_staging_account(
    budget: &mut ConstructionBudget,
    client: &mut impl PgConnect,
    principal: &Principal,
) -> Result<(Identity, UserAccount), StagingRejection> {
    use StagingRejection::BusyOrCapacity;
    super::with_deadline(
        async {
            let tx = client.transaction().await.map_err(|_| BusyOrCapacity)?;
            tx.set_local_subsonic_timeouts()
                .await
                .map_err(|_| BusyOrCapacity)?;
            let row = staging_account_row(&tx, principal.user_id())
                .await
                .map_err(|_| BusyOrCapacity)?
                .ok_or(BusyOrCapacity)?;
            let (email, admin, manager) = (
                row.try_get::<_, Option<&str>>(0)
                    .map_err(|_| BusyOrCapacity)?,
                row.try_get(1).map_err(|_| BusyOrCapacity)?,
                row.try_get(2).map_err(|_| BusyOrCapacity)?,
            );
            let account = account_fields(
                budget,
                principal.username(),
                email.ok_or(BusyOrCapacity)?,
                admin,
                manager,
            )?;
            tx.commit().await.map_err(|_| BusyOrCapacity)?;
            Ok(account)
        },
        1_000,
        BusyOrCapacity,
    )
    .await
}

async fn staging_account_row(
    client: &impl PgQuery,
    user_id: &str,
) -> Result<Option<Row>, StoreError> {
    // Same-statement projection: return a NULL sentinel, never the oversized
    // email. The role is reduced to flags before transfer, not cloned in Rust.
    client
        .query_typed_opt(
            "SELECT CASE WHEN octet_length(email) <= $2 THEN email END, \
             role = 'admin', role = 'manager' FROM users \
             WHERE id = $1 AND deleting_at IS NULL LIMIT 2",
            &[(&user_id, Type::TEXT), (&ACCOUNT_FIELD_BYTES, Type::INT4)],
        )
        .await
        .map_err(|_| StoreError)
}

#[cfg(any(test, all(target_arch = "wasm32", feature = "ledger-wasm-test")))]
#[cfg_attr(test, test)]
pub(crate) fn account_fields_use_the_carried_charge() {
    let email = "é".repeat(ACCOUNT_FIELD_BYTES as usize / 2);
    let mut expected = ConstructionBudget::new(usize::MAX);
    for size in [1, "client".len(), email.len(), email.len()] {
        expected.charge(size, 1, 1).unwrap();
    }
    let total = expected.charged();
    for limit in [total - 1, total] {
        let mut budget = ConstructionBudget::new(limit);
        budget.charge(1, 1, 1).unwrap(); // A charge carried from an earlier phase.
        let result = account_fields(&mut budget, "client", &email, false, true);
        if limit < total {
            assert_eq!(result, Err(StagingRejection::BusyOrCapacity));
        } else {
            let (identity, account) = result.unwrap();
            assert_eq!(identity.username, "client");
            assert_eq!(identity.username.capacity(), "client".len());
            assert_eq!(identity.email, email);
            assert_eq!(account.email, email);
            assert_eq!(identity.email.capacity(), email.len());
            assert_eq!(account.email.capacity(), email.len());
            assert!(!identity.is_admin && !account.is_admin && account.is_manager);
            assert_eq!(budget.charged(), total);
        }
    }
    let mut budget = ConstructionBudget::new(usize::MAX);
    let over = email + "x";
    assert_eq!(
        account_fields(&mut budget, "client", &over, false, false),
        Err(StagingRejection::BusyOrCapacity)
    );
    assert_eq!(budget.charged(), 0);
}

async fn owner_fence(tx: &impl PgQuery, selected: &CredentialRecord) -> Result<bool, StoreError> {
    if selected.scope != "subsonic" || selected.revoked || !selected.owner_active {
        return Ok(false);
    }
    // Account erasure locks users first. FOR SHARE fences deleting_at updates
    // through commit; KEY SHARE would not conflict with that non-key update.
    let rows = tx
        .query_typed(
            "SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR SHARE",
            &[(&selected.user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    Ok(rows.len() == 1)
}

async fn mutate(
    client: &mut impl PgConnect,
    s: &CredentialRecord,
    completion: Option<Option<&Reindex>>,
    now: u64,
) -> Result<bool, StoreError> {
    mutate_transaction(transaction(client).await?, s, completion, now).await
}

/// The same fenced admission/completion updates, on the staging app client.
/// Keep admission and completion in separate committed transactions.
pub async fn mutate_staging_credential(
    client: &mut impl PgConnect,
    selected: &CredentialRecord,
    completion: Option<Option<&Reindex>>,
    now: u64,
) -> Result<bool, AuthError> {
    super::with_deadline(
        async {
            mutate_transaction(
                staging_transaction(client).await?,
                selected,
                completion,
                now,
            )
            .await
        },
        1_000,
        StoreError,
    )
    .await
    .map_err(|_| AuthError::Unavailable)
}

async fn mutate_transaction(
    tx: PgTransaction<'_>,
    s: &CredentialRecord,
    completion: Option<Option<&Reindex>>,
    now: u64,
) -> Result<bool, StoreError> {
    let now = i64::try_from(now).map_err(|_| StoreError)?;
    if !owner_fence(&tx, s).await? {
        return Ok(false);
    }
    let mode = match s.auth_mode {
        AuthMode::ApiKey => "apikey",
        AuthMode::Token => "token",
        AuthMode::Both => "both",
    };
    let pepper = s
        .pepper_version
        .map(i32::try_from)
        .transpose()
        .map_err(|_| StoreError)?;
    let ciphertext = s.token.as_ref().map(|t| t.envelope.ciphertext.as_slice());
    let envelope_version = s
        .token
        .as_ref()
        .map(|t| i16::try_from(t.envelope_version))
        .transpose()
        .map_err(|_| StoreError)?;
    let payload_format = s
        .token
        .as_ref()
        .map(|t| i16::try_from(t.payload_format))
        .transpose()
        .map_err(|_| StoreError)?;
    let kek = s
        .token
        .as_ref()
        .map(|t| i32::try_from(t.kek_version))
        .transpose()
        .map_err(|_| StoreError)?;
    let wrap_nonce = s
        .token
        .as_ref()
        .map(|t| t.envelope.dek_wrapped_nonce.as_slice());
    let wrapped = s.token.as_ref().map(|t| t.envelope.dek_wrapped.as_slice());
    let nonce = s
        .token
        .as_ref()
        .map(|t| t.envelope.payload_nonce.as_slice());
    let new_version = completion
        .flatten()
        .map(|r| i32::try_from(r.pepper_version))
        .transpose()
        .map_err(|_| StoreError)?;
    let new_digest = completion.flatten().map(|r| r.api_key_hmac.as_str());
    let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 16] = [
        (&s.id, Type::TEXT),
        (&s.user_id, Type::TEXT),
        (&s.username, Type::TEXT),
        (&mode, Type::TEXT),
        (&s.api_key_hmac, Type::TEXT),
        (&pepper, Type::INT4),
        (&ciphertext, Type::BYTEA),
        (&envelope_version, Type::INT2),
        (&payload_format, Type::INT2),
        (&kek, Type::INT4),
        (&wrap_nonce, Type::BYTEA),
        (&wrapped, Type::BYTEA),
        (&nonce, Type::BYTEA),
        (&now, Type::INT8),
        (&new_version, Type::INT4),
        (&new_digest, Type::TEXT),
    ];
    const COMPLETE: &str = update_sql!(
        "UPDATE subsonic_credentials SET last_used_at = GREATEST(last_used_at, to_timestamp($14::bigint::double precision)), \
         pepper_version = COALESCE($15, pepper_version), api_key_hmac = COALESCE($16, api_key_hmac)",
        ""
    );
    // Fixed per-credential 60/minute allowance, persisted across isolates.
    // A regressed clock never reopens an earlier allowance.
    const ADMIT: &str = update_sql!(
        "UPDATE subsonic_credentials SET \
         attempt_count = CASE WHEN attempt_window < $14 / 60 THEN 1 ELSE attempt_count + 1 END, \
         attempt_window = GREATEST(attempt_window, $14 / 60)",
        " AND (attempt_window < $14 / 60 OR attempt_count < 60)"
    );
    let (sql, params) = if completion.is_some() {
        (COMPLETE, &params[..])
    } else {
        (ADMIT, &params[..14])
    };
    let row = tx
        .query_typed_opt(sql, params)
        .await
        .map_err(|_| StoreError)?;
    if row.is_none() {
        return Ok(false);
    }
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(true)
}

impl CredentialStore for PgStore {
    async fn by_key(
        &self,
        version: u32,
        digest: &str,
    ) -> Result<Option<CredentialRecord>, AuthError> {
        Self::bounded(
            async { lookup(&mut self.connect().await?, Some(version), digest).await },
            TOTAL_TIMEOUT_MS,
        )
        .await
        .map_err(|_| AuthError::Unavailable)
    }
    async fn by_username(&self, username: &str) -> Result<Option<CredentialRecord>, AuthError> {
        Self::bounded(
            async { lookup(&mut self.connect().await?, None, username).await },
            TOTAL_TIMEOUT_MS,
        )
        .await
        .map_err(|_| AuthError::Unavailable)
    }
    async fn admit_attempt(
        &self,
        selected: &CredentialRecord,
        now: u64,
    ) -> Result<bool, AuthError> {
        Self::bounded(
            async { mutate(&mut self.connect().await?, selected, None, now).await },
            TOTAL_TIMEOUT_MS,
        )
        .await
        .map_err(|_| AuthError::Unavailable)
    }
    async fn complete(
        &self,
        selected: &CredentialRecord,
        reindex: Option<&Reindex>,
        now: u64,
    ) -> Result<bool, AuthError> {
        Self::bounded(
            async { mutate(&mut self.connect().await?, selected, Some(reindex), now).await },
            TOTAL_TIMEOUT_MS,
        )
        .await
        .map_err(|_| AuthError::Unavailable)
    }
}

const MAX_ACTIVE_CREDENTIALS: u64 = 32;

fn credential_slot_available(count: i64) -> Result<bool, StoreError> {
    Ok(u64::try_from(count).map_err(|_| StoreError)? < MAX_ACTIVE_CREDENTIALS)
}

#[cfg(test)]
#[test]
fn credential_issuance_requires_a_nonnegative_count_below_the_cap() {
    assert!(credential_slot_available(-1).is_err());
    assert!(credential_slot_available(0).unwrap());
    assert!(credential_slot_available(31).unwrap());
    assert!(!credential_slot_available(32).unwrap());
    assert!(!credential_slot_available(i64::MAX).unwrap());
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
pub(super) async fn insert(
    client: &mut impl PgConnect,
    prepared: &crate::subsonic_lifecycle::PreparedCredential,
    session: &crate::session::SessionClaims,
) -> Result<bool, StoreError> {
    insert_for(client, prepared, Some(session)).await
}

pub(super) async fn insert_for(
    client: &mut impl PgConnect,
    prepared: &crate::subsonic_lifecycle::PreparedCredential,
    session: Option<&crate::session::SessionClaims>,
) -> Result<bool, StoreError> {
    let s = &prepared.record;
    let tx = transaction(client).await?;
    // Serialize issue/cap checks per owner and fence account deletion through
    // commit. FOR NO KEY UPDATE still conflicts with concurrent owners,
    // with the non-key deleting_at update, and with FOR UPDATE cancellation,
    // but stays compatible with the FOR KEY SHARE a reauthentication insert
    // takes on this row through the sessions FK. FOR UPDATE would block that
    // FK check and close a lock cycle against the session row below.
    let owners = tx
        .query_typed(
            "SELECT id FROM users WHERE id = $1 AND deleting_at IS NULL FOR NO KEY UPDATE",
            &[(&s.user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if owners.len() != 1 {
        return Ok(false);
    }
    // No session means the owner's seed key issued this one, with no browser to lock.
    if let Some(session) = session {
        if session.user_id != s.user_id
            || prepared.created_at >= session.expires_at
            || prepared.created_at < session.created_at
            || prepared.created_at - session.created_at
                > crate::session::PRIVILEGE_REAUTH_WINDOW_SECS
        {
            return Ok(false);
        }
        let created = i64::try_from(session.created_at).map_err(|_| StoreError)?;
        let expires = i64::try_from(session.expires_at).map_err(|_| StoreError)?;
        let counter = i32::try_from(session.rotation_counter).map_err(|_| StoreError)?;
        let sessions = tx
            .query_typed(
                "SELECT id FROM sessions WHERE id = $1 AND user_id = $2 AND NOT revoked \
         AND created_at = $3 AND expires_at = $4 AND rotation_counter = $5 FOR SHARE",
                &[
                    (&session.session_id, Type::TEXT),
                    (&s.user_id, Type::TEXT),
                    (&created, Type::INT8),
                    (&expires, Type::INT8),
                    (&counter, Type::INT4),
                ],
            )
            .await
            .map_err(|_| StoreError)?;
        if sessions.len() != 1 {
            return Ok(false);
        }
    }
    let row = tx
        .query_typed_one(
            "SELECT count(*)::bigint FROM subsonic_credentials WHERE user_id = $1 AND revoked_at IS NULL",
            &[(&s.user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    let count: i64 = row.try_get(0).map_err(|_| StoreError)?;
    if !credential_slot_available(count)? {
        return Ok(false);
    }
    let mode = match s.auth_mode {
        AuthMode::ApiKey => "apikey",
        AuthMode::Token => "token",
        AuthMode::Both => "both",
    };
    let pepper = s
        .pepper_version
        .map(i32::try_from)
        .transpose()
        .map_err(|_| StoreError)?;
    let kek = s
        .token
        .as_ref()
        .map(|t| i32::try_from(t.kek_version))
        .transpose()
        .map_err(|_| StoreError)?;
    let envelope_version = s
        .token
        .as_ref()
        .map(|t| i16::try_from(t.envelope_version))
        .transpose()
        .map_err(|_| StoreError)?;
    let payload_format = s
        .token
        .as_ref()
        .map(|t| i16::try_from(t.payload_format))
        .transpose()
        .map_err(|_| StoreError)?;
    let ciphertext = s.token.as_ref().map(|t| t.envelope.ciphertext.as_slice());
    let wrap_nonce = s
        .token
        .as_ref()
        .map(|t| t.envelope.dek_wrapped_nonce.as_slice());
    let wrapped = s.token.as_ref().map(|t| t.envelope.dek_wrapped.as_slice());
    let nonce = s
        .token
        .as_ref()
        .map(|t| t.envelope.payload_nonce.as_slice());
    let now = i64::try_from(prepared.created_at).map_err(|_| StoreError)?;
    let rows = tx.query_typed(
        "INSERT INTO subsonic_credentials (id,user_id,label,subsonic_username,scope,auth_mode,api_key_hmac,pepper_version,\
         token_secret_encrypted,token_envelope_version,token_payload_format,token_kek_version,token_dek_wrapped_nonce,\
         token_dek_wrapped,token_payload_nonce,created_at) VALUES ($1::text::uuid,$2,$3,$4,'subsonic',$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,\
         to_timestamp($15::bigint::double precision)) RETURNING id",
        &[
            (&s.id, Type::TEXT), (&s.user_id, Type::TEXT), (&prepared.label, Type::TEXT), (&s.username, Type::TEXT),
            (&mode, Type::TEXT), (&s.api_key_hmac, Type::TEXT), (&pepper, Type::INT4), (&ciphertext, Type::BYTEA),
            (&envelope_version, Type::INT2), (&payload_format, Type::INT2), (&kek, Type::INT4),
            (&wrap_nonce, Type::BYTEA), (&wrapped, Type::BYTEA), (&nonce, Type::BYTEA), (&now, Type::INT8),
        ],
    ).await.map_err(|_| StoreError)?;
    if rows.len() != 1 {
        return Err(StoreError);
    }
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(true)
}

pub(super) async fn list(
    client: &mut impl PgConnect,
    user_id: &str,
) -> Result<Vec<crate::subsonic_lifecycle::ListedCredential>, StoreError> {
    if !compat_table_present(client).await? {
        return Ok(Vec::new());
    }
    let tx = transaction(client).await?;
    // Metadata projection cannot accidentally serialize HMACs or envelopes.
    let rows = tx.query_typed(
        "SELECT c.id::text, c.label, c.auth_mode, EXTRACT(EPOCH FROM c.created_at)::bigint AS created_at, \
         EXTRACT(EPOCH FROM c.last_used_at)::bigint AS last_used_at, EXTRACT(EPOCH FROM c.revoked_at)::bigint AS revoked_at \
         FROM subsonic_credentials c JOIN users u ON u.id = c.user_id \
         WHERE c.user_id = $1 AND c.scope = 'subsonic' AND u.deleting_at IS NULL \
         ORDER BY (c.revoked_at IS NULL) DESC, c.created_at DESC, c.id LIMIT 100",
        &[(&user_id, Type::TEXT)],
    ).await.map_err(|_| StoreError)?;
    let listed = rows
        .iter()
        .map(|r| {
            Ok(crate::subsonic_lifecycle::ListedCredential {
                id: r.try_get("id").map_err(|_| StoreError)?,
                label: r.try_get("label").map_err(|_| StoreError)?,
                auth_mode: r.try_get("auth_mode").map_err(|_| StoreError)?,
                created_at: u64::try_from(
                    r.try_get::<_, i64>("created_at").map_err(|_| StoreError)?,
                )
                .map_err(|_| StoreError)?,
                last_used_at: r
                    .try_get::<_, Option<i64>>("last_used_at")
                    .map_err(|_| StoreError)?
                    .map(u64::try_from)
                    .transpose()
                    .map_err(|_| StoreError)?,
                revoked_at: r
                    .try_get::<_, Option<i64>>("revoked_at")
                    .map_err(|_| StoreError)?
                    .map(u64::try_from)
                    .transpose()
                    .map_err(|_| StoreError)?,
            })
        })
        .collect::<Result<Vec<_>, StoreError>>()?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(listed)
}

pub(super) async fn revoke(
    client: &mut impl PgConnect,
    id: Option<&str>,
    user_id: &str,
    now: u64,
) -> Result<u64, StoreError> {
    if !compat_table_present(client).await? {
        return Ok(0);
    }
    let now = i64::try_from(now).map_err(|_| StoreError)?;
    let tx = transaction(client).await?;
    // Same owner fence as issuance: serialize per owner and fence account
    // deletion, while remaining compatible with the reauthentication
    // sessions FK check. Recovery keeps users-first lock order through
    // commit, and its session UPDATE below takes no parent lock.
    let owners = tx
        .query_typed(
            "SELECT id FROM users WHERE id = $1 FOR NO KEY UPDATE",
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    if owners.len() != 1 {
        return Ok(0);
    }
    if id.is_none() {
        // Recovery closes the issuance session and compatibility keys in one
        // owner-serialized transaction; a pre-read session cannot mint after it.
        tx.query_typed(
            "UPDATE sessions SET revoked = TRUE WHERE user_id = $1",
            &[(&user_id, Type::TEXT)],
        )
        .await
        .map_err(|_| StoreError)?;
    }
    let rows = tx.query_typed(
        "UPDATE subsonic_credentials SET revoked_at = COALESCE(revoked_at, to_timestamp($3::bigint::double precision)) \
         WHERE user_id = $1 AND scope = 'subsonic' AND ($2::text IS NULL OR id = $2::text::uuid) RETURNING id",
        &[(&user_id, Type::TEXT), (&id, Type::TEXT), (&now, Type::INT8)],
    ).await.map_err(|_| StoreError)?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(rows.len() as u64)
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
#[path = "subsonic_pg_tests.rs"]
mod postgres_tests;
