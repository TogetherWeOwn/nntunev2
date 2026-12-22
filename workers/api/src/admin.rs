pub const ROLE_MEMBER: &str = "member";
pub const ROLE_ADMIN: &str = "admin";

pub fn parse_role(raw: &str) -> Option<&'static str> {
    match raw {
        ROLE_MEMBER => Some(ROLE_MEMBER),
        ROLE_ADMIN => Some(ROLE_ADMIN),
        _ => None,
    }
}

pub fn is_admin_role(stored: Option<&str>) -> bool {
    stored == Some(ROLE_ADMIN)
}

pub const ROLE_CHANGED_AUDIT_ACTION: &str = "user.role_changed";

pub const API_PLAYBACK_APPROVED_AUDIT_ACTION: &str = "api_playback.approved";
pub const API_PLAYBACK_REVOKED_AUDIT_ACTION: &str = "api_playback.revoked";

pub const SETTINGS_CHANGED_AUDIT_ACTION: &str = "settings.changed";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingKey {
    InviteDefaultExpiryDays,
    InviteMemberMinPaidMonths,
    InviteMemberPerWindow,
    LyricsEnabled,
    TurnstileSignin,
    TurnstilePlay,
    DbscEnabled,
    ApiPlaybackApprovalRequired,
    RippingDetector,
}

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

    pub fn parse(raw: &str) -> Option<SettingKey> {
        ALL_SETTING_KEYS
            .iter()
            .copied()
            .find(|key| key.as_str() == raw)
    }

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

    pub fn needs_turnstile(self) -> bool {
        matches!(
            self,
            SettingKey::TurnstileSignin | SettingKey::TurnstilePlay
        )
    }

    pub fn validate(self, value: u32) -> Option<u32> {
        let (min, max) = self.bounds();
        (min..=max).contains(&value).then_some(value)
    }

    pub fn parse_stored(self, stored: &str) -> Option<u32> {
        if stored.is_empty()
            || !stored.bytes().all(|b| b.is_ascii_digit())
            || (stored.len() > 1 && stored.starts_with('0'))
        {
            return None;
        }
        stored.parse::<u32>().ok().and_then(|v| self.validate(v))
    }

    pub fn render(value: u32) -> String {
        value.to_string()
    }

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
    fn role_parse_rejects_case_and_whitespace_variants() {
        assert_eq!(parse_role("admin"), Some(ROLE_ADMIN));
        assert_eq!(parse_role("member"), Some(ROLE_MEMBER));
        for lookalike in ["Admin", "ADMIN", " admin", "admin ", "admin\n", ""] {
            assert_eq!(parse_role(lookalike), None, "{lookalike:?}");
        }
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
        assert_eq!(key.parse_stored("45"), None);
        assert_eq!(key.parse_stored("99999999999999999999"), None);
        assert_eq!(key.resolve(Some("junk")), None);
        assert_eq!(key.resolve(Some("14")), Some(14));
    }
}
