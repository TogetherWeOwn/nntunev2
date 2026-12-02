//! Checkpoint-bound S3 multipart completion and its receipt validation.

use std::fmt::Write as _;

#[cfg(any(target_arch = "wasm32", feature = "upload-caller", test))]
use {
    super::session_upload::{now, DurableUpload},
    std::time::SystemTime,
};

use nntune_core::media_envelope::EnvelopeContext;
use quick_xml::escape::escape;

use super::{
    resume_checkpoint::{matches_checkpoint, ResumeBinding, ResumeCheckpoint},
    CompletedVersionedMedia, Completion, MultipartError, UploadTarget, UploadedPart,
    VersionedCompletionReply, S3_XML_NAMESPACE,
};

const MAX_UPLOAD_ID_BYTES: usize = 4096;

pub(crate) fn valid_upload_id(upload_id: &str) -> bool {
    (1..=MAX_UPLOAD_ID_BYTES).contains(&upload_id.len())
        && upload_id.bytes().all(|byte| byte.is_ascii_graphic())
}

pub struct SessionCompletion<'a> {
    #[cfg(any(target_arch = "wasm32", feature = "upload-caller", test))]
    binding: ResumeBinding<'a>,
    completion: Completion<'a>,
    context: &'a EnvelopeContext,
}

#[derive(Debug, PartialEq, Eq)]
pub enum PrepareError {
    CheckpointMismatch,
    EnvelopeContextMismatch,
    Parts(MultipartError),
}

/// Exact body for a signed CompleteMultipartUpload POST to this target.
pub struct CompletionRequest<'a> {
    pub configuration: [u8; 16],
    pub target: UploadTarget<'a>,
    pub body: Vec<u8>,
}

/// Attributes from the transport and the same bounded response to the POST.
pub struct CompletionResponse {
    pub configuration: [u8; 16],
    pub status: u16,
    pub body: Vec<u8>,
    /// Pass the response's version header, including any comma-joined repeats.
    pub version: Option<String>,
}

/// A checksum-enabled HEAD for the object of the recorded upload.
#[cfg(any(target_arch = "wasm32", feature = "upload-caller", test))]
pub struct CompletionReadRequest<'a> {
    pub configuration: [u8; 16],
    pub bucket: &'a str,
    pub key: &'a str,
}

#[cfg(any(target_arch = "wasm32", feature = "upload-caller", test))]
pub struct CompletionReadResponse {
    pub configuration: [u8; 16],
    pub content_length: Option<u64>,
    pub composite_sha256: Option<String>,
    pub marker: Option<String>,
    pub version: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum DispatchError {
    InvalidRequest,
    /// The caller must reconcile the locked session before further S3 actions.
    Unconfirmed(Option<MultipartError>),
}

impl<'a> SessionCompletion<'a> {
    #[cfg(target_arch = "wasm32")]
    pub(super) fn from_confirmed_parts(
        binding: ResumeBinding<'a>,
        context: &'a EnvelopeContext,
        receipts: Vec<UploadedPart<'a>>,
    ) -> Result<Self, DispatchError> {
        if !binding.matches_context(context) {
            return Err(DispatchError::InvalidRequest);
        }
        let completion = binding
            .plan
            .complete(receipts)
            .map_err(|_| DispatchError::InvalidRequest)?;
        Ok(Self {
            binding,
            completion,
            context,
        })
    }

    /// Use the binding from the authorized session, its trusted checkpoint and
    /// locally verified parts. The caller enforces reservation ownership,
    /// request fingerprint, lease and expiry before any provider operation.
    /// Environment, library, object and generation use compact lowercase UUIDs.
    /// The session ID is the exact identity from the trusted reservation.
    pub fn prepare(
        expected: ResumeBinding<'a>,
        context: &'a EnvelopeContext,
        receipts: Vec<UploadedPart<'a>>,
        checkpoint: &ResumeCheckpoint<'_>,
    ) -> Result<Self, PrepareError> {
        if !matches_checkpoint(expected, &receipts, checkpoint) {
            return Err(PrepareError::CheckpointMismatch);
        }
        if !expected.matches_context(context) {
            return Err(PrepareError::EnvelopeContextMismatch);
        }
        let completion = expected
            .plan
            .complete(receipts)
            .map_err(PrepareError::Parts)?;
        Ok(Self {
            #[cfg(any(target_arch = "wasm32", feature = "upload-caller", test))]
            binding: expected,
            completion,
            context,
        })
    }

    pub fn manifest(&self) -> impl Iterator<Item = (u32, &str, &str)> + use<'_, 'a> {
        self.completion.manifest()
    }

    #[cfg(target_arch = "wasm32")]
    pub(super) fn kofra_checksum(&self, upload: &DurableUpload<'_>) -> Result<&str, DispatchError> {
        if !upload.matches(self.binding, self.context) || self.validate_request().is_err() {
            return Err(DispatchError::InvalidRequest);
        }
        Ok(&self.completion.checksum)
    }

    /// Dispatch the authorized checkpoint once. The transport must sign the
    /// exact body for its independently configured bucket and upload ID, cap
    /// its response read at MAX_COMPLETION_BODY, and disable retries and redirects.
    pub async fn dispatch(
        self,
        send: impl AsyncFnOnce(CompletionRequest<'a>) -> Result<CompletionResponse, ()>,
    ) -> Result<CompletedVersionedMedia, DispatchError> {
        self.dispatch_once(send).await
    }

    async fn dispatch_once(
        &self,
        send: impl AsyncFnOnce(CompletionRequest<'a>) -> Result<CompletionResponse, ()>,
    ) -> Result<CompletedVersionedMedia, DispatchError> {
        self.validate_request()
            .map_err(|_| DispatchError::InvalidRequest)?;
        let (target, _) = self.completion.object();
        let mut body = format!("<CompleteMultipartUpload xmlns=\"{S3_XML_NAMESPACE}\">");
        for (number, etag, checksum) in self.manifest() {
            write!(body, "<Part><PartNumber>{number}</PartNumber><ETag>{}</ETag><ChecksumSHA256>{checksum}</ChecksumSHA256></Part>", escape(etag))
                .map_err(|_| DispatchError::InvalidRequest)?;
        }
        body.push_str("</CompleteMultipartUpload>");
        let response = send(CompletionRequest {
            configuration: self.context.identities[5],
            target,
            body: body.into_bytes(),
        })
        .await
        .map_err(|()| DispatchError::Unconfirmed(None))?;
        let version = response.version.as_deref();
        let reply = VersionedCompletionReply {
            configuration: response.configuration,
            status: response.status,
            body: &response.body,
            version_headers: version.as_slice(),
        };
        self.completion
            .verify_versioned_reply(self.context, reply)
            .map_err(|error| DispatchError::Unconfirmed(Some(error)))
    }

    /// Under the original durable upload lease, retry an ambiguous transport
    /// result with a read only. A different lease or an older upload without
    /// the initiation marker cannot establish which version was committed.
    #[cfg(any(target_arch = "wasm32", feature = "upload-caller", test))]
    pub async fn dispatch_durable(
        self,
        upload: &DurableUpload<'_>,
        send: impl AsyncFnOnce(CompletionRequest<'a>, SystemTime) -> Result<CompletionResponse, ()>,
        read: impl AsyncFnOnce(
            CompletionReadRequest<'a>,
            SystemTime,
        ) -> Result<CompletionReadResponse, ()>,
    ) -> Result<CompletedVersionedMedia, DispatchError> {
        self.dispatch_durable_with_clock(upload, send, read, now)
            .await
    }

    #[cfg(any(target_arch = "wasm32", feature = "upload-caller", test))]
    async fn dispatch_durable_with_clock(
        self,
        upload: &DurableUpload<'_>,
        send: impl AsyncFnOnce(CompletionRequest<'a>, SystemTime) -> Result<CompletionResponse, ()>,
        read: impl AsyncFnOnce(
            CompletionReadRequest<'a>,
            SystemTime,
        ) -> Result<CompletionReadResponse, ()>,
        now: impl Fn() -> SystemTime,
    ) -> Result<CompletedVersionedMedia, DispatchError> {
        let until = upload.usable_until();
        if now() >= until || !upload.matches(self.binding, self.context) {
            return Err(DispatchError::InvalidRequest);
        }
        match self
            .dispatch_once(async |request| send(request, until).await)
            .await
        {
            Ok(_) if now() >= until => return Err(DispatchError::Unconfirmed(None)),
            Err(DispatchError::Unconfirmed(None)) if now() < until => {}
            result => return result,
        }
        let (target, ciphertext_len) = self.completion.object();
        let unconfirmed = DispatchError::Unconfirmed(None);
        let observed = read(
            CompletionReadRequest {
                configuration: self.binding.configuration,
                bucket: target.bucket,
                key: target.key,
            },
            until,
        )
        .await
        .map_err(|()| DispatchError::Unconfirmed(None))?;
        if now() >= until
            || observed.configuration != self.binding.configuration
            || observed.content_length != Some(ciphertext_len)
            || observed.composite_sha256.as_deref() != Some(self.completion.checksum.as_str())
            || observed.marker.as_deref() != Some(upload.completion_marker())
        {
            return Err(unconfirmed);
        }
        self.completion
            .bind_version(
                self.context,
                observed.version.as_deref().ok_or(unconfirmed)?,
            )
            .map_err(|error| DispatchError::Unconfirmed(Some(error)))
    }

    /// Capture the media version from the same completion response as the
    /// checksum, using the trusted session's context. Use this exact pin for
    /// subsequent HEAD and authenticated readback. The receipt conveys no
    /// publication authority. An ambiguous post-dispatch outcome requires
    /// fenced reconciliation before further upload actions.
    pub fn verify_completion(
        &self,
        reply: VersionedCompletionReply<'_>,
    ) -> Result<CompletedVersionedMedia, MultipartError> {
        self.validate_request()?;
        self.completion.verify_versioned_reply(self.context, reply)
    }

    fn validate_request(&self) -> Result<(), MultipartError> {
        if !valid_upload_id(self.completion.object().0.upload_id) {
            return Err(MultipartError::CompletionIdentity);
        }
        if self.manifest().any(|(_, etag, _)| {
            etag.chars()
                .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
        }) {
            return Err(MultipartError::PartReceipt);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multipart::Plan;
    use nntune_core::origin_sealer::OriginSealer;
    use std::{
        cell::Cell,
        time::{Duration, UNIX_EPOCH},
    };

    #[tokio::test]
    async fn durable_completion_respects_expiry_before_and_during_transport() {
        let sealer = OriginSealer::new(1).unwrap();
        let mut identities = [[0; 16]; 6];
        for id in &mut identities {
            id[6] = 0x40;
            id[8] = 0x80;
        }
        let context = EnvelopeContext {
            identities,
            plaintext_len: 1,
            header: sealer.header().to_bytes(),
        };
        let id = hex::encode(identities[0]);
        let key = format!("media/{id}/{id}");
        let target = UploadTarget {
            bucket: "test-bucket",
            key: &key,
            upload_id: "opaque",
        };
        let plan = Plan::new(target, sealer.header(), 1).unwrap();
        let binding = ResumeBinding {
            plan,
            configuration: identities[5],
            environment: &id,
            library: &id,
            session: "fixture-session",
            object: &id,
            generation: &id,
            envelope_scheme: 2,
        };
        let part =
            crate::multipart::UploadPart::new(plan, 1, vec![0; plan.ciphertext_len as usize]);
        let deadline = UNIX_EPOCH + Duration::from_secs(1);
        let upload = DurableUpload::new(target, &context, binding.session, deadline);
        for (expiry_phase, successful_post) in
            [(0, false), (1, false), (1, true), (2, false), (3, false)]
        {
            let phase = Cell::new(0);
            let now = || {
                if phase.get() >= expiry_phase {
                    deadline
                } else {
                    UNIX_EPOCH
                }
            };
            let receipt = part
                .verify_reply("\"test-tag\"".into(), part.request().3)
                .unwrap();
            let completion = plan.complete(vec![receipt]).unwrap();
            let checksum = completion.checksum.clone();
            let (_, len) = completion.object();
            let body = format!("<CompleteMultipartUploadResult><Bucket>test-bucket</Bucket><Key>{key}</Key><ChecksumSHA256>{checksum}</ChecksumSHA256></CompleteMultipartUploadResult>");
            let session = SessionCompletion {
                binding,
                completion,
                context: &context,
            };
            let result = session
                .dispatch_durable_with_clock(
                    &upload,
                    async |_, _| {
                        phase.set(1);
                        successful_post
                            .then(|| CompletionResponse {
                                configuration: binding.configuration,
                                status: 200,
                                body: body.into_bytes(),
                                version: Some("fixture-version".into()),
                            })
                            .ok_or(())
                    },
                    async |_, _| {
                        phase.set(2);
                        Ok(CompletionReadResponse {
                            configuration: binding.configuration,
                            content_length: Some(len),
                            composite_sha256: Some(checksum),
                            marker: Some(upload.completion_marker().into()),
                            version: Some("fixture-version".into()),
                        })
                    },
                    now,
                )
                .await;
            assert_eq!(phase.get(), expiry_phase.min(2));
            let expected = match expiry_phase {
                0 => Some(DispatchError::InvalidRequest),
                3 => None,
                _ => Some(DispatchError::Unconfirmed(None)),
            };
            assert_eq!(result.err(), expected);
        }
    }
}
