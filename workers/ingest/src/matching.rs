pub mod admin_policy;
pub mod admin_publish_match;

use serde::Deserialize;

use crate::queue::{validate_mbid, LibraryWrite, QueueMsg};

pub const MB_API_BINDING: &str = "MB_API";

/// The binding routes by service, not by host; the name only needs to be a
/// valid absolute URL.
const MB_SERVICE_HOST: &str = "https://mb-api.invalid";

pub const MIN_MATCH_SCORE: f32 = 0.6;

pub const MIN_MATCH_MARGIN: f32 = 0.1;

pub const MAX_RECORDING_MBIDS: usize = 10_000;

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct MbSearchHit {
    pub mbid: String,
    #[serde(default)]
    pub title: String,
    pub score: f32,
    #[serde(default)]
    pub artist_mbid: Option<String>,
    #[serde(default)]
    pub artist_name: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MbSearchBody {
    results: Vec<MbSearchHit>,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct MbRecording {
    pub mbid: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub track_no: Option<i16>,
    #[serde(default)]
    pub medium_no: Option<i16>,
}

#[derive(Debug, Deserialize)]
struct MbRecordingsBody {
    recordings: Vec<MbRecording>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchFailure {
    Transient,
    Permanent,
}

pub fn validate_match_query(raw: &str) -> Option<String> {
    let q = raw.trim();
    let chars = q.chars().count();
    if !(2..=100).contains(&chars) || q.chars().any(char::is_control) {
        return None;
    }
    Some(q.to_string())
}

fn encode_query_value(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn mb_search_url(query: &str) -> String {
    let retrieval = album_retrieval_query(query);
    let text = retrieval.as_deref().unwrap_or(query);
    format!(
        "{MB_SERVICE_HOST}/v1/mb/search?type=release&q={}",
        encode_query_value(text)
    )
}

pub fn parse_mb_search_response(status: u16, body: &str) -> Result<Vec<MbSearchHit>, MatchFailure> {
    match status {
        200 => {
            let parsed: MbSearchBody =
                serde_json::from_str(body).map_err(|_| MatchFailure::Transient)?;
            if !valid_search_scores(&parsed.results) {
                return Err(MatchFailure::Transient);
            }
            Ok(parsed.results)
        }
        404 => Err(MatchFailure::Transient),
        400..=499 => Err(MatchFailure::Permanent),
        _ => Err(MatchFailure::Transient),
    }
}

fn valid_search_scores(hits: &[MbSearchHit]) -> bool {
    hits.iter().all(|hit| (0.0..=1.0).contains(&hit.score))
}

pub fn mb_release_recordings_url(release_mbid: &str) -> String {
    format!("{MB_SERVICE_HOST}/v1/mb/release/{release_mbid}/recordings")
}

pub fn parse_mb_recordings_response(status: u16, body: &str) -> Result<Vec<String>, MatchFailure> {
    match status {
        200 => serde_json::from_str::<MbRecordingsBody>(body)
            .map(|parsed| recording_mbids_in_track_order(&parsed.recordings))
            .map_err(|_| MatchFailure::Transient),
        404 => Err(MatchFailure::Transient),
        400..=499 => Err(MatchFailure::Permanent),
        _ => Err(MatchFailure::Transient),
    }
}

fn recordings_in_track_order(recordings: &[MbRecording]) -> Vec<&MbRecording> {
    let mut valid: Vec<&MbRecording> = recordings
        .iter()
        .filter(|recording| validate_mbid(&recording.mbid))
        .collect();
    valid.sort_by(|a, b| {
        a.medium_no
            .unwrap_or(i16::MAX)
            .cmp(&b.medium_no.unwrap_or(i16::MAX))
            .then_with(|| {
                a.track_no
                    .unwrap_or(i16::MAX)
                    .cmp(&b.track_no.unwrap_or(i16::MAX))
            })
            .then_with(|| a.mbid.cmp(&b.mbid))
    });
    valid
}

fn recording_mbids_in_track_order(recordings: &[MbRecording]) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    recordings_in_track_order(recordings)
        .into_iter()
        .filter(|recording| seen.insert(recording.mbid.as_str()))
        .take(MAX_RECORDING_MBIDS)
        .map(|recording| recording.mbid.clone())
        .collect()
}

pub fn parse_mb_recordings_detailed(
    status: u16,
    body: &str,
) -> Result<Vec<MbRecording>, MatchFailure> {
    match status {
        200 => serde_json::from_str::<MbRecordingsBody>(body)
            .map(|parsed| {
                let mut seen = std::collections::HashSet::new();
                recordings_in_track_order(&parsed.recordings)
                    .into_iter()
                    .filter(|recording| {
                        seen.insert((
                            recording.mbid.as_str(),
                            recording.medium_no,
                            recording.track_no,
                        ))
                    })
                    .take(MAX_RECORDING_MBIDS)
                    .cloned()
                    .collect()
            })
            .map_err(|_| MatchFailure::Transient),
        404 => Err(MatchFailure::Transient),
        400..=499 => Err(MatchFailure::Permanent),
        _ => Err(MatchFailure::Transient),
    }
}

pub fn recording_mbids_or_fallback(
    fetch: Result<Vec<String>, MatchFailure>,
) -> Result<Vec<String>, MatchFailure> {
    match fetch {
        Ok(mbids) => Ok(mbids),
        Err(MatchFailure::Permanent) => Ok(Vec::new()),
        Err(transient) => Err(transient),
    }
}

fn normalize_match_text(raw: &str) -> String {
    let chars: Vec<char> = raw.to_lowercase().chars().collect();
    let is_apostrophe = |c| matches!(c, '\'' | '\u{2019}');
    let mut normalized = String::with_capacity(raw.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == 'n' && i > 0 && i + 1 < chars.len() {
            let (before, after) = (chars[i - 1], chars[i + 1]);
            if !before.is_alphanumeric()
                && !after.is_alphanumeric()
                && (is_apostrophe(before) || is_apostrophe(after))
            {
                normalized.push_str(" n ");
                continue;
            }
        }
        if !is_apostrophe(c) {
            normalized.push(if c.is_alphanumeric() { c } else { ' ' });
        }
    }
    normalized.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn fold_separator_dashes(query: &str) -> String {
    query
        .chars()
        .map(|c| match c {
            '\u{2010}'..='\u{2015}' | '\u{2212}' => '-',
            _ => c,
        })
        .collect()
}

fn split_artist_album(query: &str) -> Option<(String, String)> {
    let folded = fold_separator_dashes(query);
    let (artist, album) = folded.split_once(" - ")?;
    let artist = normalize_match_text(artist);
    let album = normalize_match_text(album);
    if artist.is_empty() || album.is_empty() {
        return None;
    }
    Some((artist, album))
}

fn album_retrieval_query(query: &str) -> Option<String> {
    split_artist_album(query)?;
    let folded = fold_separator_dashes(query);
    let album = folded.split_once(" - ")?.1;
    validate_match_query(album)
}

pub fn pick_release_mbid(query: &str, hits: &[MbSearchHit]) -> Option<String> {
    if !valid_search_scores(hits) {
        return None;
    }
    let valid = hits.iter().filter(|hit| validate_mbid(&hit.mbid));
    if let Some((artist, album)) = split_artist_album(query) {
        let mut matches: Vec<&str> = valid
            .filter(|hit| {
                hit.artist_name
                    .as_deref()
                    .map(normalize_match_text)
                    .is_some_and(|name| name == artist)
                    && normalize_match_text(&hit.title) == album
            })
            .map(|hit| hit.mbid.as_str())
            .collect();
        matches.sort_unstable();
        matches.dedup();
        return match matches.as_slice() {
            [only] => Some((*only).to_string()),
            _ => None,
        };
    }
    let normalized_query = normalize_match_text(query);
    if normalized_query.is_empty() {
        return None;
    }
    let mut matching: Vec<&MbSearchHit> = valid
        .filter(|hit| normalize_match_text(&hit.title) == normalized_query)
        .collect();
    matching.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(core::cmp::Ordering::Equal)
            .then_with(|| a.mbid.cmp(&b.mbid))
    });
    let top = matching.first()?;
    if top.score < MIN_MATCH_SCORE {
        return None;
    }
    if let Some(runner_up) = matching.iter().skip(1).find(|hit| hit.mbid != top.mbid) {
        if top.score - runner_up.score <= MIN_MATCH_MARGIN {
            return None;
        }
    }
    Some(top.mbid.clone())
}

fn is_part_counter_content(inner: &str) -> bool {
    let Some((numerator, denominator)) = inner.split_once('/') else {
        return false;
    };
    if denominator.contains('/') {
        return false;
    }
    !numerator.is_empty()
        && !denominator.is_empty()
        && numerator.bytes().all(|b| b.is_ascii_digit())
        && denominator.bytes().all(|b| b.is_ascii_digit())
}

fn find_matching_open(text: &str, open: u8, close: u8) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut depth = 0;
    for (index, &byte) in bytes.iter().enumerate().rev() {
        if byte == close {
            depth += 1;
        } else if byte == open {
            depth -= 1;
            if depth == 0 {
                return Some(index);
            }
            if depth < 0 {
                return None;
            }
        }
    }
    None
}

fn strip_trailing_counter(trimmed: &str) -> Option<&str> {
    let (open, close) = if trimmed.ends_with(']') {
        (b'[', b']')
    } else if trimmed.ends_with(')') {
        (b'(', b')')
    } else {
        return None;
    };
    let open_index = find_matching_open(trimmed, open, close)?;
    let inner = &trimmed[open_index + 1..trimmed.len() - 1];
    if is_part_counter_content(inner) {
        return Some(&trimmed[..open_index]);
    }
    if inner.len() >= 2
        && ((inner.starts_with('[') && inner.ends_with(']'))
            || (inner.starts_with('(') && inner.ends_with(')')))
    {
        let wrapped = &inner[1..inner.len() - 1];
        if is_part_counter_content(wrapped) {
            return Some(&trimmed[..open_index]);
        }
    }
    None
}

pub fn derive_upload_query(subjects: &[String]) -> Option<String> {
    let first = subjects.first()?;
    let before_quote = first.split('"').next().unwrap_or(first);
    let spaced: String = before_quote
        .chars()
        .map(|c| if c == '.' || c == '_' { ' ' } else { c })
        .collect();
    let mut candidate = spaced.trim().trim_end_matches('-').trim().to_string();
    loop {
        let trimmed = candidate.trim_end().to_string();
        let stripped: Option<String> = if let Some(head) = strip_trailing_counter(&trimmed) {
            Some(head.to_string())
        } else if trimmed
            .rsplit_once(char::is_whitespace)
            .is_some_and(|(_, tail)| tail.eq_ignore_ascii_case("yenc"))
        {
            trimmed
                .rsplit_once(char::is_whitespace)
                .map(|(head, _)| head.to_string())
        } else {
            None
        };
        let Some(head) = stripped else { break };
        let next = head.trim().trim_end_matches('-').trim().to_string();
        if next == candidate {
            break;
        }
        candidate = next;
        if candidate.is_empty() {
            break;
        }
    }
    const FILE_TYPES: [&str; 11] = [
        "flac", "mp3", "ogg", "opus", "m4a", "wav", "rar", "zip", "7z", "par2", "nfo",
    ];
    if let Some((head, tail)) = candidate.rsplit_once(char::is_whitespace) {
        if FILE_TYPES.contains(&tail.to_ascii_lowercase().as_str()) {
            candidate = head.trim().to_string();
        }
    }
    validate_match_query(&candidate)
}

pub fn library_write_for(
    msg: &QueueMsg,
    release_mbid: Option<String>,
    recording_mbids: Vec<String>,
) -> LibraryWrite {
    let recording_mbids = if release_mbid.is_some() {
        recording_mbids
    } else {
        Vec::new()
    };
    LibraryWrite {
        job_id: msg.job_id.clone(),
        user_id: msg.user_id.clone(),
        idempotency_key: msg.idempotency_key.clone(),
        release_mbid,
        recording_mbids,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MBID_A: &str = "aaaaaaaa-1111-4111-8111-111111111111";
    const MBID_B: &str = "bbbbbbbb-2222-4222-8222-222222222222";

    fn hit(mbid: &str, score: f32) -> MbSearchHit {
        MbSearchHit {
            mbid: mbid.to_string(),
            title: "Album".to_string(),
            score,
            artist_mbid: None,
            artist_name: None,
        }
    }

    fn hit_by(mbid: &str, title: &str, artist: Option<&str>, score: f32) -> MbSearchHit {
        MbSearchHit {
            mbid: mbid.to_string(),
            title: title.to_string(),
            score,
            artist_mbid: artist.map(|_| "cccccccc-3333-4333-8333-333333333333".to_string()),
            artist_name: artist.map(str::to_string),
        }
    }

    #[test]
    fn response_classification_separates_retryable_from_permanent() {
        let ok = parse_mb_search_response(
            200,
            &format!(r#"{{"q":"x","type":"release","results":[{{"mbid":"{MBID_A}","title":"A","score":0.9}}]}}"#),
        )
        .unwrap();
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].title, "A");
        assert!(
            parse_mb_search_response(200, r#"{"q":"x","type":"release","results":[]}"#)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            parse_mb_search_response(404, "{}"),
            Err(MatchFailure::Transient)
        );
        assert_eq!(
            parse_mb_search_response(400, "{}"),
            Err(MatchFailure::Permanent)
        );
        assert_eq!(
            parse_mb_search_response(500, "{}"),
            Err(MatchFailure::Transient)
        );
        assert_eq!(
            parse_mb_search_response(200, "not json"),
            Err(MatchFailure::Transient)
        );
    }

    #[test]
    fn pick_is_deterministic_and_thresholded() {
        assert_eq!(pick_release_mbid("Album", &[]), None);
        let hits = vec![hit(MBID_B, 0.65), hit(MBID_A, 0.9)];
        assert_eq!(pick_release_mbid("Album", &hits).as_deref(), Some(MBID_A));
        let hits_rev = vec![hit(MBID_A, 0.9), hit(MBID_B, 0.65)];
        assert_eq!(
            pick_release_mbid("Album", &hits_rev).as_deref(),
            Some(MBID_A)
        );
        assert_eq!(
            pick_release_mbid("album!", &[hit(MBID_A, 0.9)]).as_deref(),
            Some(MBID_A)
        );
        assert_eq!(pick_release_mbid("Album", &[hit(MBID_A, 0.59)]), None);
        assert_eq!(pick_release_mbid("Album", &[hit(MBID_A, 0.35)]), None);
        assert_eq!(pick_release_mbid("Album", &[hit("not-an-mbid", 1.0)]), None);
        assert_eq!(
            pick_release_mbid("Something Else", &[hit(MBID_A, 0.9)]),
            None
        );
    }

    #[test]
    fn pick_rejects_ambiguous_same_title_hits() {
        let ties = vec![hit(MBID_B, 0.9), hit(MBID_A, 0.9)];
        assert_eq!(pick_release_mbid("Album", &ties), None);
        let ties_rev = vec![hit(MBID_A, 0.9), hit(MBID_B, 0.9)];
        assert_eq!(pick_release_mbid("Album", &ties_rev), None);
        let near_tie = vec![hit(MBID_A, 0.9), hit(MBID_B, 0.85)];
        assert_eq!(pick_release_mbid("Album", &near_tie), None);
        let dupes = vec![
            hit_by(MBID_A, "Load", Some("Metallica"), 0.333),
            hit_by(MBID_B, "Load", Some("Metallica"), 0.333),
        ];
        assert_eq!(pick_release_mbid("Metallica - Load", &dupes), None);
    }

    #[test]
    fn pick_artist_album_queries_verify_artist_not_score() {
        let hits = vec![
            hit_by(MBID_B, "Metallica", Some("Metallica"), 0.667),
            hit_by(MBID_A, "Load", Some("Metallica"), 0.333),
        ];
        assert_eq!(
            pick_release_mbid("Metallica - Load", &hits).as_deref(),
            Some(MBID_A)
        );
        assert_eq!(
            pick_release_mbid("Metallica \u{2013} Load", &hits).as_deref(),
            Some(MBID_A)
        );
        let adele = vec![
            hit_by(MBID_B, "Adele", Some("Adele"), 0.667),
            hit_by(MBID_A, "21", Some("Adele"), 0.333),
        ];
        assert_eq!(
            pick_release_mbid("Adele - 21", &adele).as_deref(),
            Some(MBID_A)
        );
        let self_titled = vec![hit_by(MBID_A, "Metallica", Some("Metallica"), 0.5)];
        assert_eq!(
            pick_release_mbid("Metallica - Metallica", &self_titled).as_deref(),
            Some(MBID_A)
        );
        let unverified = vec![
            hit_by(MBID_B, "Metallica", None, 0.667),
            hit_by(MBID_A, "Load", None, 0.333),
        ];
        assert_eq!(pick_release_mbid("Metallica - Load", &unverified), None);
        let wrong_artist = vec![hit_by(MBID_A, "Load", Some("Someone Else"), 0.333)];
        assert_eq!(pick_release_mbid("Metallica - Load", &wrong_artist), None);
        let floyd = vec![
            hit_by(MBID_B, "Pink Floyd", Some("Pink Floyd"), 0.579),
            hit_by(MBID_A, "Animals", Some("Pink Floyd"), 0.421),
        ];
        assert_eq!(
            pick_release_mbid("Pink Floyd - Animals", &floyd).as_deref(),
            Some(MBID_A)
        );
    }

    #[test]
    fn upload_query_comes_from_the_subject_prefix() {
        let subjects =
            vec![r#"Pink Floyd - Animals [01/05] - "01 pigs.flac" yEnc (1/3)"#.to_string()];
        assert_eq!(
            derive_upload_query(&subjects).as_deref(),
            Some("Pink Floyd - Animals")
        );
        let bare = vec!["track01.flac".to_string()];
        assert_eq!(derive_upload_query(&bare).as_deref(), Some("track01"));
        assert_eq!(derive_upload_query(&[]), None);
        assert_eq!(
            derive_upload_query(&["\"only.flac\" yEnc".to_string()]),
            None
        );
    }

    #[test]
    fn upload_query_preserves_format_and_year_tags_fail_closed() {
        for (subject, expected) in [
            (
                r#"Artist - Album [FLAC] [01/05] - "01.flac" yEnc (1/3)"#,
                "Artist - Album [FLAC]",
            ),
            (
                r#"Artist - Album (2024) [01/05] - "01.flac""#,
                "Artist - Album (2024)",
            ),
            (
                r#"Artist - Album [320] [01/05] - "01.flac""#,
                "Artist - Album [320]",
            ),
            (
                r#"Artist - Album (MP3) [01/05] - "01.flac""#,
                "Artist - Album (MP3)",
            ),
            (
                r#"Artist - Album [01/05] [FLAC] - "01.flac""#,
                "Artist - Album [01/05] [FLAC]",
            ),
        ] {
            let query = derive_upload_query(&[subject.to_string()])
                .expect("tagged subject must still derive its tagged query");
            assert_eq!(query.as_str(), expected, "subject {subject:?}");
            let studio_only = vec![hit_by(MBID_A, "Album", Some("Artist"), 0.99)];
            assert_eq!(
                pick_release_mbid(&query, &studio_only),
                None,
                "query {query:?} must stay unmatched, never pick studio"
            );
        }
    }

    #[test]
    fn recordings_response_is_sorted_into_track_order() {
        const REC1: &str = "11111111-1111-4111-8111-111111111111";
        const REC2: &str = "22222222-2222-4222-8222-222222222222";
        const REC_UNTRACKED: &str = "33333333-3333-4333-8333-333333333333";
        const REC_D2T1: &str = "44444444-4444-4444-8444-444444444444";
        let body = format!(
            r#"{{"release_mbid":"{MBID_A}","recordings":[
                {{"mbid":"{REC2}","title":"Second","track_no":2,"medium_no":1}},
                {{"mbid":"{REC_UNTRACKED}","title":"Bonus","track_no":null,"medium_no":null}},
                {{"mbid":"{REC_D2T1}","title":"Disc two opener","track_no":1,"medium_no":2}},
                {{"mbid":"not-an-mbid","title":"Bogus","track_no":1,"medium_no":1}},
                {{"mbid":"{REC1}","title":"First","track_no":1,"medium_no":1}},
                {{"mbid":"{REC1}","title":"First again","track_no":1,"medium_no":1}}
            ]}}"#
        );
        let mbids = parse_mb_recordings_response(200, &body).unwrap();
        assert_eq!(mbids, vec![REC1, REC2, REC_D2T1, REC_UNTRACKED]);
    }

    #[test]
    fn recordings_response_classification_mirrors_search() {
        assert!(parse_mb_recordings_response(
            200,
            &format!(r#"{{"release_mbid":"{MBID_A}","recordings":[]}}"#)
        )
        .unwrap()
        .is_empty());
        assert_eq!(
            parse_mb_recordings_response(404, "{}"),
            Err(MatchFailure::Transient)
        );
        assert_eq!(
            parse_mb_recordings_response(
                404,
                r#"{"code":"not_found","message":"not found","retryable":false}"#
            ),
            Err(MatchFailure::Transient)
        );
        assert_eq!(
            parse_mb_recordings_response(400, "{}"),
            Err(MatchFailure::Permanent)
        );
        assert_eq!(
            parse_mb_recordings_response(500, "{}"),
            Err(MatchFailure::Transient)
        );
        assert_eq!(
            parse_mb_recordings_response(200, "not json"),
            Err(MatchFailure::Transient)
        );
    }

    #[test]
    fn recordings_fallback_never_loses_the_release_match() {
        let fetched = vec![MBID_B.to_string()];
        assert_eq!(
            recording_mbids_or_fallback(Ok(fetched.clone())).unwrap(),
            fetched
        );
        assert!(recording_mbids_or_fallback(Err(MatchFailure::Permanent))
            .unwrap()
            .is_empty());
        assert_eq!(
            recording_mbids_or_fallback(Err(MatchFailure::Transient)),
            Err(MatchFailure::Transient)
        );
    }

    #[test]
    fn detailed_parse_keeps_repeated_recording_occurrences() {
        let body = format!(
            r#"{{"recordings":[
                {{"mbid":"{MBID_A}","title":"Reprise","medium_no":1,"track_no":2}},
                {{"mbid":"{MBID_A}","title":"Disc two","medium_no":2,"track_no":1}},
                {{"mbid":"{MBID_B}","title":"Next","medium_no":1,"track_no":3}},
                {{"mbid":"{MBID_A}","title":"Opening","medium_no":1,"track_no":1}},
                {{"mbid":"{MBID_A}","title":"Duplicate","medium_no":1,"track_no":2}}
            ]}}"#
        );
        let detailed = parse_mb_recordings_detailed(200, &body).unwrap();
        let occurrences: Vec<_> = detailed
            .iter()
            .map(|r| (r.mbid.as_str(), r.medium_no, r.track_no, r.title.as_str()))
            .collect();
        assert_eq!(
            occurrences,
            vec![
                (MBID_A, Some(1), Some(1), "Opening"),
                (MBID_A, Some(1), Some(2), "Reprise"),
                (MBID_B, Some(1), Some(3), "Next"),
                (MBID_A, Some(2), Some(1), "Disc two"),
            ]
        );
        assert_eq!(
            parse_mb_recordings_response(200, &body).unwrap(),
            vec![MBID_A, MBID_B]
        );
    }

    #[test]
    fn recordings_caps_apply_to_each_projection_after_dedup() {
        let mut recordings: Vec<_> = (1..=MAX_RECORDING_MBIDS + 1)
            .map(|track| MbRecording {
                mbid: MBID_A.to_string(),
                title: "Recurring".to_string(),
                medium_no: Some(1),
                track_no: Some(i16::try_from(track).unwrap()),
            })
            .collect();
        recordings.insert(0, recordings[0].clone());
        recordings.push(MbRecording {
            mbid: MBID_B.to_string(),
            title: "Later distinct recording".to_string(),
            medium_no: Some(2),
            track_no: Some(1),
        });
        let body = serde_json::json!({
            "recordings": recordings.iter().map(|r| serde_json::json!({
                "mbid": r.mbid, "title": r.title,
                "medium_no": r.medium_no, "track_no": r.track_no,
            })).collect::<Vec<_>>()
        })
        .to_string();
        let detailed = parse_mb_recordings_detailed(200, &body).unwrap();
        assert_eq!(detailed.len(), MAX_RECORDING_MBIDS);
        assert_eq!(detailed.last().unwrap().track_no, Some(10_000));
        assert_eq!(
            parse_mb_recordings_response(200, &body).unwrap(),
            vec![MBID_A, MBID_B]
        );
    }

    #[test]
    fn detailed_parse_defaults_a_missing_title_and_mirrors_classification() {
        let body = format!(
            r#"{{"release_mbid":"{MBID_A}","recordings":[{{"mbid":"{MBID_B}","track_no":1,"medium_no":1}}]}}"#
        );
        let detailed = parse_mb_recordings_detailed(200, &body).unwrap();
        assert_eq!(detailed.len(), 1);
        assert_eq!(detailed[0].title, "");
        assert!(parse_mb_recordings_detailed(
            200,
            &format!(r#"{{"release_mbid":"{MBID_A}","recordings":[]}}"#)
        )
        .unwrap()
        .is_empty());
        assert_eq!(
            parse_mb_recordings_detailed(404, "{}"),
            Err(MatchFailure::Transient)
        );
        assert_eq!(
            parse_mb_recordings_detailed(400, "{}"),
            Err(MatchFailure::Permanent)
        );
        assert_eq!(
            parse_mb_recordings_detailed(500, "{}"),
            Err(MatchFailure::Transient)
        );
        assert_eq!(
            parse_mb_recordings_detailed(200, "not json"),
            Err(MatchFailure::Transient)
        );
    }
}
