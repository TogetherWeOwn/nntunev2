use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;

pub const MAGIC_LINK_TTL_SECS: u64 = 900;
pub const CHALLENGE_TTL_SECS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthError {
    Invalid,
    Misconfigured,
    RandomnessUnavailable,
}

impl std::fmt::Display for AuthError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AuthError::Invalid => write!(f, "check your email and try again"),
            AuthError::Misconfigured => write!(f, "authentication service unavailable"),
            AuthError::RandomnessUnavailable => write!(f, "service unavailable"),
        }
    }
}

impl From<crate::random::CryptoError> for AuthError {
    fn from(_: crate::random::CryptoError) -> Self {
        AuthError::RandomnessUnavailable
    }
}

fn random_b64url_32() -> Result<String, AuthError> {
    let bytes = crate::random::secure_random_bytes::<32>()?;
    Ok(crate::b64::encode(&bytes))
}

fn sha256_hex(s: &str) -> String {
    let digest = Sha256::digest(s.as_bytes());
    let mut out = String::with_capacity(64);
    for b in digest {
        out.push_str(&format!("{:02x}", b));
    }
    out
}

const MAGIC_RETURN_PATH_MAX_BYTES: usize = 2048;
const MAGIC_RETURN_BASE: &str = "https://nntune.com";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MagicLinkRecord {
    pub token_hash: String,
    pub user_id: String,
    pub email: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub used: bool,
    #[serde(default)]
    pub return_path: Option<String>,
}

pub fn normalize_magic_return_path(raw: &str) -> Option<String> {
    if !raw.starts_with('/')
        || raw.starts_with("//")
        || raw.starts_with("/\\")
        || raw.len() > MAGIC_RETURN_PATH_MAX_BYTES
        || raw.bytes().any(|b| b.is_ascii_control())
    {
        return None;
    }
    let base = url::Url::parse(MAGIC_RETURN_BASE).ok()?;
    let parsed = base.join(raw).ok()?;
    let path = parsed.path();
    // Check route aliases as the router sees them. Keep the original encoding for navigation.
    if parsed.origin() != base.origin()
        || path.split('%').skip(1).any(|part| {
            !part
                .as_bytes()
                .get(..2)
                .is_some_and(|pair| pair.iter().all(u8::is_ascii_hexdigit))
        })
    {
        return None;
    }
    let route = percent_encoding::percent_decode_str(path)
        .decode_utf8()
        .ok()?;
    let first = route.strip_prefix('/')?.split('/').next()?;
    if route.starts_with("/\\")
        || route.bytes().any(|b| b.is_ascii_control())
        || matches!(first, "" | "login" | "signup" | "auth" | "api" | "v1")
    {
        return None;
    }
    let out = match parsed.query() {
        Some(query) if !query.is_empty() => format!("{path}?{query}"),
        _ => path.to_string(),
    };
    (out.len() <= MAGIC_RETURN_PATH_MAX_BYTES).then_some(out)
}

pub fn hash_magic_token(token: &str) -> String {
    sha256_hex(token)
}

pub fn issue_magic_link(
    user_id: &str,
    email: &str,
    now: u64,
) -> Result<(String, MagicLinkRecord), AuthError> {
    issue_magic_link_with_return(user_id, email, None, now)
}

pub fn issue_magic_link_with_return(
    user_id: &str,
    email: &str,
    return_path: Option<&str>,
    now: u64,
) -> Result<(String, MagicLinkRecord), AuthError> {
    let token = random_b64url_32()?;
    let record = MagicLinkRecord {
        token_hash: sha256_hex(&token),
        user_id: user_id.to_string(),
        email: email.to_string(),
        issued_at: now,
        expires_at: now.saturating_add(MAGIC_LINK_TTL_SECS),
        used: false,
        return_path: return_path.and_then(normalize_magic_return_path),
    };
    Ok((token, record))
}

pub fn consume_magic_link(
    mut record: MagicLinkRecord,
    presented_token: &str,
    now: u64,
) -> Result<ConsumedMagicLink, AuthError> {
    let presented_hash = sha256_hex(presented_token);
    if presented_hash
        .as_bytes()
        .ct_eq(record.token_hash.as_bytes())
        .unwrap_u8()
        != 1
    {
        return Err(AuthError::Invalid);
    }
    if record.used {
        return Err(AuthError::Invalid);
    }
    if now < record.issued_at
        || now > record.expires_at
        || record.expires_at > record.issued_at.saturating_add(MAGIC_LINK_TTL_SECS)
    {
        return Err(AuthError::Invalid);
    }
    record.used = true;
    Ok(ConsumedMagicLink {
        user_id: record.user_id.clone(),
        used_record: record,
    })
}

#[derive(Debug, Clone)]
pub struct ConsumedMagicLink {
    pub user_id: String,
    pub used_record: MagicLinkRecord,
}

impl ConsumedMagicLink {
    pub fn into_record_for_replay_test(self) -> MagicLinkRecord {
        self.used_record
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyChallenge {
    pub id: String,
    pub rp_id: String,
    pub origin: String,
    pub issued_at: u64,
    pub expires_at: u64,
    pub consumed: bool,
}

pub fn new_registration_challenge(
    rp_id: &str,
    origin: &str,
    now: u64,
) -> Result<PasskeyChallenge, AuthError> {
    let parsed = url::Url::parse(origin).map_err(|_| AuthError::Misconfigured)?;
    let host = parsed.host_str().ok_or(AuthError::Misconfigured)?;
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let local = matches!(host, "localhost" | "127.0.0.1" | "::1");
    if !(parsed.scheme() == "https" || (parsed.scheme() == "http" && local))
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        // Require an actual serialized origin, not a URL that normalizes
        // away empty userinfo, a path, or other non-origin components.
        || origin != parsed.origin().ascii_serialization()
        || rp_id != host
        || (!local && !host.contains('.'))
    {
        return Err(AuthError::Misconfigured);
    }
    Ok(PasskeyChallenge {
        id: random_b64url_32()?,
        rp_id: rp_id.to_string(),
        origin: origin.to_string(),
        issued_at: now,
        expires_at: now.saturating_add(CHALLENGE_TTL_SECS),
        consumed: false,
    })
}

pub fn verify_and_consume_challenge(
    mut challenge: PasskeyChallenge,
    rp_id: &str,
    origin: &str,
    now: u64,
) -> Result<PasskeyChallenge, AuthError> {
    if challenge.consumed {
        return Err(AuthError::Invalid);
    }
    if now < challenge.issued_at
        || now > challenge.expires_at
        || challenge.expires_at > challenge.issued_at.saturating_add(CHALLENGE_TTL_SECS)
    {
        return Err(AuthError::Invalid);
    }
    if challenge
        .rp_id
        .as_bytes()
        .ct_eq(rp_id.as_bytes())
        .unwrap_u8()
        != 1
    {
        return Err(AuthError::Invalid);
    }
    if challenge
        .origin
        .as_bytes()
        .ct_eq(origin.as_bytes())
        .unwrap_u8()
        != 1
    {
        return Err(AuthError::Invalid);
    }
    challenge.consumed = true;
    Ok(challenge)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PasskeyCredential {
    pub cred_id_b64url: String,
    pub user_id: String,
    pub public_key: Vec<u8>,
    pub sign_count: u32,
    pub registered_at: u64,
}

pub const INVITE_KIND_ADMIN: &str = "admin";
pub const INVITE_KIND_MEMBER: &str = "member";

pub const INVITE_ISSUED_AUDIT_ACTION: &str = "invite.issued";
pub const INVITE_REDEEMED_AUDIT_ACTION: &str = "invite.redeemed";
pub const INVITE_REVOKED_AUDIT_ACTION: &str = "invite.revoked";

fn default_invite_kind() -> String {
    INVITE_KIND_ADMIN.to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InviteRecord {
    #[serde(default)]
    pub id: i64,
    pub code_hash: String,
    pub used: bool,
    pub created_at: u64,
    #[serde(default)]
    pub issued_by: Option<String>,
    #[serde(default = "default_invite_kind")]
    pub kind: String,
    #[serde(default)]
    pub email: Option<String>,
    #[serde(default)]
    pub expires_at: u64,
    #[serde(default)]
    pub redeemed_by: Option<String>,
    #[serde(default)]
    pub redeemed_at: Option<u64>,
    #[serde(default)]
    pub revoked_at: Option<u64>,
    #[serde(default)]
    pub revoked_by: Option<String>,
    #[serde(default)]
    pub window_id: Option<i64>,
    #[serde(default, skip_serializing)]
    pub issuer_email: Option<String>,
    #[serde(skip)]
    pub signup_checked_at: Option<u64>,
    #[serde(skip)]
    pub require_active_admin_issuer: bool,
    #[serde(skip)]
    pub owner_bootstrap: bool,
}

impl InviteRecord {
    pub fn new_issued(
        code_hash: String,
        issued_by: Option<String>,
        kind: &str,
        email: Option<String>,
        created_at: u64,
        expires_at: u64,
    ) -> Self {
        InviteRecord {
            id: 0,
            code_hash,
            used: false,
            created_at,
            issued_by,
            kind: kind.to_string(),
            email,
            expires_at,
            redeemed_by: None,
            redeemed_at: None,
            revoked_at: None,
            revoked_by: None,
            window_id: None,
            issuer_email: None,
            signup_checked_at: None,
            require_active_admin_issuer: false,
            owner_bootstrap: false,
        }
    }

    pub fn status(&self, now: u64) -> &'static str {
        match self.status_at(now) {
            InviteStatus::Redeemed => "redeemed",
            InviteStatus::Revoked => "revoked",
            InviteStatus::Expired => "expired",
            InviteStatus::Active => "active",
        }
    }

    fn status_at(&self, now: u64) -> InviteStatus {
        InviteStatus::at(
            now,
            self.expires_at,
            self.redeemed_at.is_some() || self.used,
            self.revoked_at.is_some(),
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum InviteStatus {
    Active,
    Redeemed,
    Revoked,
    Expired,
}

impl InviteStatus {
    pub(crate) fn at(now: u64, expires_at: u64, redeemed: bool, revoked: bool) -> Self {
        if redeemed {
            Self::Redeemed
        } else if revoked {
            Self::Revoked
        } else if expires_at <= now {
            Self::Expired
        } else {
            Self::Active
        }
    }
}

pub fn hash_invite_code(code: &str) -> String {
    sha256_hex(code)
}

#[derive(Debug, Clone, Copy)]
pub struct InviteRedemption<'a> {
    pub user_id: &'a str,
    pub email: &'a str,
    pub issuer_email: Option<&'a str>,
    pub now: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InviteProblem {
    Unknown,
    Redeemed,
    Revoked,
    Expired,
}

pub fn prepare_invite_redemption(
    record: InviteRecord,
    presented_code: &str,
    redemption: &InviteRedemption<'_>,
) -> Result<InviteRecord, AuthError> {
    prepare_signup_invite_redemption(record, presented_code, redemption)
        .map_err(|_| AuthError::Invalid)
}

pub(crate) fn prepare_signup_invite_redemption(
    mut record: InviteRecord,
    presented_code: &str,
    redemption: &InviteRedemption<'_>,
) -> Result<InviteRecord, InviteProblem> {
    let presented_hash = sha256_hex(presented_code);
    if presented_hash
        .as_bytes()
        .ct_eq(record.code_hash.as_bytes())
        .unwrap_u8()
        != 1
    {
        return Err(InviteProblem::Unknown);
    }
    if let Some(bound_email) = record.email.as_deref() {
        if !bound_email.eq_ignore_ascii_case(redemption.email) {
            return Err(InviteProblem::Unknown);
        }
    }
    if record.issued_by.as_deref() == Some(redemption.user_id) {
        return Err(InviteProblem::Unknown);
    }
    if let Some(issuer_email) = redemption.issuer_email {
        if issuer_email.eq_ignore_ascii_case(redemption.email) {
            return Err(InviteProblem::Unknown);
        }
    }
    match record.status_at(record.signup_checked_at.unwrap_or(redemption.now)) {
        InviteStatus::Active => {}
        InviteStatus::Redeemed => return Err(InviteProblem::Redeemed),
        InviteStatus::Revoked => return Err(InviteProblem::Revoked),
        InviteStatus::Expired => return Err(InviteProblem::Expired),
    }
    record.used = true;
    record.redeemed_by = Some(redemption.user_id.to_string());
    record.redeemed_at = Some(redemption.now);
    Ok(record)
}

pub fn generate_invite_code() -> Result<String, AuthError> {
    let bytes = crate::random::secure_random_bytes::<16>()?;
    Ok(crate::b64::encode(&bytes))
}

pub const INVITE_REDEMPTION_WINDOW_SECS: u64 = 300;
pub const INVITE_REDEMPTION_MAX_ATTEMPTS: u32 = 10;

pub const INVITE_EMAIL_WINDOW_SECS: u64 = 3_600;
pub const INVITE_EMAIL_MAX_ATTEMPTS: u32 = 5;

pub fn invite_attempt_retention_cutoff(now_secs: u64) -> u64 {
    now_secs.saturating_sub(INVITE_REDEMPTION_WINDOW_SECS)
}

pub fn invite_attempt_allowed(recent_attempt_secs: &[u64], now_secs: u64) -> bool {
    let in_window = recent_attempt_secs
        .iter()
        .filter(|ts| now_secs.saturating_sub(**ts) < INVITE_REDEMPTION_WINDOW_SECS)
        .count();
    in_window < INVITE_REDEMPTION_MAX_ATTEMPTS as usize
}

pub enum SingleUseClaim<'a> {
    MagicLink {
        record: &'a MagicLinkRecord,
        now: u64,
    },
    Challenge {
        record: &'a PasskeyChallenge,
        now: u64,
    },
    Invite {
        record: &'a InviteRecord,
    },
}

impl SingleUseClaim<'_> {
    pub fn statement(&self) -> &'static str {
        match self {
            Self::MagicLink { .. } => "UPDATE magic_link_tokens SET used = TRUE WHERE token_hash = $1 AND user_id = $2 AND email = $3 AND expires_at = $4 AND expires_at > $5 AND used = FALSE RETURNING token_hash",
            Self::Challenge { .. } => "UPDATE auth_challenges SET consumed = TRUE WHERE id = $1 AND rp_id = $2 AND origin = $3 AND expires_at = $4 AND expires_at > $5 AND consumed = FALSE RETURNING id",
            // SHARE (not KEY SHARE) conflicts with close's ends_at UPDATE.
            // Only project the wall clock after the lateral locking read;
            // materialization keeps the time predicates above that lock.
            Self::Invite { .. } => "WITH locked_invite AS MATERIALIZED (
                SELECT id, kind, window_id, expires_at, email, issued_by FROM invite_codes
                WHERE code_hash = $1 AND used = FALSE AND redeemed_at IS NULL AND revoked_at IS NULL
                FOR NO KEY UPDATE
            ), checked AS MATERIALIZED (
                SELECT i.id, i.kind, i.expires_at, w.starts_at, w.ends_at,
                       floor(extract(epoch FROM clock_timestamp()))::bigint AS live_now
                FROM locked_invite i
                LEFT JOIN LATERAL (
                    SELECT starts_at, ends_at FROM invite_windows
                    WHERE id = i.window_id AND i.kind = 'member'
                    FOR SHARE
                ) w ON TRUE
                WHERE (i.email IS NULL OR EXISTS (SELECT 1 FROM users WHERE id = $2 AND lower(email) = lower(i.email)))
                  AND NOT EXISTS (SELECT 1 FROM users issuer JOIN users redeemer ON lower(redeemer.email) = lower(issuer.email)
                                  WHERE issuer.id = i.issued_by AND redeemer.id = $2)
            ), claimed AS (
                UPDATE invite_codes SET used = TRUE, redeemed_by = $2,
                    redeemed_at = CASE WHEN checked.kind = 'member' THEN live_now ELSE $3 END
                FROM checked
                WHERE invite_codes.id = checked.id AND used = FALSE AND redeemed_at IS NULL AND revoked_at IS NULL
                  AND ((checked.kind = 'admin' AND checked.expires_at > GREATEST(live_now, $3)) OR (checked.kind = 'member'
                       AND starts_at <= live_now AND live_now < ends_at AND live_now < checked.expires_at))
                RETURNING invite_codes.id
            )
            SELECT NULL::bigint AS expired_id FROM claimed
            UNION ALL
            SELECT id FROM checked
            WHERE (kind = 'admin' AND expires_at <= live_now)
               OR (kind = 'member' AND starts_at <= live_now AND LEAST(expires_at, ends_at) <= live_now)",
        }
    }
}

pub trait SingleUseStore {
    fn claim(
        &self,
        candidate: SingleUseClaim<'_>,
    ) -> impl std::future::Future<Output = Result<u64, AuthError>>;
}

pub async fn consume_magic_link_atomically(
    record: MagicLinkRecord,
    presented_token: &str,
    now: u64,
    store: &impl SingleUseStore,
) -> Result<ConsumedMagicLink, AuthError> {
    let prepared = consume_magic_link(record, presented_token, now)?;
    if store
        .claim(SingleUseClaim::MagicLink {
            record: &prepared.used_record,
            now,
        })
        .await?
        != 1
    {
        return Err(AuthError::Invalid);
    }
    Ok(prepared)
}

pub async fn consume_challenge_atomically(
    challenge: PasskeyChallenge,
    rp_id: &str,
    origin: &str,
    now: u64,
    store: &impl SingleUseStore,
) -> Result<PasskeyChallenge, AuthError> {
    let prepared = verify_and_consume_challenge(challenge, rp_id, origin, now)?;
    if store
        .claim(SingleUseClaim::Challenge {
            record: &prepared,
            now,
        })
        .await?
        != 1
    {
        return Err(AuthError::Invalid);
    }
    Ok(prepared)
}

pub async fn consume_invite_atomically(
    record: InviteRecord,
    presented_code: &str,
    redemption: &InviteRedemption<'_>,
    store: &impl SingleUseStore,
) -> Result<InviteRecord, AuthError> {
    let prepared = prepare_invite_redemption(record, presented_code, redemption)?;
    if store
        .claim(SingleUseClaim::Invite { record: &prepared })
        .await?
        != 1
    {
        return Err(AuthError::Invalid);
    }
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magic_link_tokens_and_challenge_ids_are_random() {
        let (token_a, _) = issue_magic_link("u", "a@b.c", 0).expect("issue");
        let (token_b, _) = issue_magic_link("u", "a@b.c", 0).expect("issue");
        assert_ne!(token_a, token_b, "tokens must be unique per issue");
        let zero_token = crate::b64::encode(&[0u8; 32]);
        assert_ne!(token_a, zero_token);
        assert_ne!(token_b, zero_token);
        assert_eq!(
            crate::b64::decode(&token_a).expect("token decodes").len(),
            32,
            "exactly 256 bits of entropy"
        );

        let challenge_a =
            new_registration_challenge("nntune.example.com", "https://nntune.example.com", 0)
                .expect("challenge");
        let challenge_b =
            new_registration_challenge("nntune.example.com", "https://nntune.example.com", 0)
                .expect("challenge");
        assert_ne!(
            challenge_a.id, challenge_b.id,
            "challenge ids must be unique per ceremony"
        );
        assert_ne!(challenge_a.id, zero_token);
        assert_ne!(challenge_b.id, zero_token);
    }

    #[test]
    fn malformed_origin_is_misconfigured() {
        assert!(matches!(
            new_registration_challenge("nntune.example.com", "https://", 0),
            Err(AuthError::Misconfigured)
        ));
    }

    #[test]
    fn magic_return_path_accepts_member_pages_only() {
        for (input, expected) in [
            (
                "/track/0ed0bcfc-ffd4-5be3-8395-03d4708562f7",
                "/track/0ed0bcfc-ffd4-5be3-8395-03d4708562f7",
            ),
            ("/album/a1?track=2#notes", "/album/a1?track=2"),
            (
                "/browse/charts/songs?period=day",
                "/browse/charts/songs?period=day",
            ),
            ("/pricing?", "/pricing"),
            ("/%6cibrary", "/%6cibrary"),
            ("/login-help", "/login-help"),
        ] {
            assert_eq!(
                normalize_magic_return_path(input).as_deref(),
                Some(expected),
                "input={input:?}"
            );
        }

        let cjk60 = format!("/search?q={}", "%E9%9F%B3".repeat(60));
        let cjk100 = format!("/search?q={}&type=albums", "%E9%9F%B3".repeat(100));
        let exact_limit = format!("/search?q={}", "a".repeat(MAGIC_RETURN_PATH_MAX_BYTES - 10));
        let over_limit = format!("/search?q={}", "a".repeat(MAGIC_RETURN_PATH_MAX_BYTES - 9));
        let encoded_over_limit = format!("/search?q={}", "音".repeat(300));
        assert_eq!(
            normalize_magic_return_path(&cjk60).as_deref(),
            Some(cjk60.as_str())
        );
        assert_eq!(
            normalize_magic_return_path(&cjk100).as_deref(),
            Some(cjk100.as_str())
        );
        assert_eq!(
            normalize_magic_return_path(&exact_limit).as_deref(),
            Some(exact_limit.as_str())
        );
        assert_eq!(normalize_magic_return_path(&over_limit), None);
        assert_eq!(normalize_magic_return_path(&encoded_over_limit), None);

        let oversized = format!("/track/{}", "a".repeat(MAGIC_RETURN_PATH_MAX_BYTES));
        for rejected in [
            "",
            "track/x",
            "https://evil.example/",
            "javascript:alert(1)",
            "//evil.example",
            "///evil.example",
            "/\\evil.example",
            "/\t/evil.example",
            "/\n/evil.example",
            "/.//evil.example",
            "/x/..//evil.example",
            "//nntune.com@evil.example/",
            "//nntune.com/track/a",
            "/%2Fevil.example",
            "/%5cevil.example",
            "/track/%00",
            "/track/%zz",
            "/%6cogin",
            "/%61uth/magic",
            "/api%2Flibrary",
            "/",
            "/login",
            "/login?next=%2Flibrary",
            "/signup",
            "/auth/magic?token=x",
            "/api/library",
            "/v1/library",
            oversized.as_str(),
        ] {
            assert_eq!(
                normalize_magic_return_path(rejected),
                None,
                "rejected={rejected:?}"
            );
        }
    }

    #[test]
    fn invite_spent_by_a_deleted_account_stays_redeemed() {
        let now = 1_700_000_000;
        let mut record = InviteRecord::new_issued(
            hash_invite_code("INVITE-GONE"),
            Some("issuer".to_string()),
            INVITE_KIND_ADMIN,
            None,
            now - 60,
            now + 3_600,
        );
        record.used = true;
        record.redeemed_at = Some(now - 30);
        assert_eq!(record.status(now), "redeemed");
        let redemption = InviteRedemption {
            user_id: "user-next",
            email: "next@example.com",
            issuer_email: None,
            now,
        };
        assert_eq!(
            prepare_invite_redemption(record, "INVITE-GONE", &redemption).unwrap_err(),
            AuthError::Invalid
        );
    }

    #[test]
    fn invite_single_use() {
        let redemption = InviteRedemption {
            user_id: "user-new",
            email: "new@example.com",
            issuer_email: Some("issuer@example.com"),
            now: 1_700_000_000,
        };
        let record = InviteRecord::new_issued(
            hash_invite_code("INVITE-1"),
            Some("user-issuer".to_string()),
            INVITE_KIND_ADMIN,
            None,
            1_699_999_000,
            1_700_100_000,
        );
        let spent = prepare_invite_redemption(record, "INVITE-1", &redemption).unwrap();
        assert!(spent.used);
        assert_eq!(spent.redeemed_by.as_deref(), Some("user-new"));
        assert_eq!(spent.redeemed_at, Some(redemption.now));
        assert!(
            prepare_invite_redemption(spent, "INVITE-1", &redemption).is_err(),
            "a prepared-spent record never prepares twice"
        );
    }

    #[test]
    fn invite_prepare_refuses_every_invalid_class_with_one_error() {
        let now = 1_700_000_000u64;
        let redemption = InviteRedemption {
            user_id: "user-new",
            email: "new@example.com",
            issuer_email: Some("issuer@example.com"),
            now,
        };
        let base = || {
            InviteRecord::new_issued(
                hash_invite_code("INVITE-2"),
                Some("user-issuer".to_string()),
                INVITE_KIND_ADMIN,
                None,
                now - 100,
                now + 100,
            )
        };
        assert_eq!(
            prepare_invite_redemption(base(), "WRONG", &redemption),
            Err(AuthError::Invalid)
        );
        let mut expired = base();
        expired.expires_at = now + 1;
        expired.signup_checked_at = Some(now + 1);
        assert_eq!(
            prepare_invite_redemption(expired, "INVITE-2", &redemption),
            Err(AuthError::Invalid)
        );
        let mut revoked = base();
        revoked.revoked_at = Some(now - 1);
        assert_eq!(
            prepare_invite_redemption(revoked, "INVITE-2", &redemption),
            Err(AuthError::Invalid)
        );
        let mut spent = base();
        spent.redeemed_at = Some(now - 1);
        assert_eq!(
            prepare_invite_redemption(spent, "INVITE-2", &redemption),
            Err(AuthError::Invalid)
        );
        let mut bound = base();
        bound.email = Some("other@example.com".to_string());
        assert_eq!(
            prepare_invite_redemption(bound, "INVITE-2", &redemption),
            Err(AuthError::Invalid)
        );
        let mut bound_ok = base();
        bound_ok.email = Some("NEW@example.com".to_string());
        bound_ok.expires_at = now;
        bound_ok.signup_checked_at = Some(now - 1);
        assert!(prepare_invite_redemption(bound_ok, "INVITE-2", &redemption).is_ok());
        let self_redemption = InviteRedemption {
            email: "Issuer@Example.com",
            ..redemption
        };
        assert_eq!(
            prepare_invite_redemption(base(), "INVITE-2", &self_redemption),
            Err(AuthError::Invalid)
        );
        let same_row = InviteRedemption {
            user_id: "user-issuer",
            email: "different@example.com",
            issuer_email: None,
            now,
        };
        assert_eq!(
            prepare_invite_redemption(base(), "INVITE-2", &same_row),
            Err(AuthError::Invalid)
        );
    }

    #[test]
    fn invite_codes_are_128_bit_random() {
        let a = generate_invite_code().expect("issue");
        let b = generate_invite_code().expect("issue");
        for code in [&a, &b] {
            assert_eq!(code.len(), 22, "16 bytes encode to 22 unpadded chars");
            assert!(
                code.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'),
                "url-safe alphabet only: {code:?}"
            );
            assert_eq!(
                crate::b64::decode(code)
                    .expect("generated code decodes")
                    .len(),
                16,
                "exactly 128 bits of entropy"
            );
            assert_eq!(hash_invite_code(code).len(), 64);
        }
        assert_ne!(a, b, "codes must be unique per generation");
    }
}
