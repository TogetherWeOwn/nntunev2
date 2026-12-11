//! Day-1 extraction uses the `VISIONOS` client: per host research
//! (2026-10-21, live tests) it returns plain non-SABR stream URLs with no
//! PO token and no `n` parameter. Profile values are pinned to the
//! `youtubei.js` `Constants.CLIENTS.VISIONOS` table (verified 2026-10-21
//! against upstream `main`).

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientProfile {
    pub name: &'static str,
    pub version: &'static str,
    pub user_agent: &'static str,
    pub client_name_id: &'static str,
    pub platform: &'static str,
    pub device_make: Option<&'static str>,
    pub device_model: Option<&'static str>,
    pub os_name: Option<&'static str>,
    pub os_version: Option<&'static str>,
}

/// The VISIONOS profile (`youtubei.js` `Constants.CLIENTS.VISIONOS`).
pub const VISIONOS: ClientProfile = ClientProfile {
    name: "VISIONOS",
    version: "1.02",
    user_agent: "Mozilla/5.0 (Macintosh; Intel Mac OS X 15_7_3) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/26.0 Safari/605.1.15",
    client_name_id: "101",
    platform: "MOBILE",
    device_make: Some("Apple"),
    device_model: Some("RealityDevice17,1"),
    os_name: Some("visionOS"),
    os_version: Some("26.5.23O471"),
};

pub const CLIENT_ORDER: &[ClientProfile] = &[VISIONOS];

pub const INNERTUBE_HOST: &str = "www.youtube.com";

pub fn player_url(host: &str, api_key: &str) -> Option<String> {
    if !host.eq_ignore_ascii_case(INNERTUBE_HOST) || !is_url_token(api_key) {
        return None;
    }
    Some(format!(
        "https://{INNERTUBE_HOST}/youtubei/v1/player?key={api_key}&prettyPrint=false"
    ))
}

pub(crate) fn is_url_token(value: &str) -> bool {
    let valid = |ch: char| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_');
    !value.is_empty() && value.chars().all(valid)
}

pub(crate) fn is_video_id(value: &str) -> bool {
    value.len() == 11 && is_url_token(value)
}

pub fn player_body(profile: &ClientProfile, video_id: &str) -> Option<serde_json::Value> {
    if !is_video_id(video_id) {
        return None;
    }
    let mut client = serde_json::Map::from_iter([
        ("clientName".to_string(), profile.name.into()),
        ("clientVersion".to_string(), profile.version.into()),
        ("platform".to_string(), profile.platform.into()),
        ("clientScreen".to_string(), "WATCH".into()),
        ("hl".to_string(), "en".into()),
        ("gl".to_string(), "US".into()),
    ]);
    for (key, value) in [
        ("deviceMake", profile.device_make),
        ("deviceModel", profile.device_model),
        ("osName", profile.os_name),
        ("osVersion", profile.os_version),
    ] {
        if let Some(value) = value {
            client.insert(key.to_string(), value.into());
        }
    }
    Some(serde_json::json!({
        "context": {"client": client},
        "videoId": video_id,
        "contentCheckOk": true,
        "racyCheckOk": true,
    }))
}
