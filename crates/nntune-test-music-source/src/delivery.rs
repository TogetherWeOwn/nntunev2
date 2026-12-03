//! Short-lived signed file links and signed completion callbacks.

use std::collections::BTreeMap;

use hmac::{Hmac, KeyInit, Mac};
use serde_json::json;
use sha2::Sha256;

use crate::jobs::{hex, Job};
use crate::{error, respond, CatalogueTrack, MusicSourceStub, Response, State};

/// A completion callback the stub wants delivered to `url`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Callback {
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

fn hmac_hex(key: &[u8], message: &[u8]) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC takes any key length");
    mac.update(message);
    hex(&mac.finalize().into_bytes())
}

/// `sha256=<hex HMAC-SHA256(key, "<timestamp>.<body>")>`, the value of
/// `X-Music-Source-Signature`.
pub fn callback_signature(key: &str, timestamp: u64, body: &[u8]) -> String {
    let mut message = format!("{timestamp}.").into_bytes();
    message.extend_from_slice(body);
    format!("sha256={}", hmac_hex(key.as_bytes(), &message))
}

impl MusicSourceStub {
    /// Callbacks due at or before `now`, removed from the outbox. Each
    /// terminal job with a `callback_url` yields exactly one, timestamped
    /// and signed at `now`, when it is released for delivery.
    pub fn take_callbacks(&self, now: u64) -> Vec<Callback> {
        let mut state = self.state.lock().unwrap();
        self.advance(&mut state, now);
        let pending = std::mem::take(&mut state.outbox);
        let sign = |(url, key, body): (String, String, Vec<u8>)| {
            let signature = callback_signature(&key, now, &body);
            let headers = vec![
                ("Content-Type".into(), "application/json".into()),
                ("X-Music-Source-Timestamp".into(), now.to_string()),
                ("X-Music-Source-Signature".into(), signature),
            ];
            Callback { url, headers, body }
        };
        pending.into_iter().map(sign).collect()
    }

    /// Queues the unsigned callback of each newly terminal job.
    pub(crate) fn advance(&self, state: &mut State, now: u64) {
        let State { jobs, outbox, .. } = state;
        for job in jobs
            .iter_mut()
            .filter(|j| !j.callback_sent && self.terminal(j, now))
        {
            job.callback_sent = true;
            if let Some(url) = job.callback_url.clone() {
                let body = serde_json::to_vec(&self.job_json(job, now)).expect("json serializes");
                outbox.push((url, job.key.clone(), body));
            }
        }
    }

    fn link_sig(&self, file_id: &str, expires: u64) -> String {
        hmac_hex(
            &self.config.link_secret,
            format!("{file_id}.{expires}").as_bytes(),
        )
    }

    pub(crate) fn link(
        &self,
        state: &State,
        key: &str,
        job_id: &str,
        file_id: &str,
        now: u64,
    ) -> Response {
        let owned = self
            .find(state, key, job_id)
            .is_some_and(|j| self.status(j, now) == "completed");
        let in_job = self
            .file_track(state, file_id)
            .is_some_and(|(j, _)| j.id == job_id);
        if !(owned && in_job) {
            return error(404, "not_found", "unknown or unfinished file");
        }
        let Some(expires) = now.checked_add(self.config.link_ttl_secs) else {
            return error(500, "clock_overflow", "link expiry overflows");
        };
        let sig = self.link_sig(file_id, expires);
        let url = format!(
            "{}/v1/files/{file_id}?expires={expires}&sig={sig}",
            self.config.base_url
        );
        respond(200, json!({ "url": url, "expires_at": expires }))
    }

    /// Serves the FLAC for a valid link before `expires_at`; needs no API key.
    pub(crate) fn file(
        &self,
        state: &State,
        file_id: &str,
        query: &BTreeMap<String, String>,
        now: u64,
    ) -> Response {
        let expires: u64 = query
            .get("expires")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let valid = query.get("sig") == Some(&self.link_sig(file_id, expires)) && now < expires;
        match self.file_track(state, file_id) {
            Some((_, track)) if valid => Response {
                status: 200,
                headers: vec![("Content-Type".into(), "audio/flac".into())],
                body: track.flac.clone(),
            },
            _ => error(403, "forbidden", "invalid or expired link"),
        }
    }

    /// Resolves `file_id` (`<job_id>.<n>`) to its job and catalogue track.
    fn file_track<'a>(
        &'a self,
        state: &'a State,
        file_id: &str,
    ) -> Option<(&'a Job, &'a CatalogueTrack)> {
        let (job_id, n) = file_id.rsplit_once('.')?;
        let job = state.jobs.iter().find(|j| j.id == job_id)?;
        let index = n.parse::<usize>().ok().filter(|i| i.to_string() == n)?;
        Some((job, &self.config.catalogue[*job.tracks.get(index)?]))
    }
}

#[cfg(test)]
mod tests;
