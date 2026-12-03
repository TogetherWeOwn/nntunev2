//! Worker runtime for the generic music source (161q). Dormant: the source
//! exists only when `REQUEST_FULFILMENT_ENABLED` is exactly `"1"` and the
//! Worker secrets `MUSIC_SOURCE_BASE_URL` and `MUSIC_SOURCE_API_KEY` are set
//! and valid. Nothing here logs the key or the URL. The Worker HTTP
//! transport arrives with the first caller.

use nntune_music_source::MusicSourceConfig;

pub const FLAG_VAR: &str = "REQUEST_FULFILMENT_ENABLED";
pub const BASE_URL_SECRET: &str = "MUSIC_SOURCE_BASE_URL";
pub const API_KEY_SECRET: &str = "MUSIC_SOURCE_API_KEY";

/// Why the source is unavailable. Fixed codes only, never a setting value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceUnavailable {
    Disabled,
    Unconfigured,
    InvalidConfig,
}

impl SourceUnavailable {
    pub fn code(self) -> &'static str {
        match self {
            Self::Disabled => "request_fulfilment_disabled",
            Self::Unconfigured => "music_source_unconfigured",
            Self::InvalidConfig => "music_source_invalid_config",
        }
    }
}

/// The pure gate over the three raw settings.
pub fn source_config(
    flag: Option<&str>,
    base_url: Option<&str>,
    api_key: Option<&str>,
) -> Result<MusicSourceConfig, SourceUnavailable> {
    if flag != Some("1") {
        return Err(SourceUnavailable::Disabled);
    }
    let base_url = base_url.filter(|s| !s.is_empty());
    let api_key = api_key.filter(|s| !s.is_empty());
    let (Some(base_url), Some(api_key)) = (base_url, api_key) else {
        return Err(SourceUnavailable::Unconfigured);
    };
    MusicSourceConfig::from_settings(base_url, api_key)
        .map_err(|_| SourceUnavailable::InvalidConfig)
}

/// Reads the gate from the Worker environment. The provider settings are
/// read only once the flag is on, so a retained secret stays untouched while
/// the feature is off.
pub fn source_config_from_env(env: &worker::Env) -> Result<MusicSourceConfig, SourceUnavailable> {
    let flag = env.var(FLAG_VAR).ok().map(|v| v.to_string());
    if flag.as_deref() != Some("1") {
        return Err(SourceUnavailable::Disabled);
    }
    let base_url = env.secret(BASE_URL_SECRET).ok().map(|v| v.to_string());
    let api_key = env.secret(API_KEY_SECRET).ok().map(|v| v.to_string());
    source_config(flag.as_deref(), base_url.as_deref(), api_key.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "https://source.example.com";

    #[test]
    fn stays_off_unless_the_flag_is_exactly_one() {
        for flag in [None, Some(""), Some("0"), Some("true"), Some(" 1")] {
            assert_eq!(
                source_config(flag, Some(URL), Some("k")).unwrap_err(),
                SourceUnavailable::Disabled
            );
        }
    }

    #[test]
    fn needs_both_url_and_key() {
        for (url, key) in [
            (None, Some("k")),
            (Some(URL), None),
            (Some(""), Some("k")),
            (Some(URL), Some("")),
        ] {
            assert_eq!(
                source_config(Some("1"), url, key).unwrap_err(),
                SourceUnavailable::Unconfigured
            );
        }
    }

    #[test]
    fn refuses_a_non_https_base_url() {
        assert_eq!(
            source_config(Some("1"), Some("http://source.example.com"), Some("k")).unwrap_err(),
            SourceUnavailable::InvalidConfig
        );
    }

    #[test]
    fn builds_the_config_when_switched_on() {
        let key = "key-value-never-shown";
        let config =
            source_config(Some("1"), Some("https://source.example.com/"), Some(key)).unwrap();
        assert_eq!(config.base_url(), URL);
        let shown = format!("{config:?}");
        assert!(!shown.contains(key) && !shown.contains("source.example.com"));
    }
}
