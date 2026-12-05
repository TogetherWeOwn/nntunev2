//! LRCLIB track matching and the native lyrics response.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const NOT_FOUND: &str = r#"{"error":"lyrics_not_found"}"#;
pub(crate) const REMOVED: &str = r#"{"error":"lyrics_removed"}"#;

#[cfg(target_arch = "wasm32")]
pub(crate) const USER_AGENT: &str = "NNTune (https://nntune.com)";

pub(crate) fn read_track_id(path: &str) -> Option<String> {
    let id = path.strip_prefix("/v1/tracks/")?.strip_suffix("/lyrics")?;
    crate::catalogue::enrichment_key(id)
}

pub(crate) fn admin_track_id(path: &str) -> Option<String> {
    let id = path
        .strip_prefix("/v1/admin/tracks/")?
        .strip_suffix("/lyrics/takedown")?;
    crate::catalogue::enrichment_key(id)
}

#[derive(Clone, Debug, PartialEq)]
pub enum Lookup {
    Found(Lyrics),
    Missing,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lyrics {
    instrumental: bool,
    lines: Vec<Line>,
    plain: Option<String>,
}

impl Lyrics {
    pub(crate) fn response(&self, id: &str) -> serde_json::Value {
        serde_json::json!({
            "trackId": id, "source": "lrclib", "instrumental": self.instrumental,
            "synced": !self.lines.is_empty(), "lines": self.lines, "plain": self.plain
        })
    }
}

pub(crate) fn etag(body: &str) -> String {
    format!("\"{:x}\"", Sha256::digest(body.as_bytes()))
}

pub(crate) fn matches_etag(tags: &str, etag: &str) -> bool {
    tags.trim() == "*"
        || tags
            .split(',')
            .map(str::trim)
            .any(|tag| tag.strip_prefix("W/").unwrap_or(tag) == etag)
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Line {
    #[serde(rename = "tMs")]
    t_ms: u32,
    text: String,
}

#[cfg(target_arch = "wasm32")]
pub(crate) use provider::Signature;

#[cfg(any(test, target_arch = "wasm32"))]
mod provider {
    use super::*;
    use url::Url;

    const MAX_TEXT: usize = 64 * 1024;
    const MAX_LINES: usize = 1024;

    #[derive(Serialize)]
    pub(crate) struct Signature<'a> {
        title: &'a str,
        artist: &'a str,
        album: &'a str,
        duration_ms: i32,
    }

    impl<'a> Signature<'a> {
        #[cfg(target_arch = "wasm32")]
        pub(crate) fn new(row: &'a crate::catalogue::TrackDbRow) -> Option<Self> {
            let signature = Self {
                title: row.title.trim(),
                artist: row.artist_name.as_deref()?.trim(),
                album: row.release_title.trim(),
                duration_ms: row.duration_ms?,
            };
            ([signature.title, signature.artist, signature.album]
                .iter()
                .all(|name| !name.is_empty() && name.len() <= 1024 && !name.contains('\0'))
                && (1000..=3_600_000).contains(&signature.duration_ms))
            .then_some(signature)
        }

        pub(crate) fn key(&self) -> String {
            let json = serde_json::to_vec(self).expect("signature is serializable");
            crate::native_rest::lowercase_hex(&Sha256::digest(json))
        }

        pub(crate) fn url(&self, search: bool) -> Url {
            let path = if search { "/api/search" } else { "/api/get" };
            let mut url = Url::parse("https://lrclib.net").expect("valid LRCLIB origin");
            url.set_path(path);
            url.query_pairs_mut()
                .append_pair("track_name", self.title)
                .append_pair("artist_name", self.artist)
                .append_pair("album_name", self.album);
            if !search {
                url.query_pairs_mut().append_pair(
                    "duration",
                    &(f64::from(self.duration_ms) / 1000.0).to_string(),
                );
            }
            url
        }

        fn matches(&self, record: &Record) -> bool {
            let names = [
                (self.title, &record.track_name),
                (self.artist, &record.artist_name),
                (self.album, &record.album_name),
            ];
            names
                .into_iter()
                .all(|(expected, actual)| expected.to_lowercase() == actual.trim().to_lowercase())
                && (1.0..=3600.0).contains(&record.duration)
                && (f64::from(self.duration_ms) - record.duration * 1000.0).abs() <= 2000.0
        }

        pub(crate) fn decode(&self, search: bool, bytes: &[u8]) -> Result<Option<Lyrics>, ()> {
            let records: Vec<Record> = if search {
                serde_json::from_slice(bytes).map_err(|_| ())?
            } else {
                vec![serde_json::from_slice(bytes).map_err(|_| ())?]
            };
            let mut matches = records.into_iter().filter(|record| self.matches(record));
            match (matches.next(), matches.next()) {
                (Some(record), None) => record.lyrics(),
                _ => Ok(None),
            }
        }
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Record {
        track_name: String,
        artist_name: String,
        album_name: String,
        duration: f64,
        instrumental: bool,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        plain_lyrics: Option<String>,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        synced_lyrics: Option<String>,
    }

    impl Record {
        fn lyrics(self) -> Result<Option<Lyrics>, ()> {
            let bounded = |text: &str| text.len() <= MAX_TEXT && !text.contains('\0');
            if ![self.plain_lyrics.as_deref(), self.synced_lyrics.as_deref()]
                .into_iter()
                .flatten()
                .all(bounded)
            {
                return Err(());
            }
            let plain = self.plain_lyrics.filter(|text| !text.trim().is_empty());
            let lines = if self.instrumental {
                Vec::new()
            } else {
                self.synced_lyrics
                    .as_deref()
                    .map(parse_lrc)
                    .transpose()?
                    .unwrap_or_default()
            };
            if !self.instrumental && lines.is_empty() && plain.is_none() {
                return match self.synced_lyrics.as_deref().map(str::trim) {
                    None | Some("") => Ok(None),
                    Some(_) => Err(()),
                };
            }
            Ok(Some(Lyrics {
                instrumental: self.instrumental,
                lines,
                plain: if self.instrumental { None } else { plain },
            }))
        }
    }

    fn timestamp(stamp: &str) -> Option<u32> {
        let (minutes, rest) = stamp.split_once(':')?;
        let (seconds, fraction) = rest.split_once('.').unwrap_or((rest, "0"));
        if !(1..=3).contains(&minutes.len())
            || seconds.len() != 2
            || !(1..=3).contains(&fraction.len())
            || ![minutes, seconds, fraction]
                .into_iter()
                .all(|part| part.bytes().all(|b| b.is_ascii_digit()))
        {
            return None;
        }
        let seconds: u32 = seconds.parse().ok()?;
        let minutes = minutes.parse::<u32>().ok()?;
        let milliseconds = fraction.parse::<u32>().ok()? * 10u32.pow(3 - fraction.len() as u32);
        (seconds < 60).then_some(minutes * 60_000 + seconds * 1000 + milliseconds)
    }

    fn parse_lrc(input: &str) -> Result<Vec<Line>, ()> {
        let mut lines = Vec::new();
        let mut offset = 0;
        let mut output_size = 0;
        for row in input.split(['\r', '\n']).map(str::trim) {
            if let Some((tag, value)) = row
                .strip_prefix('[')
                .and_then(|row| row.strip_suffix(']'))
                .and_then(|row| row.split_once(':'))
            {
                if tag.eq_ignore_ascii_case("offset") {
                    if let Ok(value) = value.parse::<i32>() {
                        offset = value.clamp(-999_999, 999_999);
                    }
                    continue;
                }
            }
            let mut remainder = row;
            let mut times = Vec::new();
            while let Some((stamp, rest)) = remainder
                .strip_prefix('[')
                .and_then(|row| row.split_once(']'))
            {
                let Some(time) = timestamp(stamp) else { break };
                if lines.len() + times.len() >= MAX_LINES {
                    return Err(());
                }
                times.push(time);
                remainder = rest;
            }
            let text = remainder.trim_start();
            output_size += times.len() * text.len();
            if output_size > MAX_TEXT {
                return Err(());
            }
            lines.extend(times.into_iter().map(|t_ms| Line {
                t_ms,
                text: text.to_owned(),
            }));
        }
        if lines.iter().all(|line| line.text.is_empty()) {
            return Ok(Vec::new());
        }
        lines.sort_by_key(|line| line.t_ms);
        for line in &mut lines {
            line.t_ms = line.t_ms.saturating_add_signed(-offset);
        }
        Ok(lines)
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        const TRACK: Signature<'static> = Signature {
            title: "A & B",
            artist: "North",
            album: "Example Album",
            duration_ms: 61_250,
        };

        fn record() -> serde_json::Value {
            serde_json::json!({"trackName": "a & b", "artistName": "North", "albumName": "Example Album",
            "duration": 61.25, "instrumental": false, "plainLyrics": "A line", "syncedLyrics": null})
        }

        #[test]
        fn exact_signature_and_search_refuse_other_editions_and_ambiguous_results() {
            let url = TRACK.url(false);
            assert_eq!(url.path(), "/api/get");
            assert!(url.query().unwrap().contains("track_name=A+%26+B"));
            assert!(url.query().unwrap().contains("duration=61.25"));
            let mut wrong = record();
            wrong["duration"] = serde_json::json!(64);
            let search = |records: Vec<serde_json::Value>| {
                TRACK
                    .decode(true, &serde_json::to_vec(&records).unwrap())
                    .unwrap()
            };
            assert!(search(vec![wrong.clone()]).is_none());
            assert!(search(vec![wrong, record()]).is_some());
            assert!(search(vec![record(), record()]).is_none());
            assert_eq!(TRACK.key().len(), 64);
        }

        #[test]
        fn synced_clears_and_offsets_plain_fallback_and_instrumentals() {
            let mut payload = record();
            let decode = |payload: &serde_json::Value| {
                TRACK.decode(false, &serde_json::to_vec(payload).unwrap())
            };
            payload["syncedLyrics"] =
                serde_json::json!("[00:02.30][00:03]A line\n[00:01.2]\n[offset:+200]");
            let timed = decode(&payload).unwrap().unwrap();
            assert_eq!(
                timed.response("id")["lines"],
                serde_json::json!([
                    {"tMs": 1000, "text": ""}, {"tMs": 2100, "text": "A line"}, {"tMs": 2800, "text": "A line"}
                ])
            );
            payload["syncedLyrics"] = serde_json::json!("unusable timing");
            assert!(decode(&payload).unwrap().unwrap().lines.is_empty());
            payload["instrumental"] = serde_json::json!(true);
            let instrumental = decode(&payload).unwrap().unwrap();
            assert!(
                instrumental.instrumental
                    && instrumental.lines.is_empty()
                    && instrumental.plain.is_none()
            );
            payload["instrumental"] = serde_json::json!(false);
            payload["plainLyrics"] = serde_json::Value::Null;
            assert!(decode(&payload).is_err());
            assert!(parse_lrc(&format!("{}{}", "[00:01]".repeat(800), "a".repeat(100))).is_err());
        }
    }
}
