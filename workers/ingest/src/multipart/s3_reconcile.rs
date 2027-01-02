use super::{encode_query_value, Digest, S3CompletionSender, Sha256, SignedRequest, SystemTime};
use crate::multipart::{s3_xml::Element, session_completion::valid_upload_id};

impl S3CompletionSender {
    pub(crate) fn multipart_scope(&self) -> ([u8; 16], &str) {
        (self.configuration, &self.bucket)
    }

    pub(crate) async fn find_incomplete(&self, key: &str, until: SystemTime) -> Result<String, ()> {
        // A bucket-wide listing cannot stay inside a preview's prefix.
        if !self.storage.is_identity() {
            return Err(());
        }
        let reply = self
            .signed_request(
                SignedRequest {
                    configuration: self.configuration,
                    bucket: &self.bucket,
                    key: "",
                    method: "GET",
                    query: format!("max-uploads=2&prefix={}&uploads=", encode_query_value(key)),
                    body: &[],
                    payload_hash: hex::encode(Sha256::digest([])),
                    operation_headers: &[],
                },
                until,
            )
            .await?;
        if reply.status != 200 {
            return Err(());
        }
        let result = Element::document(&reply.body, "ListMultipartUploadsResult")?;
        let markers = ["KeyMarker", "UploadIdMarker", "Delimiter"];
        let next_markers = ["NextKeyMarker", "NextUploadIdMarker"];
        if result.field("Bucket")? != Some(self.bucket.as_str())
            || result.field("Prefix")? != Some(key)
            || result.field("IsTruncated")? != Some("false")
            || result
                .field("MaxUploads")?
                .is_some_and(|value| value != "2")
            || result.children.iter().any(|child| {
                let name = child.name.as_str();
                !matches!(
                    name,
                    "Bucket" | "Prefix" | "IsTruncated" | "MaxUploads" | "Upload"
                ) && !markers.contains(&name)
                    && !next_markers.contains(&name)
            })
        {
            return Err(());
        }
        for field in markers {
            if result.field(field)?.is_some_and(|value| !value.is_empty()) {
                return Err(());
            }
        }
        // Complete pages can still echo next markers. Never follow them.
        for field in next_markers {
            result.field(field)?;
        }
        let mut candidate = None;
        for (index, upload) in result
            .children
            .iter()
            .filter(|child| child.name == "Upload")
            .enumerate()
        {
            let returned_key = upload.field("Key")?.ok_or(())?;
            let id = upload.field("UploadId")?.ok_or(())?;
            if index >= 2 || !returned_key.starts_with(key) || !valid_upload_id(id) {
                return Err(());
            }
            if returned_key == key && candidate.replace(id).is_some() {
                return Err(());
            }
        }
        candidate.map(str::to_owned).ok_or(())
    }

    pub(crate) async fn abort_incomplete(
        &self,
        key: &str,
        id: &str,
        until: SystemTime,
    ) -> Result<(), ()> {
        if !self.storage.is_identity() {
            return Err(());
        }
        let reply = self
            .signed_request(
                SignedRequest {
                    configuration: self.configuration,
                    bucket: &self.bucket,
                    key,
                    method: "DELETE",
                    query: format!("uploadId={}", encode_query_value(id)),
                    body: &[],
                    payload_hash: hex::encode(Sha256::digest([])),
                    operation_headers: &[],
                },
                until,
            )
            .await?;
        match reply.status {
            204 if reply.body.is_empty() => Ok(()),
            404 => {
                let error = Element::document(&reply.body, "Error")?;
                if error.field("Code")? != Some("NoSuchUpload") {
                    return Err(());
                }
                for (field, expected) in [
                    ("BucketName", self.bucket.as_str()),
                    ("Key", key),
                    ("UploadId", id),
                    ("Resource", &format!("/{}/{key}", self.bucket)),
                ] {
                    if error.field(field)?.is_some_and(|value| value != expected) {
                        return Err(());
                    }
                }
                Ok(())
            }
            _ => Err(()),
        }
    }
}
