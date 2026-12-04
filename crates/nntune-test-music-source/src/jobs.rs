//! Fetch jobs: creation under the per-key cap, and clock-driven progress
//! `queued` -> `running` -> `done` | `failed`. There is no idempotency key.

use serde_json::{json, Value};

use crate::{error, respond, MusicSourceStub, Request, Response, State};

/// Quality codes a job accepts; 27 is the default.
const QUALITIES: [u64; 4] = [27, 7, 6, 5];
/// A synthetic placeholder listed as an album job's cover art.
pub(crate) const COVER: &[u8] = b"\xFF\xD8\xFF\xD9";

pub(crate) struct Job {
    pub(crate) id: String,
    kind: &'static str,
    source_id: String,
    quality: u64,
    pub(crate) key: String,
    created: u64,
    pub(crate) callback_url: Option<String>,
    pub(crate) callback_sent: bool,
    /// Catalogue indexes, in disc and track order.
    pub(crate) tracks: Vec<usize>,
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

impl MusicSourceStub {
    pub(crate) fn create_job(
        &self,
        state: &mut State,
        key: &str,
        request: &Request,
        now: u64,
    ) -> Response {
        let Ok(Value::Object(body)) = serde_json::from_slice::<Value>(&request.body) else {
            return error(400, "invalid_json", "body must be a JSON object");
        };
        let known = ["type", "id", "quality", "callback_url"];
        if body.keys().any(|k| !known.contains(&k.as_str())) {
            return error(400, "unknown_field", "unknown field");
        }
        // The client's id rule: 1..=128 of [A-Za-z0-9._-], but not "." or "..".
        let valid = |id: &String| {
            (1..=128).contains(&id.len())
                && !matches!(id.as_str(), "." | "..")
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        let id = match &body.get("id") {
            Some(Value::String(id)) => Some(id.clone()),
            Some(Value::Number(id)) => Some(id.to_string()),
            _ => None,
        };
        let Some(source_id) = id.filter(valid) else {
            return error(400, "invalid_identifier", "id must be a valid id");
        };
        let kind: &'static str = match body.get("type").and_then(Value::as_str) {
            Some("track") => "track",
            Some("album") => "album",
            _ => return error(400, "invalid_job_type", "type must be track or album"),
        };
        let quality = match body.get("quality") {
            None | Some(Value::Null) => 27,
            Some(q) => match q.as_u64().filter(|q| QUALITIES.contains(q)) {
                Some(q) => q,
                None => return error(400, "invalid_quality", "unknown quality"),
            },
        };
        let catalogue = &self.config.catalogue;
        let mut tracks: Vec<usize> = (0..catalogue.len())
            .filter(|i| match kind {
                "track" => catalogue[*i].source_id == source_id,
                _ => catalogue[*i].album_source_id == source_id,
            })
            .collect();
        // A track id names one track: take the first catalogue match.
        tracks.truncate(if kind == "track" { 1 } else { usize::MAX });
        if tracks.is_empty() {
            return error(404, "not_found", "unknown catalogue id");
        }
        tracks.sort_by_key(|i| (catalogue[*i].disc_number, catalogue[*i].track_number));
        let active = state
            .jobs
            .iter()
            .filter(|j| j.key == key && !self.terminal(j, now))
            .count();
        if active >= self.config.concurrency_cap {
            let message = "too many active jobs for this key";
            return error(429, "jobs_in_flight_limit", message);
        }
        let job = Job {
            id: format!("job-{}", state.jobs.len() + 1),
            kind,
            source_id,
            quality,
            key: key.to_string(),
            created: now,
            callback_url: body
                .get("callback_url")
                .and_then(Value::as_str)
                .map(str::to_string),
            callback_sent: false,
            tracks,
        };
        let response = respond(202, self.job_json(&job, now));
        state.jobs.push(job);
        response
    }

    /// Jobs are visible only to the key that created them.
    pub(crate) fn find<'a>(&self, state: &'a State, key: &str, id: &str) -> Option<&'a Job> {
        state.jobs.iter().find(|j| j.id == id && j.key == key)
    }

    pub(crate) fn status(&self, job: &Job, now: u64) -> &'static str {
        // Before its creation time a job is only queued, never terminal.
        let Some(elapsed) = now.checked_sub(job.created) else {
            return "queued";
        };
        if elapsed < self.config.start_after_secs {
            "queued"
        } else if elapsed < self.config.complete_after_secs {
            "running"
        } else if self.config.fail_source_ids.contains(&job.source_id) {
            "failed"
        } else {
            "done"
        }
    }

    pub(crate) fn terminal(&self, job: &Job, now: u64) -> bool {
        matches!(self.status(job, now), "done" | "failed")
    }

    /// Track file names: `<disc>-<track>` (two digits each), or
    /// `track-<n>` for track 0 or a repeat; then `.flac`.
    pub(crate) fn track_names(&self, job: &Job) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for (n, i) in job.tracks.iter().enumerate() {
            let t = &self.config.catalogue[*i];
            let mut stem = format!("{:02}-{:02}", t.disc_number, t.track_number);
            if t.track_number == 0 || names.contains(&format!("{stem}.flac")) {
                stem = format!("track-{:03}", n + 1);
            }
            names.push(format!("{stem}.flac"));
        }
        names
    }

    /// Stored files of a `done` job: `(name, content type, bytes)`, the
    /// tracks then (album jobs) `cover.jpg`.
    pub(crate) fn job_files(&self, job: &Job, now: u64) -> Vec<(String, &'static str, &[u8])> {
        if self.status(job, now) != "done" {
            return Vec::new();
        }
        let tracks = job
            .tracks
            .iter()
            .map(|i| &self.config.catalogue[*i].flac[..]);
        let names = self.track_names(job).into_iter().zip(tracks);
        let mut files: Vec<_> = names.map(|(n, f)| (n, "audio/flac", f)).collect();
        if job.kind == "album" {
            files.push(("cover.jpg".into(), "image/jpeg", COVER));
        }
        files
    }

    /// The wire job object.
    pub(crate) fn job_json(&self, job: &Job, now: u64) -> Value {
        let status = self.status(job, now);
        let names = self.track_names(job);
        let tracks: Vec<Value> = job
            .tracks
            .iter()
            .zip(&names)
            .map(|(i, name)| {
                let t = &self.config.catalogue[*i];
                let done = status == "done";
                json!({
                    "track_id": t.source_id, "disc_number": t.disc_number,
                    "track_number": t.track_number, "title": t.title, "isrc": t.isrc,
                    "status": status, "attempts": u32::from(status != "queued"),
                    "file": done.then_some(name), "bytes": done.then_some(t.flac.len()),
                    "format_id": done.then_some(6),
                    "error": (status == "failed").then_some("source_unavailable"),
                })
            })
            .collect();
        let files = self.job_files(job, now);
        let assets = match job.kind {
            "album" => json!([{ "kind": "cover", "status": status,
                "file": (status == "done").then_some("cover.jpg"), "error": null }]),
            _ => json!([]),
        };
        let done = if status == "done" {
            job.tracks.len()
        } else {
            0
        };
        json!({
            "id": job.id, "type": job.kind, "catalog_id": job.source_id,
            "quality": job.quality, "status": status, "title": null, "upc": null,
            "progress": {
                "tracks_total": job.tracks.len(),
                "tracks_done": done,
                "files": files.len(),
                "bytes": files.iter().map(|f| f.2.len()).sum::<usize>(),
            },
            "tracks": tracks, "assets": assets,
        })
    }
}

#[cfg(test)]
mod tests;
