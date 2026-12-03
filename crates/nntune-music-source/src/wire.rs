//! Wire contract v1 and the validated domain types built from it.
//!
//! Auth: `Authorization: Bearer <key>` on every `/v1` call; the signed file
//! URL carries its own signature and no auth header.
//!
//! - `GET  /v1/search?isrc=X` | `?upc=X` | `?artist=A&title=T` → 200 [`WireSearch`]
//! - `POST /v1/jobs` `WireJobStart` + `Idempotency-Key: <client_ref>` → 202 [`WireJob`]
//! - `GET  /v1/jobs/{job_id}` → 200 [`WireJob`] (`files` only when completed)
//! - `POST /v1/jobs/{job_id}/files/{file_id}/link` → 200 `WireLink` (≤300 s)
//! - Errors: `WireError`; 401 bad key, 404 unknown id, 400 bad query,
//!   429 `concurrency_limit` + `Retry-After` when the key's active jobs ≥ cap.
//! - Callback (optional, on completed|failed): `POST callback_url`, body a
//!   [`WireJob`], headers `X-Music-Source-Timestamp` and
//!   `X-Music-Source-Signature: sha256=<hex HMAC-SHA256(key, "<ts>.<body>")>`.
//!   A callback is only a trigger: verify it, then re-read the job.

use serde::{Deserialize, Serialize};

use crate::ids::{FileId, Isrc, JobId, SourceId, Upc};
use crate::MusicSourceError;

const MAX_TEXT: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireSearch {
    pub results: Vec<WireTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireTrack {
    pub source_id: String,
    pub kind: String,
    pub album_source_id: Option<String>,
    pub isrc: Option<String>,
    pub upc: Option<String>,
    pub artist: String,
    pub title: String,
    pub album: Option<String>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    pub duration_ms: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireJobStart {
    pub kind: String,
    pub source_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
}

/// Also the callback body. `Debug` redacts `error`, which may echo
/// anything the source chose.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireJob {
    pub job_id: String,
    pub kind: String,
    pub source_id: String,
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub files: Vec<WireFile>,
}

impl std::fmt::Debug for WireJob {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WireJob")
            .field("job_id", &self.job_id)
            .field("kind", &self.kind)
            .field("source_id", &self.source_id)
            .field("status", &self.status)
            .field("error", &self.error.as_ref().map(|_| "<redacted>"))
            .field("files", &self.files)
            .finish()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireFile {
    pub file_id: String,
    pub isrc: Option<String>,
    pub upc: Option<String>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    pub duration_ms: Option<u32>,
    pub bytes: Option<u64>,
    pub sha256: Option<String>,
}

/// No `Debug`: `message` is free provider text.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    pub error: String,
    pub message: Option<String>,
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

    /// Query-string pairs for `GET /v1/search` (values not yet encoded).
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

/// Start a fetch. `client_ref` (the request id) is the idempotency key and
/// must be a valid opaque id; `callback_url` is set by the caller's route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub kind: FetchKind,
    pub source_id: SourceId,
    pub client_ref: SourceId,
    pub callback_url: Option<String>,
}

impl FetchRequest {
    pub fn to_wire(&self) -> WireJobStart {
        WireJobStart {
            kind: self.kind.as_str().to_owned(),
            source_id: self.source_id.to_string(),
            callback_url: self.callback_url.clone(),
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

/// One finished file. `sha256` is lowercase hex when present.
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

impl TryFrom<WireTrack> for SourceTrack {
    type Error = MusicSourceError;
    fn try_from(w: WireTrack) -> Result<Self, Self::Error> {
        if w.kind != "track" {
            return Err(MusicSourceError::BadResponse("search hit is not a track"));
        }
        Ok(Self {
            source_id: SourceId::parse(&w.source_id).or_else(|e| bad(e, "bad source_id"))?,
            album_source_id: opt(
                w.album_source_id.as_deref(),
                SourceId::parse,
                "bad album id",
            )?,
            isrc: opt(w.isrc.as_deref(), Isrc::parse, "bad isrc")?,
            upc: opt(w.upc.as_deref(), Upc::parse, "bad upc")?,
            artist: text(&w.artist).or_else(|e| bad(e, "bad artist"))?,
            title: text(&w.title).or_else(|e| bad(e, "bad title"))?,
            album: opt(w.album.as_deref(), text, "bad album")?,
            disc_number: w.disc_number,
            track_number: w.track_number,
            duration_ms: w.duration_ms,
        })
    }
}

impl TryFrom<WireFile> for JobFile {
    type Error = MusicSourceError;
    fn try_from(w: WireFile) -> Result<Self, Self::Error> {
        let sha256 = match w.sha256 {
            Some(h)
                if h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) =>
            {
                Some(h)
            }
            Some(_) => return Err(MusicSourceError::BadResponse("bad sha256")),
            None => None,
        };
        Ok(Self {
            file_id: FileId::parse(&w.file_id).or_else(|e| bad(e, "bad file_id"))?,
            isrc: opt(w.isrc.as_deref(), Isrc::parse, "bad isrc")?,
            upc: opt(w.upc.as_deref(), Upc::parse, "bad upc")?,
            disc_number: w.disc_number,
            track_number: w.track_number,
            duration_ms: w.duration_ms,
            bytes: w.bytes,
            sha256,
        })
    }
}

impl TryFrom<WireJob> for FetchJob {
    type Error = MusicSourceError;
    fn try_from(w: WireJob) -> Result<Self, Self::Error> {
        if w.status != "completed" && !w.files.is_empty() {
            return Err(MusicSourceError::BadResponse("files on an unfinished job"));
        }
        let state = match w.status.as_str() {
            "queued" => JobState::Queued,
            "running" => JobState::Running,
            "completed" => {
                if w.files.is_empty() {
                    return Err(MusicSourceError::BadResponse("completed job has no files"));
                }
                let files: Vec<JobFile> = w
                    .files
                    .into_iter()
                    .map(JobFile::try_from)
                    .collect::<Result<_, _>>()?;
                let mut ids: Vec<&FileId> = files.iter().map(|f| &f.file_id).collect();
                ids.sort();
                if ids.windows(2).any(|w| w[0] == w[1]) {
                    return Err(MusicSourceError::BadResponse("duplicate file_id"));
                }
                JobState::Completed { files }
            }
            "failed" => {
                let reason: String = w
                    .error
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
            job_id: JobId::parse(&w.job_id).or_else(|e| bad(e, "bad job_id"))?,
            kind: FetchKind::parse(&w.kind)?,
            source_id: SourceId::parse(&w.source_id).or_else(|e| bad(e, "bad source_id"))?,
            state,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_hit_round_trips_from_contract_json() {
        let json = r#"{"results":[{"source_id":"t1","kind":"track","album_source_id":"a1",
            "isrc":"USRC17607839","upc":null,"artist":"A","title":"T","album":"Al",
            "disc_number":1,"track_number":2,"duration_ms":180000}]}"#;
        let w: WireSearch = serde_json::from_str(json).unwrap();
        let t = SourceTrack::try_from(w.results[0].clone()).unwrap();
        assert_eq!(t.isrc.unwrap().as_str(), "USRC17607839");
        assert_eq!((t.disc_number, t.track_number), (Some(1), Some(2)));
        assert!(t.upc.is_none());
    }

    #[test]
    fn job_states_parse_and_reject_garbage() {
        let done = r#"{"job_id":"j1","kind":"album","source_id":"a1","status":"completed",
            "files":[{"file_id":"f1","isrc":"USRC17607839","bytes":10,"sha256":"%"}]}"#;
        let sha = "a".repeat(64);
        let w: WireJob = serde_json::from_str(&done.replace('%', &sha)).unwrap();
        let JobState::Completed { files } = FetchJob::try_from(w).unwrap().state else {
            panic!()
        };
        assert_eq!(files[0].sha256.as_deref(), Some(sha.as_str()));

        let w: WireJob = serde_json::from_str(&done.replace('%', "ABC")).unwrap();
        assert_eq!(
            FetchJob::try_from(w),
            Err(MusicSourceError::BadResponse("bad sha256"))
        );

        let dup = done
            .replace("%", &sha)
            .replace(r#"}]}"#, r#"},{"file_id":"f1"}]}"#);
        let w: WireJob = serde_json::from_str(&dup).unwrap();
        let err = MusicSourceError::BadResponse("duplicate file_id");
        assert_eq!(FetchJob::try_from(w), Err(err));

        let failed = r#"{"job_id":"j1","kind":"track","source_id":"t1","status":"failed","error":"  no\u0007 luck sig=zzz "}"#;
        let job = FetchJob::try_from(serde_json::from_str::<WireJob>(failed).unwrap()).unwrap();
        let reason = "no luck sig=zzz".to_owned();
        assert_eq!(job.state, JobState::Failed { reason });
        assert!(!format!("{job:?}").contains("zzz"));
        let raw: WireJob = serde_json::from_str(failed).unwrap();
        assert!(!format!("{raw:?}").contains("zzz"));

        let early = r#"{"job_id":"j1","kind":"track","source_id":"t1","status":"queued","files":[{"file_id":"f1"}]}"#;
        let err = MusicSourceError::BadResponse("files on an unfinished job");
        assert_eq!(
            FetchJob::try_from(serde_json::from_str::<WireJob>(early).unwrap()),
            Err(err)
        );

        let path = r#"{"job_id":"../x","kind":"track","source_id":"t1","status":"queued"}"#;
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
