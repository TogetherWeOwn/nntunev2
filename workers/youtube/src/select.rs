use crate::{client::is_video_id, player::StreamFormat};

pub const DURATION_TOLERANCE_SECS: u64 = 5;

pub const SELECTION_TTL_SECS: u64 = 30 * 24 * 3600;

pub const METADATA_TTL_SECS: u64 = 7 * 24 * 3600;

/// Preferred audio itag: Opus, expected for non-premium extractions.
pub const PREFERRED_AUDIO_ITAG: i64 = 251;

const OFFICIAL_ARTIST_BADGE: &str = "OFFICIAL_ARTIST_BADGE";

/// Verified-channel badge icon type on music shelves. Badge shapes vary
/// by shelf; confirm against live YTM search responses during the
/// measurement run.
const VERIFIED_BADGE: &str = "CHECK_CIRCLE_THICK";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MusicVideoType {
    Omv,
    Atv,
    Other(String),
    Unknown,
}

pub fn parse_music_video_type(config: &serde_json::Value) -> MusicVideoType {
    match config
        .get("musicVideoType")
        .and_then(serde_json::Value::as_str)
    {
        Some("MUSIC_VIDEO_TYPE_OMV") => MusicVideoType::Omv,
        Some("MUSIC_VIDEO_TYPE_ATV") => MusicVideoType::Atv,
        Some(other) => MusicVideoType::Other(other.to_string()),
        None => MusicVideoType::Unknown,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchCandidate {
    pub video_id: String,
    pub channel_id: Option<String>,
    pub music_video_type: MusicVideoType,
    pub official_artist: bool,
    pub verified: bool,
    pub duration_secs: Option<u64>,
}

pub fn parse_search_candidate(item: &serde_json::Value) -> Option<SearchCandidate> {
    let renderer = item
        .get("musicResponsiveListItemRenderer")
        .or_else(|| item.get("musicTwoRowItemRenderer"))
        .unwrap_or(item);
    let watch = renderer.get("navigationEndpoint")?.get("watchEndpoint")?;
    let endpoint_id = watch.get("videoId");
    let playlist_id = renderer
        .get("playlistItemData")
        .and_then(|data| data.get("videoId"));
    let video_id = endpoint_id.or(playlist_id)?.as_str()?;
    if !is_video_id(video_id) || playlist_id.is_some_and(|id| id.as_str() != Some(video_id)) {
        return None;
    }
    let music_video_type = watch
        .get("watchEndpointMusicConfig")
        .map(parse_music_video_type)
        .unwrap_or(MusicVideoType::Unknown);
    let badges = badge_icon_types(renderer);
    Some(SearchCandidate {
        video_id: video_id.to_string(),
        channel_id: channel_from_runs(renderer),
        music_video_type,
        official_artist: badges.contains(&OFFICIAL_ARTIST_BADGE),
        verified: badges.contains(&VERIFIED_BADGE),
        duration_secs: duration_from_renderer(renderer),
    })
}

fn channel_from_runs(renderer: &serde_json::Value) -> Option<String> {
    let mut channels = renderer
        .get("flexColumns")?
        .as_array()?
        .iter()
        .filter_map(|column| {
            column
                .get("musicResponsiveListItemFlexColumnRenderer")?
                .get("text")?
                .get("runs")?
                .as_array()
        })
        .flat_map(|runs| runs.iter())
        .filter_map(|run| {
            run.get("navigationEndpoint")?
                .get("browseEndpoint")?
                .get("browseId")?
                .as_str()
        })
        .filter(|id| id.starts_with("UC"));
    let first = channels.next()?;
    channels.all(|id| id == first).then(|| first.to_string())
}

fn badge_icon_types(renderer: &serde_json::Value) -> Vec<&str> {
    let mut icons = Vec::new();
    for key in ["badges", "subtitleBadges"] {
        if let Some(list) = renderer.get(key).and_then(serde_json::Value::as_array) {
            icons.extend(list.iter().filter_map(|badge| {
                badge
                    .get("musicInlineBadgeRenderer")?
                    .get("icon")?
                    .get("iconType")?
                    .as_str()
            }));
        }
    }
    if let Some(list) = renderer
        .get("ownerBadges")
        .and_then(serde_json::Value::as_array)
    {
        icons.extend(list.iter().filter_map(|badge| {
            badge
                .get("metadataBadgeRenderer")?
                .get("icon")?
                .get("iconType")?
                .as_str()
        }));
    }
    icons
}

fn column_texts<'a>(
    renderer: &'a serde_json::Value,
    columns_key: &str,
    column_renderer_key: &str,
) -> Vec<&'a str> {
    let mut texts = Vec::new();
    if let Some(columns) = renderer
        .get(columns_key)
        .and_then(serde_json::Value::as_array)
    {
        for column in columns {
            if let Some(runs) = column
                .get(column_renderer_key)
                .and_then(|column| column.get("text"))
                .and_then(|text| text.get("runs"))
                .and_then(serde_json::Value::as_array)
            {
                texts.extend(
                    runs.iter()
                        .filter_map(|run| run.get("text").and_then(serde_json::Value::as_str)),
                );
            }
        }
    }
    texts
}

fn duration_from_renderer(renderer: &serde_json::Value) -> Option<u64> {
    let fixed = column_texts(
        renderer,
        "fixedColumns",
        "musicResponsiveListItemFixedColumnRenderer",
    );
    let mut durations = fixed.into_iter().filter_map(parse_duration);
    if let Some(first) = durations.next() {
        return durations.all(|duration| duration == first).then_some(first);
    }
    let flex = column_texts(
        renderer,
        "flexColumns",
        "musicResponsiveListItemFlexColumnRenderer",
    );
    let mut clocks = flex
        .into_iter()
        .filter(|text| text.contains(':'))
        .filter_map(parse_duration);
    let first = clocks.next()?;
    clocks.all(|duration| duration == first).then_some(first)
}

pub fn parse_duration(text: &str) -> Option<u64> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let parts: Vec<&str> = text.splitn(4, ':').collect();
    if parts.len() > 3 {
        return None;
    }
    let mut total = 0u64;
    for (index, part) in parts.iter().enumerate() {
        let unit: u64 = part.parse().ok()?;
        if part.starts_with('+') || (index > 0 && (part.len() != 2 || unit >= 60)) {
            return None;
        }
        total = total.checked_mul(60)?.checked_add(unit)?;
    }
    Some(total)
}

#[derive(Debug, Clone, Copy)]
pub struct SelectionPolicy<'a> {
    pub allowed_channels: &'a [&'a str],
    pub denylisted_videos: &'a [&'a str],
    pub denylisted_channels: &'a [&'a str],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    WrongType,
    InvalidVideoId,
    ChannelNotAllowed,
    MissingBadge,
    DurationMismatch,
    Denylisted,
}

pub fn gate_candidate(
    candidate: &SearchCandidate,
    expected_duration_secs: Option<u64>,
    policy: &SelectionPolicy,
) -> Result<(), Rejection> {
    if !matches!(
        candidate.music_video_type,
        MusicVideoType::Omv | MusicVideoType::Atv
    ) {
        return Err(Rejection::WrongType);
    }
    if !is_video_id(&candidate.video_id) {
        return Err(Rejection::InvalidVideoId);
    }
    if policy
        .denylisted_videos
        .contains(&candidate.video_id.as_str())
    {
        return Err(Rejection::Denylisted);
    }
    if let Some(channel) = candidate.channel_id.as_deref() {
        if policy.denylisted_channels.contains(&channel) {
            return Err(Rejection::Denylisted);
        }
        if !policy.allowed_channels.contains(&channel) {
            return Err(Rejection::ChannelNotAllowed);
        }
    } else {
        return Err(Rejection::ChannelNotAllowed);
    }
    if !(candidate.official_artist || candidate.verified) {
        return Err(Rejection::MissingBadge);
    }
    match (candidate.duration_secs, expected_duration_secs) {
        (Some(have), Some(want)) if have.abs_diff(want) <= DURATION_TOLERANCE_SECS => Ok(()),
        _ => Err(Rejection::DurationMismatch),
    }
}

pub fn select_omv<'a>(
    counterpart: Option<&'a SearchCandidate>,
    candidates: &'a [SearchCandidate],
    expected_duration_secs: Option<u64>,
    policy: &SelectionPolicy,
) -> Option<&'a SearchCandidate> {
    if let Some(verified) = counterpart.filter(|c| {
        c.music_video_type == MusicVideoType::Omv
            && gate_candidate(c, expected_duration_secs, policy).is_ok()
    }) {
        return Some(verified);
    }
    candidates.iter().find(|c| {
        c.music_video_type == MusicVideoType::Omv
            && gate_candidate(c, expected_duration_secs, policy).is_ok()
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExternalHintSource {
    MusicBrainzLink,
    WikidataP1651,
    Imvdb,
}

pub fn admit_external_hint(
    _source: &ExternalHintSource,
    liveness_ok: bool,
    omv_reverified: bool,
) -> bool {
    liveness_ok && omv_reverified
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioSource {
    Atv,
    Omv,
}

pub fn select_audio_format(formats: &[StreamFormat], source: AudioSource) -> Option<&StreamFormat> {
    if !matches!(source, AudioSource::Atv) {
        return None;
    }
    let mut best: Option<&StreamFormat> = None;
    let mut best_bitrate = 0u64;
    for format in formats {
        let opus = format.mime.as_deref().and_then(opus_audio).unwrap_or(false);
        if !opus || !format.has_plain_url() {
            continue;
        }
        if format.itag == PREFERRED_AUDIO_ITAG {
            return Some(format);
        }
        let bitrate = format.bitrate.unwrap_or(0);
        if best.is_none() || bitrate > best_bitrate {
            best = Some(format);
            best_bitrate = bitrate;
        }
    }
    best
}

fn opus_audio(mime: &str) -> Option<bool> {
    let (media_type, parameters) = mime.split_once(';')?;
    let (kind, subtype) = media_type.trim().split_once('/')?;
    let (name, value) = parameters.split_once('=')?;
    Some(
        kind.eq_ignore_ascii_case("audio")
            && crate::client::is_url_token(subtype)
            && name.trim().eq_ignore_ascii_case("codecs")
            && matches!(value.trim(), "opus" | "\"opus\""),
    )
}

pub fn selection_cache_key(mbid: &str, isrc: &str) -> String {
    format!("yt:sel:{mbid}:{isrc}")
}

pub fn metadata_cache_key(video_id: &str) -> String {
    format!("yt:meta:{video_id}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::player::StreamFormat;
    use serde_json::json;

    fn omv_item() -> serde_json::Value {
        json!({
            "musicResponsiveListItemRenderer": {
                "playlistItemData": {"videoId": "abcdefghijk"},
                "flexColumns": [
                    {"musicResponsiveListItemFlexColumnRenderer": {
                        "text": {"runs": [{"text": "Song Title"}]}
                    }},
                    {"musicResponsiveListItemFlexColumnRenderer": {
                        "text": {"runs": [
                            {"text": "Artist Name",
                             "navigationEndpoint": {"browseEndpoint": {"browseId": "UCchannel12345678901234"}}},
                            {"text": " • "},
                            {"text": "Album Name"}
                        ]}
                    }}
                ],
                "fixedColumns": [
                    {"musicResponsiveListItemFixedColumnRenderer": {
                        "text": {"runs": [{"text": "3:45"}]}
                    }}
                ],
                "navigationEndpoint": {"watchEndpoint": {
                    "videoId": "abcdefghijk",
                    "watchEndpointMusicConfig": {"musicVideoType": "MUSIC_VIDEO_TYPE_OMV"}
                }},
                "subtitleBadges": [
                    {"musicInlineBadgeRenderer": {"icon": {"iconType": "OFFICIAL_ARTIST_BADGE"}}}
                ]
            }
        })
    }

    fn policy<'a>() -> SelectionPolicy<'a> {
        SelectionPolicy {
            allowed_channels: &["UCchannel12345678901234"],
            denylisted_videos: &[],
            denylisted_channels: &[],
        }
    }

    #[test]
    fn candidate_parse_reads_video_channel_badges_duration() {
        let candidate = parse_search_candidate(&omv_item()).expect("parse");
        assert_eq!(candidate.video_id, "abcdefghijk");
        assert_eq!(
            candidate.channel_id.as_deref(),
            Some("UCchannel12345678901234")
        );
        assert_eq!(candidate.music_video_type, MusicVideoType::Omv);
        assert!(candidate.official_artist);
        assert_eq!(candidate.duration_secs, Some(225));
    }

    #[test]
    fn fixed_duration_wins_over_numeric_flex_runs() {
        let mut item = omv_item();
        item["musicResponsiveListItemRenderer"]["flexColumns"][1]
            ["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"]
            .as_array_mut()
            .expect("runs")
            .push(json!({"text": "2024"}));
        let candidate = parse_search_candidate(&item).expect("parse");
        assert_eq!(candidate.duration_secs, Some(225));
        assert_eq!(gate_candidate(&candidate, Some(225), &policy()), Ok(()));
    }

    #[test]
    fn duration_falls_back_to_flex_columns() {
        // TwoRow-style shelf items carry no fixed columns: the flex
        // duration is the shelf duration then.
        let mut item = omv_item();
        item["musicResponsiveListItemRenderer"]
            .as_object_mut()
            .expect("renderer")
            .remove("fixedColumns");
        item["musicResponsiveListItemRenderer"]["flexColumns"][0]
            ["musicResponsiveListItemFlexColumnRenderer"]["text"]["runs"] =
            json!([{"text": "4:05"}]);
        let candidate = parse_search_candidate(&item).expect("parse");
        assert_eq!(candidate.duration_secs, Some(245));
    }

    #[test]
    fn substring_matching_never_accepts() {
        let vevo = SearchCandidate {
            video_id: "vevo1234567".to_string(),
            channel_id: Some("UCchannel12345678901234".to_string()),
            music_video_type: MusicVideoType::Other("MUSIC_VIDEO_TYPE_UGC".to_string()),
            official_artist: true,
            verified: false,
            duration_secs: Some(225),
        };
        assert_eq!(
            gate_candidate(&vevo, Some(225), &policy()),
            Err(Rejection::WrongType)
        );
        let topic = SearchCandidate {
            video_id: "topic1234567".to_string(),
            channel_id: Some("UCchannel12345678901234".to_string()),
            music_video_type: MusicVideoType::Unknown,
            official_artist: false,
            verified: true,
            duration_secs: Some(225),
        };
        assert_eq!(
            gate_candidate(&topic, Some(225), &policy()),
            Err(Rejection::WrongType)
        );
    }

    #[test]
    fn allowlist_and_badges_gate() {
        let candidate = parse_search_candidate(&omv_item()).expect("parse");
        assert_eq!(gate_candidate(&candidate, Some(225), &policy()), Ok(()));

        let mut off_list = candidate.clone();
        off_list.channel_id = Some("UCstranger00000000000000".to_string());
        assert_eq!(
            gate_candidate(&off_list, Some(225), &policy()),
            Err(Rejection::ChannelNotAllowed)
        );

        let mut no_badges = candidate.clone();
        no_badges.official_artist = false;
        no_badges.verified = false;
        assert_eq!(
            gate_candidate(&no_badges, Some(225), &policy()),
            Err(Rejection::MissingBadge)
        );
    }

    #[test]
    fn duration_tolerance_is_plus_minus_five_seconds() {
        let candidate = parse_search_candidate(&omv_item()).expect("parse");
        assert_eq!(gate_candidate(&candidate, Some(220), &policy()), Ok(()));
        assert_eq!(gate_candidate(&candidate, Some(230), &policy()), Ok(()));
        assert_eq!(
            gate_candidate(&candidate, Some(219), &policy()),
            Err(Rejection::DurationMismatch)
        );
        assert_eq!(
            gate_candidate(&candidate, Some(231), &policy()),
            Err(Rejection::DurationMismatch)
        );
        let mut unknown = candidate.clone();
        unknown.duration_secs = None;
        assert_eq!(
            gate_candidate(&unknown, Some(225), &policy()),
            Err(Rejection::DurationMismatch)
        );
    }

    #[test]
    fn denylisted_video_or_channel_rejected() {
        let candidate = parse_search_candidate(&omv_item()).expect("parse");
        let video_deny = SelectionPolicy {
            denylisted_videos: &["abcdefghijk"],
            ..policy()
        };
        assert_eq!(
            gate_candidate(&candidate, Some(225), &video_deny),
            Err(Rejection::Denylisted)
        );
        let channel_deny = SelectionPolicy {
            denylisted_channels: &["UCchannel12345678901234"],
            ..policy()
        };
        assert_eq!(
            gate_candidate(&candidate, Some(225), &channel_deny),
            Err(Rejection::Denylisted)
        );
    }

    #[test]
    fn counterpart_preferred_when_verified() {
        let top = parse_search_candidate(&omv_item()).expect("parse");
        let mut counterpart = top.clone();
        counterpart.video_id = "counterpart".to_string();
        let ranked = [top];
        let picked = select_omv(Some(&counterpart), &ranked, Some(225), &policy()).expect("select");
        assert_eq!(picked.video_id, "counterpart");
    }

    #[test]
    fn unverified_counterpart_falls_back_to_top_omv() {
        let top = parse_search_candidate(&omv_item()).expect("parse");
        let mut bad_counterpart = top.clone();
        bad_counterpart.video_id = "counterpart".to_string();
        bad_counterpart.music_video_type = MusicVideoType::Atv;
        let picked = select_omv(
            Some(&bad_counterpart),
            std::slice::from_ref(&top),
            Some(225),
            &policy(),
        )
        .expect("select");
        assert_eq!(picked.video_id, "abcdefghijk");
    }

    #[test]
    fn external_hints_need_liveness_and_reverification() {
        for source in [
            ExternalHintSource::MusicBrainzLink,
            ExternalHintSource::WikidataP1651,
            ExternalHintSource::Imvdb,
        ] {
            assert!(admit_external_hint(&source, true, true));
            assert!(!admit_external_hint(&source, false, true));
            assert!(!admit_external_hint(&source, true, false));
            assert!(!admit_external_hint(&source, false, false));
        }
    }

    fn opus_format(itag: i64, bitrate: Option<u64>) -> StreamFormat {
        StreamFormat {
            itag,
            bitrate,
            mime: Some("audio/webm; codecs=\"opus\"".to_string()),
            url: Some(
                "https://rr1---sn-abc123.googlevideo.com/videoplayback?ip=203.0.113.7".to_string(),
            ),
            has_signature_cipher: false,
            has_n_param: false,
            has_sabr: false,
            ip: Some("203.0.113.7".to_string()),
        }
    }

    #[test]
    fn audio_prefers_itag_251_opus() {
        let formats = vec![
            opus_format(249, Some(50_000)),
            opus_format(251, Some(160_000)),
            opus_format(250, Some(70_000)),
        ];
        let picked = select_audio_format(&formats, AudioSource::Atv).expect("audio");
        assert_eq!(picked.itag, 251);
    }

    #[test]
    fn audio_falls_back_to_highest_bitrate_opus() {
        let formats = vec![
            opus_format(249, Some(50_000)),
            opus_format(250, None),
            opus_format(249, Some(70_000)),
        ];
        let picked = select_audio_format(&formats, AudioSource::Atv).expect("audio");
        assert_eq!(picked.itag, 249);
        assert_eq!(picked.bitrate, Some(70_000));
    }

    #[test]
    fn audio_never_from_omv() {
        let formats = vec![opus_format(251, Some(160_000))];
        assert_eq!(select_audio_format(&formats, AudioSource::Omv), None);
    }
}
