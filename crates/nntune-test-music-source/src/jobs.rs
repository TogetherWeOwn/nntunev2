//! Fetch jobs: creation with idempotency and the per-key cap, and
//! clock-driven progress `queued` -> `running` -> `completed` | `failed`.

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::{error, header, respond, MusicSourceStub, Request, Response, State};

pub(crate) struct Job {
    pub(crate) id: String,
    kind: &'static str,
    source_id: String,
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
        // Validate the request shape first, so a replayed token cannot smuggle
        // a malformed body past the 400s.
        let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
            return error(400, "bad_request", "body must be JSON");
        };
        // The client's id rule: 1..=128 of [A-Za-z0-9._-], but not "." or "..".
        let valid = |id: &&str| {
            (1..=128).contains(&id.len())
                && !matches!(*id, "." | "..")
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        let Some(source_id) = body["source_id"].as_str().filter(valid).map(str::to_string) else {
            return error(400, "bad_request", "source_id must be a valid id");
        };
        let kind: &'static str = match body["kind"].as_str() {
            Some("track") => "track",
            Some("album") => "album",
            _ => return error(400, "bad_request", "kind must be track or album"),
        };
        let idempotency =
            header(&request.headers, "idempotency-key").map(|i| (key.to_string(), i.to_string()));
        if let Some(index) = idempotency.as_ref().and_then(|i| state.idempotency.get(i)) {
            return respond(202, self.job_json(&state.jobs[*index], now));
        }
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
            return error(404, "not_found", "unknown source_id");
        }
        tracks.sort_by_key(|i| (catalogue[*i].disc_number, catalogue[*i].track_number));
        let active = state
            .jobs
            .iter()
            .filter(|j| j.key == key && !self.terminal(j, now))
            .count();
        if active >= self.config.concurrency_cap {
            let message = "too many active jobs for this key";
            return error(429, "concurrency_limit", message);
        }
        let job = Job {
            id: format!("job-{}", state.jobs.len() + 1),
            kind,
            source_id,
            key: key.to_string(),
            created: now,
            callback_url: body["callback_url"].as_str().map(str::to_string),
            callback_sent: false,
            tracks,
        };
        let response = respond(202, self.job_json(&job, now));
        if let Some(idempotency) = idempotency {
            state.idempotency.insert(idempotency, state.jobs.len());
        }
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
            "completed"
        }
    }

    pub(crate) fn terminal(&self, job: &Job, now: u64) -> bool {
        matches!(self.status(job, now), "completed" | "failed")
    }

    /// The wire job object. Files (`file_id` = `<job_id>.<n>`) appear once
    /// the job has completed.
    pub(crate) fn job_json(&self, job: &Job, now: u64) -> Value {
        let status = self.status(job, now);
        let mut body = json!({
            "job_id": job.id, "kind": job.kind, "source_id": job.source_id,
            "status": status, "files": [],
        });
        if status == "failed" {
            body["error"] = json!("source_unavailable");
        }
        if status == "completed" {
            let file = |(n, i): (usize, &usize)| {
                let t = &self.config.catalogue[*i];
                json!({
                    "file_id": format!("{}.{n}", job.id), "isrc": t.isrc, "upc": t.upc,
                    "disc_number": t.disc_number, "track_number": t.track_number,
                    "duration_ms": t.duration_ms, "bytes": t.flac.len(),
                    "sha256": hex(&Sha256::digest(&t.flac)),
                })
            };
            body["files"] = job.tracks.iter().enumerate().map(file).collect();
        }
        body
    }
}

#[cfg(test)]
mod tests;
