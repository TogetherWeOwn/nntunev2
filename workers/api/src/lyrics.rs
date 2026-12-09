//! LRCLIB track matching and the native lyrics response.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub(crate) const NOT_FOUND: &str = r#"{"error":"lyrics_not_found"}"#;
pub(crate) const REMOVED: &str = r#"{"error":"lyrics_removed"}"#;
pub(crate) const DISABLED: &str = r#"{"error":"lyrics_disabled"}"#;

#[cfg(any(test, target_arch = "wasm32"))]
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
    /// An admin switched lyrics off, so no lookup ran.
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lyrics {
    pub(crate) lrclib_id: i64,
    instrumental: bool,
    lines: Vec<Line>,
    plain: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Takedown {
    pub(crate) requesting_org: String,
    pub(crate) requested_at_ms: i64,
    pub(crate) lrclib_id: Option<i64>,
}

impl Takedown {
    pub(crate) fn valid(&self, now_seconds: u64) -> bool {
        let org = self.requesting_org.as_str();
        let latest_ms = now_seconds.saturating_mul(1000).saturating_add(999);
        u64::try_from(self.requested_at_ms).is_ok_and(|ms| ms <= latest_ms)
            && self.lrclib_id.is_none_or(|id| id > 0)
            && !org.is_empty()
            && org == org.trim()
            && org.chars().count() <= 160
            && !org.chars().any(char::is_control)
    }
}

impl Lyrics {
    /// The text `GET /v1/search/lyrics` matches: the plain lyrics, else the synced
    /// lines one per row. Instrumental and empty lyrics are not indexed.
    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn index_body(&self) -> Option<String> {
        if self.instrumental {
            return None;
        }
        let plain = self
            .plain
            .as_deref()
            .map(str::trim)
            .filter(|p| !p.is_empty());
        if let Some(plain) = plain {
            return Some(plain.to_owned());
        }
        let lines: Vec<&str> = self
            .lines
            .iter()
            .map(|line| line.text.trim())
            .filter(|text| !text.is_empty())
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    pub(crate) fn response(&self, id: &str) -> serde_json::Value {
        serde_json::json!({
            "trackId": id, "source": "lrclib", "instrumental": self.instrumental,
            "synced": !self.lines.is_empty(), "lines": self.lines, "plain": self.plain
        })
    }
}

pub(crate) fn etag(body: &str) -> String {
    let digest = Sha256::digest(body.as_bytes());
    format!("\"{}\"", crate::native_rest::lowercase_hex(&digest))
}

pub(crate) fn matches_etag(tags: &str, etag: &str) -> bool {
    tags.trim() == "*"
        || tags
            .split(',')
            .map(str::trim)
            .any(|tag| tag.strip_prefix("W/").unwrap_or(tag) == etag)
}

#[cfg(test)]
mod index_tests {
    use super::*;

    fn lyrics(json: serde_json::Value) -> Lyrics {
        serde_json::from_value(json).unwrap()
    }

    #[test]
    fn the_index_holds_plain_text_else_synced_lines() {
        let line = |t_ms, text| serde_json::json!({"tMs": t_ms, "text": text});
        let body = |instrumental, lines: Vec<_>, plain: Option<&str>| {
            lyrics(serde_json::json!({"lrclib_id": 1, "instrumental": instrumental, "lines": lines, "plain": plain}))
                .index_body()
        };
        assert_eq!(
            body(false, vec![], Some("  one\ntwo \n")).as_deref(),
            Some("one\ntwo")
        );
        let synced = vec![line(0, "one"), line(1, " "), line(2, " two ")];
        assert_eq!(
            body(false, synced.clone(), None).as_deref(),
            Some("one\ntwo")
        );
        assert_eq!(
            body(false, synced.clone(), Some("plain wins")).as_deref(),
            Some("plain wins")
        );
        assert_eq!(
            body(false, synced.clone(), Some("  ")).as_deref(),
            Some("one\ntwo")
        );
        assert_eq!(body(true, synced, Some("never")), None);
        assert_eq!(body(false, vec![line(0, "")], None), None);
        assert_eq!(body(false, vec![], None), None);
    }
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
    use crate::catalogue::{TrackDbRow, VARIOUS_ARTISTS_MBID};
    use nntune_music_source::transport::{HttpRequest, Method};
    use url::Url;

    const MAX_TEXT: usize = 64 * 1024;
    const MAX_LINES: usize = 1024;

    #[derive(Clone, Copy, Serialize)]
    pub(crate) struct Signature<'a> {
        title: &'a str,
        artist: &'a str,
        album: &'a str,
        duration_ms: i32,
        #[serde(skip)]
        compilation: bool,
    }

    impl<'a> Signature<'a> {
        pub(crate) fn new(row: &'a crate::catalogue::TrackDbRow) -> Option<Self> {
            let signature = Self {
                title: row.title.trim(),
                artist: row.artist_name.as_deref()?.trim(),
                album: row.release_title.trim(),
                duration_ms: row.duration_ms?,
                compilation: row.artist_mbid.as_deref() == Some(VARIOUS_ARTISTS_MBID),
            };
            ([signature.title, signature.artist]
                .iter()
                .all(|name| !name.is_empty())
                && (signature.compilation || !signature.album.is_empty())
                && [signature.title, signature.artist, signature.album]
                    .iter()
                    .all(|name| name.len() <= 1024 && !name.contains('\0'))
                && (1000..=3_600_000).contains(&signature.duration_ms))
            .then_some(signature)
        }

        /// A compilation's own album says nothing about the song, so its row
        /// carries the recording's credited artist and no album.
        pub(crate) fn for_recording_credit(
            mut row: TrackDbRow,
            credited: Option<String>,
        ) -> TrackDbRow {
            // The credit query falls back to the compilation's own artist when it finds no one else.
            let own = row.artist_name.clone();
            if let Some(artist) = credited
                .filter(|name| !name.trim().is_empty() && own.as_deref() != Some(name.as_str()))
            {
                row.artist_name = Some(artist);
                row.release_title.clear();
            }
            row
        }

        /// LRCLIB's get filters by album, so a track whose album has no copy there (a
        /// compilation's, under its performer) asks once more without it. A row still
        /// credited to Various Artists does not: that name alone matches unrelated songs.
        pub(crate) fn without_album(&self) -> Option<Self> {
            (!self.album.is_empty() && !self.compilation).then_some(Self { album: "", ..*self })
        }

        pub(crate) fn key(&self) -> String {
            let json = serde_json::to_vec(self).expect("signature is serializable");
            crate::native_rest::lowercase_hex(&Sha256::digest(json))
        }

        pub(crate) fn request(&self, search: bool) -> HttpRequest {
            let path = if search { "/api/search" } else { "/api/get" };
            let mut url = Url::parse("https://lrclib.net").expect("valid LRCLIB origin");
            url.set_path(path);
            url.query_pairs_mut()
                .append_pair("track_name", self.title)
                .append_pair("artist_name", self.artist);
            if !self.album.is_empty() {
                url.query_pairs_mut().append_pair("album_name", self.album);
            }
            if !search {
                url.query_pairs_mut().append_pair(
                    "duration",
                    &(f64::from(self.duration_ms) / 1000.0).to_string(),
                );
            }
            HttpRequest {
                method: Method::Get,
                url: url.into(),
                headers: vec![("User-Agent".into(), USER_AGENT.into())],
                body: None,
            }
        }

        // The album only steers LRCLIB's lookup: a copy on a compilation files under another
        // album there, and title, artist and length already pin the recording.
        fn matches(&self, record: &Record) -> bool {
            let names = [
                (self.title, &record.track_name),
                (self.artist, &record.artist_name),
            ];
            names
                .into_iter()
                .all(|(expected, actual)| expected.is_empty() || same_name(expected, actual))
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

    // MusicBrainz writes `’` and keeps a trailing `?` where LRCLIB often has `'` or nothing,
    // so names compare by their letters and digits when they have any.
    fn same_name(expected: &str, actual: &str) -> bool {
        let fold = |name: &str| -> String {
            name.chars()
                .filter(|c| c.is_alphanumeric())
                .flat_map(char::to_lowercase)
                .collect()
        };
        match fold(expected) {
            folded if folded.is_empty() => expected.to_lowercase() == actual.trim().to_lowercase(),
            folded => folded == fold(actual),
        }
    }

    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Record {
        id: i64,
        track_name: String,
        artist_name: String,
        duration: f64,
        instrumental: bool,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        plain_lyrics: Option<String>,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        synced_lyrics: Option<String>,
    }

    impl Record {
        fn lyrics(self) -> Result<Option<Lyrics>, ()> {
            if self.id <= 0 {
                return Err(());
            }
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
                lrclib_id: self.id,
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
            compilation: false,
        };

        fn record() -> serde_json::Value {
            serde_json::json!({"id": 42, "trackName": "a & b", "artistName": "North", "albumName": "Example Album",
            "duration": 61.25, "instrumental": false, "plainLyrics": "A line", "syncedLyrics": null})
        }

        #[test]
        fn exact_signature_and_search_refuse_other_editions_and_ambiguous_results() {
            let request = TRACK.request(false);
            assert_eq!(
                request.headers,
                [("User-Agent".to_owned(), USER_AGENT.to_owned())]
            );
            assert!(request.body.is_none());
            let url = Url::parse(&request.url).unwrap();
            assert_eq!(url.path(), "/api/get");
            let tracks = [
                ("track_name", "A & B"),
                ("artist_name", "North"),
                ("album_name", "Example Album"),
            ];
            let mut exact = tracks.to_vec();
            exact.push(("duration", "61.25"));
            let expected = exact
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value.to_owned()));
            assert_eq!(
                url.query_pairs().into_owned().collect::<Vec<_>>(),
                expected.collect::<Vec<_>>()
            );
            let search_url = Url::parse(&TRACK.request(true).url).unwrap();
            assert_eq!(search_url.path(), "/api/search");
            let expected = tracks
                .into_iter()
                .map(|(key, value)| (key.to_owned(), value.to_owned()));
            assert_eq!(
                search_url.query_pairs().into_owned().collect::<Vec<_>>(),
                expected.collect::<Vec<_>>()
            );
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
            let mut spelled = record();
            spelled["trackName"] = serde_json::json!("A and B");
            assert!(search(vec![spelled.clone()]).is_none());
            spelled["trackName"] = serde_json::json!("A B");
            spelled["albumName"] = serde_json::json!("Greatest Hits");
            assert!(search(vec![spelled]).is_some());
            assert_eq!(TRACK.key().len(), 64);
        }

        #[test]
        fn compilation_rows_look_up_the_credited_artist_in_any_album() {
            let row = TrackDbRow {
                release_mbid: "r".into(),
                recording_mbid: "m".into(),
                title: "A & B".into(),
                duration_ms: Some(61_250),
                medium_no: None,
                track_no: None,
                release_title: "Hits 2012".into(),
                artist_mbid: Some(crate::catalogue::VARIOUS_ARTISTS_MBID.into()),
                artist_name: Some("Various Artists".into()),
            };
            let credited = Signature::for_recording_credit(row.clone(), Some("North".into()));
            let signature = Signature::new(&credited).unwrap();
            let url = Url::parse(&signature.request(false).url).unwrap();
            assert_eq!(
                url.query_pairs()
                    .map(|(key, _)| key.into_owned())
                    .collect::<Vec<_>>(),
                ["track_name", "artist_name", "duration"]
            );
            let mut other_album = record();
            other_album["albumName"] = serde_json::json!("Some Other Album");
            let decode = |signature: &Signature, record: &serde_json::Value| {
                signature
                    .decode(false, &serde_json::to_vec(record).unwrap())
                    .unwrap()
            };
            assert!(decode(&signature, &other_album).is_some());
            assert!(signature.without_album().is_none());
            let wide = TRACK.without_album().unwrap();
            assert!(!wide.request(false).url.contains("album_name"));
            let mut wrong_artist = other_album.clone();
            wrong_artist["artistName"] = serde_json::json!("South");
            assert!(decode(&signature, &wrong_artist).is_none());
            for credit in [None, Some("Various Artists".to_owned())] {
                let unresolved = Signature::for_recording_credit(row.clone(), credit);
                assert_eq!(unresolved.artist_name.as_deref(), Some("Various Artists"));
                assert_eq!(unresolved.release_title, "Hits 2012");
                assert!(Signature::new(&unresolved)
                    .unwrap()
                    .without_album()
                    .is_none());
            }
            let mut blank = row;
            blank.artist_mbid = Some("a".into());
            blank.release_title = " ".into();
            assert!(Signature::new(&blank).is_none());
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
