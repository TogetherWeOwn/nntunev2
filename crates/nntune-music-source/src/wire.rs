//! Wire contract v2 and the validated domain types built from it.
//!
//! Auth: `Authorization: Bearer <key>` on every `/v1` call, including the
//! download of a signed file URL, whose signature is bound to that key.
//!
//! - `GET  /v1/match?isrc=X` | `?upc=X` | `?artist=A&title=T` (+ `limit`)
//!   → 200 [`WireMatch`]; `duration` is in seconds.
//! - `POST /v1/jobs` [`WireJobStart`] → 202 [`WireJob`]. There is no
//!   idempotency key, so a start is sent once and never retried inline.
//! - `GET  /v1/jobs/{id}` → 200 [`WireJob`]; status `queued` | `running`
//!   | `done` | `partial` | `failed` (the last three are terminal).
//! - `GET  /v1/jobs/{id}/files` → 200 [`crate::link::WireFileList`]: each
//!   stored file with a short-lived signed URL (one expiry for the job).
//! - Errors `{"error": code}`: 400 bad query or body, 401/403 bad key, 404
//!   unknown job or catalogue entity, 422 unplayable job plan, 429
//!   `jobs_in_flight_limit` + `Retry-After` at the key's job cap.
//! - An optional `callback_url` requests a signed completion notice. Polling
//!   remains authoritative for job state and files.

use serde::{Deserialize, Serialize};

use crate::ids::{FileId, Isrc, JobId, SourceId, Upc};
use crate::MusicSourceError;

const MAX_TEXT: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireMatch {
    pub items: Vec<WireTrack>,
}

/// One `/v1/match` item. Fields NNTune does not use are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTrack {
    pub track_id: String,
    pub isrc: Option<String>,
    pub upc: Option<String>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    /// Seconds.
    pub duration: Option<u32>,
    pub title: String,
    /// Each element is an object with a `name` or a plain name string.
    #[serde(default)]
    pub artists: Vec<serde_json::Value>,
    pub album: Option<WireAlbum>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireAlbum {
    pub id: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireJobStart {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub quality: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub priority: Option<&'static str>,
}

/// Source text that may echo anything; `Debug` never prints it.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Hidden(pub String);

impl std::fmt::Debug for Hidden {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("<redacted>")
    }
}

/// The job object. Fields NNTune does not use are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireJob {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub catalog_id: String,
    pub status: String,
    #[serde(default)]
    pub tracks: Vec<WireJobTrack>,
}

/// One planned track. `file` is the stored file name once it is `done`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireJobTrack {
    pub status: String,
    pub isrc: Option<String>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    pub file: Option<String>,
    pub bytes: Option<u64>,
    pub error: Option<Hidden>,
}

/// What to search for. Artist and title are 1..=512 bytes after trimming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SearchQuery {
    Isrc(Isrc),
    Upc(Upc),
    ArtistTitle { artist: String, title: String },
}

impl SearchQuery {
    pub fn artist_title(artist: &str, title: &str) -> Result<Self, MusicSourceError> {
        Ok(Self::ArtistTitle {
            artist: text(artist)?,
            title: text(title)?,
        })
    }

    /// Query-string pairs for `GET /v1/match` (values not yet encoded).
    pub fn query_pairs(&self) -> Vec<(&'static str, &str)> {
        match self {
            Self::Isrc(isrc) => vec![("isrc", isrc.as_str())],
            Self::Upc(upc) => vec![("upc", upc.as_str())],
            Self::ArtistTitle { artist, title } => vec![("artist", artist), ("title", title)],
        }
    }
}

/// One search hit, validated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceTrack {
    pub source_id: SourceId,
    pub album_source_id: Option<SourceId>,
    pub isrc: Option<Isrc>,
    pub upc: Option<Upc>,
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    pub duration_ms: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FetchKind {
    Track,
    Album,
}

impl FetchKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Track => "track",
            Self::Album => "album",
        }
    }

    fn parse(raw: &str) -> Result<Self, MusicSourceError> {
        match raw {
            "track" => Ok(Self::Track),
            "album" => Ok(Self::Album),
            _ => Err(MusicSourceError::BadResponse("unknown kind")),
        }
    }
}

/// Start a fetch. `client_ref` (the request id) must be a valid opaque id;
/// the contract has no idempotency key, so it is not sent. If present,
/// `callback_url` must be a preconfigured HTTPS receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub kind: FetchKind,
    pub source_id: SourceId,
    pub client_ref: SourceId,
    pub callback_url: Option<String>,
    /// Asks the source to start this track now, ahead of its background queue.
    pub live: bool,
}

impl FetchRequest {
    pub fn to_wire(&self, quality: u8) -> WireJobStart {
        WireJobStart {
            kind: self.kind.as_str().to_owned(),
            id: self.source_id.to_string(),
            quality,
            callback_url: self.callback_url.clone(),
            priority: self.live.then_some("live"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchJob {
    pub job_id: JobId,
    pub kind: FetchKind,
    pub source_id: SourceId,
    pub state: JobState,
}

#[derive(Clone, PartialEq, Eq)]
pub enum JobState {
    Queued,
    Running,
    Completed {
        files: Vec<JobFile>,
    },
    /// `reason` is source text, trimmed to printable ASCII ≤512 bytes. It
    /// may echo anything the source chose, so `Debug` never prints it.
    Failed {
        reason: String,
    },
}

impl std::fmt::Debug for JobState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Queued => f.write_str("Queued"),
            Self::Running => f.write_str("Running"),
            Self::Completed { files } => f.debug_struct("Completed").field("files", files).finish(),
            Self::Failed { .. } => f.write_str("Failed { reason: <redacted> }"),
        }
    }
}

/// One finished audio file, named by the source. `bytes` is always set;
/// the contract publishes no digest, so `sha256` is `None` and the ingest
/// hashes while streaming.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobFile {
    pub file_id: FileId,
    pub isrc: Option<Isrc>,
    pub upc: Option<Upc>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    pub duration_ms: Option<u32>,
    pub bytes: Option<u64>,
    pub sha256: Option<String>,
}

fn text(raw: &str) -> Result<String, MusicSourceError> {
    let t = raw.trim();
    if t.is_empty() || t.len() > MAX_TEXT || t.chars().any(char::is_control) {
        return Err(MusicSourceError::InvalidInput(
            "text must be 1..=512 bytes, no control chars",
        ));
    }
    Ok(t.to_owned())
}

fn bad<T>(_: MusicSourceError, why: &'static str) -> Result<T, MusicSourceError> {
    Err(MusicSourceError::BadResponse(why))
}

fn opt<T>(
    raw: Option<&str>,
    parse: fn(&str) -> Result<T, MusicSourceError>,
    why: &'static str,
) -> Result<Option<T>, MusicSourceError> {
    match raw {
        None => Ok(None),
        Some(v) => parse(v).map(Some).or_else(|e| bad(e, why)),
    }
}

fn artist_names(artists: &[serde_json::Value]) -> String {
    let name = |a: &serde_json::Value| match a {
        serde_json::Value::String(n) => Some(n.trim().to_owned()),
        other => other["name"].as_str().map(|n| n.trim().to_owned()),
    };
    let names: Vec<String> = artists
        .iter()
        .filter_map(name)
        .filter(|n| !n.is_empty())
        .collect();
    names.join(", ")
}

impl TryFrom<WireTrack> for SourceTrack {
    type Error = MusicSourceError;
    fn try_from(w: WireTrack) -> Result<Self, Self::Error> {
        let album = w.album.unwrap_or(WireAlbum {
            id: None,
            title: None,
        });
        Ok(Self {
            source_id: SourceId::parse(&w.track_id).or_else(|e| bad(e, "bad track_id"))?,
            album_source_id: opt(album.id.as_deref(), SourceId::parse, "bad album id")?,
            isrc: opt(w.isrc.as_deref(), Isrc::parse, "bad isrc")?,
            upc: opt(w.upc.as_deref(), Upc::parse, "bad upc")?,
            artist: text(&artist_names(&w.artists)).or_else(|e| bad(e, "bad artists"))?,
            title: text(&w.title).or_else(|e| bad(e, "bad title"))?,
            album: opt(album.title.as_deref(), text, "bad album")?,
            disc_number: w.disc_number,
            track_number: w.track_number,
            duration_ms: w.duration.and_then(|s| s.checked_mul(1_000)),
        })
    }
}

impl TryFrom<WireJobTrack> for JobFile {
    type Error = MusicSourceError;
    fn try_from(w: WireJobTrack) -> Result<Self, Self::Error> {
        let (Some(name), Some(bytes)) = (w.file, w.bytes) else {
            return Err(MusicSourceError::BadResponse(
                "done track without file or bytes",
            ));
        };
        Ok(Self {
            file_id: FileId::parse(&name).or_else(|e| bad(e, "bad file name"))?,
            isrc: opt(w.isrc.as_deref(), Isrc::parse, "bad isrc")?,
            upc: None,
            disc_number: w.disc_number,
            track_number: w.track_number,
            duration_ms: None,
            bytes: Some(bytes),
            sha256: None,
        })
    }
}

impl TryFrom<WireJob> for FetchJob {
    type Error = MusicSourceError;
    /// `done` and `partial` both complete with the tracks that finished;
    /// the caller decides whether the one it needs is among them.
    fn try_from(w: WireJob) -> Result<Self, Self::Error> {
        let state = match w.status.as_str() {
            "queued" => JobState::Queued,
            "running" => JobState::Running,
            "done" | "partial" => {
                let done = w.tracks.into_iter().filter(|t| t.status == "done");
                let files: Vec<JobFile> = done.map(JobFile::try_from).collect::<Result<_, _>>()?;
                if files.is_empty() {
                    return Err(MusicSourceError::BadResponse("finished job has no files"));
                }
                let mut ids: Vec<&FileId> = files.iter().map(|f| &f.file_id).collect();
                ids.sort();
                if ids.windows(2).any(|w| w[0] == w[1]) {
                    return Err(MusicSourceError::BadResponse("duplicate file name"));
                }
                JobState::Completed { files }
            }
            "failed" => {
                let first = w.tracks.into_iter().find_map(|t| t.error);
                let reason: String = first
                    .map(|e| e.0)
                    .unwrap_or_default()
                    .chars()
                    .filter(|c| c.is_ascii_graphic() || *c == ' ')
                    .take(MAX_TEXT)
                    .collect();
                let reason = reason.trim().to_owned();
                JobState::Failed { reason }
            }
            _ => return Err(MusicSourceError::BadResponse("unknown job status")),
        };
        Ok(Self {
            job_id: JobId::parse(&w.id).or_else(|e| bad(e, "bad job id"))?,
            kind: FetchKind::parse(&w.kind)?,
            source_id: SourceId::parse(&w.catalog_id).or_else(|e| bad(e, "bad catalog_id"))?,
            state,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn match_item_maps_seconds_artists_and_album() {
        let json = r#"{"items":[{"track_id":"1068444","isrc":"GBDUW0000058","upc":"0724384960650",
            "disc_number":1,"track_number":3,"duration":301,"title":"Digital Love","version":null,
            "artists":[{"id":1,"name":"Duo"},"Guest"],"album":{"id":"0724384960650","title":"Al"},
            "quality":{"max_bit_depth":16,"hires":false}}]}"#;
        let w: WireMatch = serde_json::from_str(json).unwrap();
        let t = SourceTrack::try_from(w.items[0].clone()).unwrap();
        assert_eq!(t.isrc.unwrap().as_str(), "GBDUW0000058");
        assert_eq!(
            (t.disc_number, t.track_number, t.duration_ms),
            (Some(1), Some(3), Some(301_000))
        );
        assert_eq!(
            (t.artist.as_str(), t.album.as_deref()),
            ("Duo, Guest", Some("Al"))
        );
        assert_eq!(t.album_source_id.unwrap().as_str(), "0724384960650");
        let mut nameless = w.items[0].clone();
        nameless.artists = vec![serde_json::json!({"id": 1})];
        assert_eq!(
            SourceTrack::try_from(nameless),
            Err(MusicSourceError::BadResponse("bad artists"))
        );
    }

    #[test]
    fn job_states_parse_and_reject_garbage() {
        let job = |status: &str, tracks: &str| {
            let raw = format!(
                r#"{{"id":"0f6c-1","type":"album","catalog_id":"a1","quality":6,"status":"{status}",
                "progress":{{}},"assets":[],"tracks":[{tracks}]}}"#
            );
            FetchJob::try_from(serde_json::from_str::<WireJob>(&raw).unwrap())
        };
        let done = r#"{"status":"done","isrc":"GBDUW0000058","disc_number":1,"track_number":3,
            "file":"01-03.flac","bytes":41939257,"attempts":1,"format_id":6,"error":null}"#;
        let failed = r#"{"status":"failed","file":null,"error":"  no\u0007 luck sig=zzz "}"#;
        let JobState::Completed { files } =
            job("partial", &format!("{done},{failed}")).unwrap().state
        else {
            panic!()
        };
        assert_eq!((files.len(), files[0].file_id.as_str()), (1, "01-03.flac"));
        assert_eq!(
            (files[0].bytes, files[0].sha256.as_deref()),
            (Some(41_939_257), None)
        );

        let no_bytes = done.replace("41939257", "null");
        let err = MusicSourceError::BadResponse("done track without file or bytes");
        assert_eq!(job("done", &no_bytes), Err(err));
        let err = MusicSourceError::BadResponse("duplicate file name");
        assert_eq!(job("done", &format!("{done},{done}")), Err(err));
        let err = MusicSourceError::BadResponse("finished job has no files");
        assert_eq!(job("partial", failed), Err(err));
        assert_eq!(job("queued", "").unwrap().state, JobState::Queued);
        assert!(job("cancelled", "").is_err());

        let fail = job("failed", failed).unwrap();
        let reason = "no luck sig=zzz".to_owned();
        assert_eq!(fail.state, JobState::Failed { reason });
        assert!(!format!("{fail:?}").contains("zzz"));
        let raw: WireJobTrack = serde_json::from_str(failed).unwrap();
        assert!(!format!("{raw:?}").contains("zzz"));

        let path = r#"{"id":"../x","type":"track","catalog_id":"t1","status":"queued"}"#;
        assert!(FetchJob::try_from(serde_json::from_str::<WireJob>(path).unwrap()).is_err());
    }

    #[test]
    fn artist_title_query_is_trimmed_and_bounded() {
        let q = SearchQuery::artist_title(" A ", "T").unwrap();
        assert_eq!(q.query_pairs(), vec![("artist", "A"), ("title", "T")]);
        assert!(SearchQuery::artist_title("", "T").is_err());
        assert!(SearchQuery::artist_title("A", &"x".repeat(513)).is_err());
    }
}
