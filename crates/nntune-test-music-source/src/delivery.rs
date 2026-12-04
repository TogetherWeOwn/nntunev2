//! Short-lived signed file links and signed completion callbacks.

use std::collections::BTreeMap;

use hmac::{Hmac, KeyInit, Mac};
use serde_json::json;
use sha2::Sha256;

use crate::jobs::hex;
use crate::{error, respond, MusicSourceStub, Response, State};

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
    /// Callbacks of jobs terminal at `now`, each yielded exactly once and
    /// timestamped and signed at `now`, when it is released for delivery.
    pub fn take_callbacks(&self, now: u64) -> Vec<Callback> {
        let mut state = self.state.lock().unwrap();
        let mut callbacks = Vec::new();
        for job in state
            .jobs
            .iter_mut()
            .filter(|j| !j.callback_sent && self.terminal(j, now))
        {
            job.callback_sent = true;
            let Some(url) = job.callback_url.clone() else {
                continue;
            };
            let body = serde_json::to_vec(&self.job_json(job, now)).expect("json serializes");
            let headers = vec![
                ("Content-Type".into(), "application/json".into()),
                ("X-Music-Source-Timestamp".into(), now.to_string()),
                (
                    "X-Music-Source-Signature".into(),
                    callback_signature(&job.key, now, &body),
                ),
            ];
            callbacks.push(Callback { url, headers, body });
        }
        callbacks
    }

    fn link_sig(&self, job_id: &str, name: &str, expires: u64) -> String {
        let message = format!("{job_id}/{name}.{expires}");
        hmac_hex(&self.config.link_secret, message.as_bytes())
    }

    /// `GET /v1/jobs/{id}/files`: every stored file with a signed URL that
    /// shares one expiry. Empty until the job is `done`.
    pub(crate) fn files(&self, state: &State, key: &str, job_id: &str, now: u64) -> Response {
        let Some(job) = self.find(state, key, job_id) else {
            return error(404, "not_found", "unknown job");
        };
        let Some(expires) = now.checked_add(self.config.link_ttl_secs) else {
            return error(500, "clock_overflow", "link expiry overflows");
        };
        let files: Vec<_> = self.job_files(job, now).into_iter().map(|(name, content_type, bytes)| {
            let sig = self.link_sig(&job.id, &name, expires);
            let url = format!(
                "{}/v1/jobs/{}/files/{name}?expires={expires}&signature={sig}",
                self.config.base_url, job.id
            );
            json!({ "name": name, "bytes": bytes.len(), "content_type": content_type, "url": url })
        }).collect();
        let status = self.status(job, now);
        respond(
            200,
            json!({ "job": job.id, "status": status, "expires_at": expires, "files": files }),
        )
    }

    /// Serves a stored file for a valid link before `expires`. Like every
    /// other route it also needs the key that owns the job.
    pub(crate) fn file(
        &self,
        state: &State,
        key: &str,
        job_id: &str,
        name: &str,
        query: &BTreeMap<String, String>,
        now: u64,
    ) -> Response {
        let expires: u64 = query
            .get("expires")
            .and_then(|v| v.parse().ok())
            .unwrap_or(0);
        let signed = query.get("signature") == Some(&self.link_sig(job_id, name, expires));
        if !(signed && now < expires) {
            return error(403, "link_invalid_or_expired", "invalid or expired link");
        }
        let job = self.find(state, key, job_id);
        let files = job.map(|j| self.job_files(j, now)).unwrap_or_default();
        match files.into_iter().find(|f| f.0 == name) {
            Some((_, content_type, bytes)) => Response {
                status: 200,
                headers: vec![("Content-Type".into(), content_type.into())],
                body: bytes.to_vec(),
            },
            None => error(404, "not_found", "unknown file"),
        }
    }
}

#[cfg(test)]
mod tests;
