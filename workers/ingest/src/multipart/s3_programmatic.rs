//! Read-only recovery of the original programmatic completion.

use super::*;
use crate::multipart::completed_media;

impl S3CompletionSender {
    /// Recover the version only from a marker and composite checksum matching
    /// the original committed lease and part commitments. A missing match
    /// confers no authority to submit a second completion.
    pub async fn recover_programmatic_completion(
        &self,
        upload: &DurableUpload<'_>,
        part_checksums: &[[u8; 32]],
    ) -> Result<CompletedVersionedMedia, DispatchError> {
        let target = upload.target();
        let context = upload.context();
        let until = upload.usable_until();
        let configuration = context.identities[5];
        let header = nntune_core::media::Header::from_bytes(&context.header);
        let plan = Plan::new(target, header, context.plaintext_len)
            .map_err(|_| DispatchError::InvalidRequest)?;
        if !self.matches_storage(configuration, target.bucket)
            || part_checksums.len() != plan.part_count() as usize
        {
            return Err(DispatchError::InvalidRequest);
        }
        let observed = self
            .read_completion_head(
                CompletionReadRequest {
                    configuration,
                    bucket: target.bucket,
                    key: target.key,
                },
                until,
            )
            .await
            .map_err(|()| DispatchError::Unconfirmed(None))?;
        if now() >= until {
            return Err(DispatchError::Unconfirmed(None));
        }
        recovered_media(upload, part_checksums, observed)
    }
}

pub(super) fn recovered_media(
    upload: &DurableUpload<'_>,
    part_checksums: &[[u8; 32]],
    observed: CompletionReadResponse,
) -> Result<CompletedVersionedMedia, DispatchError> {
    let unconfirmed = || DispatchError::Unconfirmed(None);
    let context = upload.context();
    let expected_len = nntune_core::media::ciphertext_size(context.plaintext_len)
        .ok_or(DispatchError::InvalidRequest)?;
    let mut composite = Sha256::new();
    for checksum in part_checksums {
        composite.update(checksum);
    }
    let expected_sum = format!(
        "{}-{}",
        STANDARD.encode(composite.finalize()),
        part_checksums.len()
    );
    if observed.configuration != context.identities[5]
        || observed.content_length != Some(expected_len)
        || observed.composite_sha256.as_deref() != Some(expected_sum.as_str())
        || observed.marker.as_deref() != Some(upload.completion_marker())
    {
        return Err(unconfirmed());
    }
    let version = observed.version.as_deref().ok_or_else(unconfirmed)?;
    completed_media(upload.target(), expected_len, context, version)
        .map_err(|error| DispatchError::Unconfirmed(Some(error)))
}
