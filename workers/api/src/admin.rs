//! Admin foundation vocabulary: user roles and the typed `app_settings`
//! keys (migration 0028). Pure decisions only — no DB, no clock — so the
//! guard, the handlers and the settings accessors share one definition
//! of what a role or a setting value may be.
//!
//! Roles are read fresh from `users.role` on every admin request; nothing
//! here is ever minted into a session token. Setting values are stored
//! as decimal strings in `app_settings.value`; this module owns the
//! parse, the bounds and the built-in default used when a row is absent
//! (a database that predates the seed behaves exactly like the seed).

/// The only two role values `users.role` may hold (CHECK constraint in
/// migration 0028). Anything else read back from the DB is not an admin.
pub const ROLE_MEMBER: &str = "member";
pub const ROLE_ADMIN: &str = "admin";

/// Exact-match role parse for request bodies: unknown, case or
/// whitespace variants reject — the allowlist never trims or folds.
pub fn parse_role(raw: &str) -> Option<&'static str> {
    match raw {
        ROLE_MEMBER => Some(ROLE_MEMBER),
        ROLE_ADMIN => Some(ROLE_ADMIN),
        _ => None,
    }
}

/// True iff a stored `users.role` value grants admin. A missing row
/// (`None`) or an unrecognized value never does.
pub fn is_admin_role(stored: Option<&str>) -> bool {
    stored == Some(ROLE_ADMIN)
}

/// Audit action for an admin-driven role change (actor in `user_id`,
/// target in `subject_user_id`, old-to-new in `details`).
pub const ROLE_CHANGED_AUDIT_ACTION: &str = "user.role_changed";

/// Audit actions for an admin approving or revoking a member's API-key
/// playback (actor in `user_id`, member in `subject_user_id`).
pub const API_PLAYBACK_APPROVED_AUDIT_ACTION: &str = "api_playback.approved";
pub const API_PLAYBACK_REVOKED_AUDIT_ACTION: &str = "api_playback.revoked";

/// Audit action for an admin-driven settings write (old-to-new in
/// `details`).
pub const SETTINGS_CHANGED_AUDIT_ACTION: &str = "settings.changed";

/// One typed `app_settings` key. The set is closed: a key outside this
/// enum is not writable (or readable) through the admin API, so the
/// table cannot grow untyped free-form entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKey {
    /// Days an issued invite stays redeemable when the issuer does not
    /// pick an expiry.
    InviteDefaultExpiryDays,
    /// Cumulative paid months a member needs before they may issue
    /// member invites (post-M1; key reserved and seeded now).
    InviteMemberMinPaidMonths,
    /// Member invites issuable per member per invite window (post-M1;
    /// key reserved and seeded now).
    InviteMemberPerWindow,
    /// Global lyrics switch. Defaults off until release admission.
    LyricsEnabled,
    /// Turnstile challenge at sign-in. Defaults off.
    TurnstileSignin,
    /// Turnstile challenge at play start. Defaults off.
    TurnstilePlay,
    /// Chrome device-bound sessions at sign-in. Defaults off.
    DbscEnabled,
    /// While on, a member's API key starts plays only once an admin approved
    /// that member (`api_playback_approvals`). Defaults off.
    ApiPlaybackApprovalRequired,
    /// Record per-play listening signals for the log-only ripping detector.
    /// Defaults off.
    RippingDetector,
}

/// Every typed key, in stable display order.
pub const ALL_SETTING_KEYS: &[SettingKey] = &[
    SettingKey::InviteDefaultExpiryDays,
    SettingKey::InviteMemberMinPaidMonths,
    SettingKey::InviteMemberPerWindow,
    SettingKey::LyricsEnabled,
    SettingKey::TurnstileSignin,
    SettingKey::TurnstilePlay,
    SettingKey::DbscEnabled,
    SettingKey::ApiPlaybackApprovalRequired,
    SettingKey::RippingDetector,
];

impl SettingKey {
    pub fn as_str(self) -> &'static str {
        match self {
            SettingKey::InviteDefaultExpiryDays => "invite_default_expiry_days",
            SettingKey::InviteMemberMinPaidMonths => "invite_member_min_paid_months",
            SettingKey::InviteMemberPerWindow => "invite_member_per_window",
            SettingKey::LyricsEnabled => "lyrics_enabled",
            SettingKey::TurnstileSignin => "turnstile_signin_enabled",
            SettingKey::TurnstilePlay => "turnstile_play_enabled",
            SettingKey::DbscEnabled => "dbsc_enabled",
            SettingKey::ApiPlaybackApprovalRequired => "api_playback_approval_required",
            SettingKey::RippingDetector => "ripping_detector",
        }
    }

    /// Exact-match key parse for request paths.
    pub fn parse(raw: &str) -> Option<SettingKey> {
        ALL_SETTING_KEYS
            .iter()
            .copied()
            .find(|key| key.as_str() == raw)
    }

    /// Value used when no `app_settings` row exists yet. Matches the
    /// migration 0028 seed, so a pre-seed database behaves identically.
    pub fn default_value(self) -> u32 {
        match self {
            SettingKey::InviteDefaultExpiryDays => 7,
            SettingKey::InviteMemberMinPaidMonths => 3,
            SettingKey::InviteMemberPerWindow => 2,
            SettingKey::LyricsEnabled => 1,
            SettingKey::TurnstileSignin | SettingKey::TurnstilePlay => 0,
            SettingKey::DbscEnabled => 0,
            SettingKey::ApiPlaybackApprovalRequired => 0,
            SettingKey::RippingDetector => 0,
        }
    }

    /// Inclusive bounds for a written value. Invite expiry mirrors the
    /// per-invite 1-30 day admin range; the member-invite knobs accept
    /// 0 (feature effectively closed / no wait) up to generous caps.
    fn bounds(self) -> (u32, u32) {
        match self {
            SettingKey::InviteDefaultExpiryDays => (1, 30),
            SettingKey::InviteMemberMinPaidMonths => (0, 600),
            SettingKey::InviteMemberPerWindow => (0, 10_000),
            SettingKey::LyricsEnabled
            | SettingKey::TurnstileSignin
            | SettingKey::TurnstilePlay
            | SettingKey::DbscEnabled
            | SettingKey::ApiPlaybackApprovalRequired
            | SettingKey::RippingDetector => (0, 1),
        }
    }

    /// True for the two Turnstile switches, which need the Worker's
    /// Turnstile keys before they may be turned on.
    pub fn needs_turnstile(self) -> bool {
        matches!(
            self,
            SettingKey::TurnstileSignin | SettingKey::TurnstilePlay
        )
    }

    /// Validate a candidate value from a request body.
    pub fn validate(self, value: u32) -> Option<u32> {
        let (min, max) = self.bounds();
        (min..=max).contains(&value).then_some(value)
    }

    /// Parse a stored decimal string. Strict: digits only, no sign, no
    /// whitespace, no leading-zero or overflow games — and the result
    /// must satisfy the same bounds as a fresh write, so a hand-edited
    /// row outside the range fails closed instead of being honored.
    pub fn parse_stored(self, stored: &str) -> Option<u32> {
        if stored.is_empty()
            || !stored.bytes().all(|b| b.is_ascii_digit())
            || (stored.len() > 1 && stored.starts_with('0'))
        {
            return None;
        }
        stored.parse::<u32>().ok().and_then(|v| self.validate(v))
    }

    /// The stored representation of an already-validated value.
    pub fn render(value: u32) -> String {
        value.to_string()
    }

    /// Resolve the effective value: a present row must parse (a corrupt
    /// row is an error, never a silent default); an absent row yields
    /// the built-in default.
    pub fn resolve(self, stored: Option<&str>) -> Option<u32> {
        match stored {
            Some(raw) => self.parse_stored(raw),
            None => Some(self.default_value()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_exact_admin_value_grants_admin() {
        assert!(is_admin_role(Some("admin")));
        assert!(!is_admin_role(Some("member")));
        assert!(!is_admin_role(Some("Admin")));
        assert!(!is_admin_role(Some("")));
        assert!(!is_admin_role(None));
    }

    #[test]
    fn setting_keys_round_trip_and_reject_lookalikes() {
        for key in ALL_SETTING_KEYS {
            assert_eq!(SettingKey::parse(key.as_str()), Some(*key));
        }
        assert_eq!(SettingKey::parse("invite_default_expiry_day"), None);
        assert_eq!(SettingKey::parse("INVITE_DEFAULT_EXPIRY_DAYS"), None);
        assert_eq!(SettingKey::parse(""), None);
    }

    #[test]
    fn stored_parse_is_strict_decimal_within_bounds() {
        let key = SettingKey::InviteDefaultExpiryDays;
        assert_eq!(key.parse_stored("7"), Some(7));
        assert_eq!(key.parse_stored("07"), None);
        assert_eq!(key.parse_stored(" 7"), None);
        assert_eq!(key.parse_stored("7 "), None);
        assert_eq!(key.parse_stored("+7"), None);
        assert_eq!(key.parse_stored("-1"), None);
        assert_eq!(key.parse_stored("7.0"), None);
        assert_eq!(key.parse_stored(""), None);
        // Out-of-bounds stored values fail closed, like corrupt ones.
        assert_eq!(key.parse_stored("45"), None);
        assert_eq!(key.parse_stored("99999999999999999999"), None);
        assert_eq!(key.resolve(Some("junk")), None);
        assert_eq!(key.resolve(Some("14")), Some(14));
    }
}
