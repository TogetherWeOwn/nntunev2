//! Conditional Kofra writes. Publication still requires authenticated readback.

use super::*;
use crate::multipart::{completed_media, s3_xml::Element, UploadTarget, S3_XML_NAMESPACE};
use quick_xml::escape::escape;

impl S3CompletionSender {
    /// Salt the plaintext commitment with the trusted, private sealed-key record.
    /// This keeps the known-file digest out of provider-visible keys and URLs.
    pub fn with_media_address(mut self, record: &[u8; 230], plaintext_sha256: &[u8; 32]) -> Self {
        if KofraPin::bucket(&self.bucket) {
            let address = Sha256::new()
                .chain_update(b"nntune-kofra-media-v1\0")
                .chain_update(record)
                .chain_update(plaintext_sha256)
                .finalize();
            self.media_address = Some(hex::encode(address));
        }
        self
    }

    pub(super) fn multipart_key<'a>(&self, logical: &'a str) -> Option<Cow<'a, str>> {
        if KofraPin::bucket(&self.bucket) {
            return Some(Cow::Owned(format!(
                "{logical}/{}",
                self.media_address.as_deref()?
            )));
        }
        Some(Cow::Borrowed(logical))
    }

    pub(super) async fn complete_kofra(
        &self,
        upload: &DurableUpload<'_>,
        completion: SessionCompletion<'_>,
    ) -> Result<CompletedVersionedMedia, DispatchError> {
        use DispatchError::{InvalidRequest, Unconfirmed};
        let checksum = completion.kofra_checksum(upload)?;
        let target = upload.target();
        let context = upload.context();
        let address = self.media_address.as_deref().ok_or(InvalidRequest)?;
        let key = self.multipart_key(target.key).ok_or(InvalidRequest)?;
        let until = upload.usable_until();
        let len =
            nntune_core::media::ciphertext_size(context.plaintext_len).ok_or(InvalidRequest)?;
        let send = async |composite: bool| {
            let mut xml = format!("<CompleteMultipartUpload xmlns=\"{S3_XML_NAMESPACE}\">");
            for (number, etag, digest) in completion.manifest() {
                write!(
                    xml,
                    "<Part><PartNumber>{number}</PartNumber><ETag>{}</ETag>",
                    escape(etag)
                )
                .map_err(|_| ())?;
                if composite {
                    write!(xml, "<ChecksumSHA256>{digest}</ChecksumSHA256>").map_err(|_| ())?;
                }
                xml.push_str("</Part>");
            }
            xml.push_str("</CompleteMultipartUpload>");
            let mut headers = vec![("content-type", "application/xml"), ("if-none-match", "*")];
            if composite {
                headers.push(("x-amz-checksum-type", "COMPOSITE"));
            }
            let remaining = until.duration_since(now()).map_err(|_| ())?;
            self.signed_request(
                SignedRequest {
                    configuration: context.identities[5],
                    bucket: target.bucket,
                    key: &key,
                    method: "POST",
                    query: format!("uploadId={}", encode_query_value(target.upload_id)),
                    body: xml.as_bytes(),
                    payload_hash: hex::encode(Sha256::digest(xml.as_bytes())),
                    operation_headers: &headers,
                },
                until - (remaining / 4).min(Duration::from_secs(5)),
            )
            .await
        };
        let (reply, composite) = match send(true).await {
            Ok(reply) if unsupported_composite(&reply) => (send(false).await, false),
            result => (result, true),
        };
        let pin = match reply {
            Ok(reply) => {
                let etag = completion_etag(
                    reply.status,
                    &reply.body,
                    target.bucket,
                    &key,
                    checksum,
                    composite,
                )
                .map_err(|()| Unconfirmed(Some(MultipartError::CompletionBody)))?;
                let version = reply
                    .headers
                    .get("x-amz-version-id")
                    .map_err(|_| Unconfirmed(None))?;
                KofraPin::encode(address, &etag, version.as_deref()).ok_or(Unconfirmed(None))?
            }
            Err(()) => return self.recover_kofra(upload, checksum).await,
        };
        completed_media(target, len, context, &pin).map_err(|error| Unconfirmed(Some(error)))
    }

    pub(super) async fn recover_kofra(
        &self,
        upload: &DurableUpload<'_>,
        checksum: &str,
    ) -> Result<CompletedVersionedMedia, DispatchError> {
        let fail = || DispatchError::Unconfirmed(None);
        let target = upload.target();
        let context = upload.context();
        let address = self.media_address.as_deref().ok_or_else(fail)?;
        let len = nntune_core::media::ciphertext_size(context.plaintext_len).ok_or_else(fail)?;
        let key = self.multipart_key(target.key).ok_or_else(fail)?;
        let head = self
            .kofra_head(
                context.identities[5],
                target.bucket,
                &key,
                len,
                upload.usable_until(),
            )
            .await
            .map_err(|()| fail())?;
        let field = |name| head.headers.get(name).map_err(|_| fail());
        if field(COMPLETION_MARKER)?.as_deref() != Some(upload.completion_marker())
            || field("x-amz-checksum-sha256")?.is_some_and(|sum| sum != checksum)
        {
            return Err(fail());
        }
        let pin = pin_from_headers(address, &head.headers).ok_or_else(fail)?;
        completed_media(target, len, context, &pin)
            .map_err(|error| DispatchError::Unconfirmed(Some(error)))
    }

    pub(super) async fn put_kofra_sidecar<'a>(
        &self,
        put: SidecarPut<'a>,
        until: SystemTime,
    ) -> Result<CompletedSidecar<'a>, SidecarDispatchError> {
        use SidecarDispatchError::{Receipt, Transport};
        let (target, body) = put.request();
        let digest = Sha256::digest(body);
        let address = hex::encode(digest);
        let checksum = STANDARD.encode(digest);
        let key = format!("{}/{address}", target.key);
        let reply = self
            .signed_request(
                SignedRequest {
                    configuration: target.context.identities[5],
                    bucket: target.bucket,
                    key: &key,
                    method: "PUT",
                    query: String::new(),
                    body,
                    payload_hash: address.clone(),
                    operation_headers: &[
                        ("if-none-match", "*"),
                        ("x-amz-checksum-sha256", &checksum),
                    ],
                },
                until,
            )
            .await
            .map_err(|()| Transport)?;
        let observed = match reply.status {
            200 if reply.body.is_empty()
                && content_length(&reply.headers)
                    .map_err(|()| Transport)?
                    .unwrap_or(0)
                    == 0 =>
            {
                reply
            }
            412 => self
                .kofra_head(
                    target.context.identities[5],
                    target.bucket,
                    &key,
                    body.len() as u64,
                    until,
                )
                .await
                .map_err(|()| Transport)?,
            _ => return Err(Receipt(SidecarError::Response)),
        };
        // For a conditional conflict, the existing page still needs the same
        // full byte verification as a newly created page before publication.
        let version = observed
            .headers
            .get("x-amz-version-id")
            .map_err(|_| Transport)?;
        let etag = observed
            .headers
            .get("etag")
            .map_err(|_| Transport)?
            .ok_or(Receipt(SidecarError::Version))?;
        if observed
            .headers
            .get("x-amz-checksum-sha256")
            .map_err(|_| Transport)?
            .is_some_and(|sum| sum != checksum)
        {
            return Err(Receipt(SidecarError::Response));
        }
        put.bind_kofra(&address, &etag, version.as_deref())
            .map_err(Receipt)
    }

    async fn kofra_head(
        &self,
        configuration: [u8; 16],
        bucket: &str,
        key: &str,
        len: u64,
        until: SystemTime,
    ) -> Result<SignedReply, ()> {
        let reply = self
            .signed_request(
                SignedRequest {
                    configuration,
                    bucket,
                    key,
                    method: "HEAD",
                    query: String::new(),
                    body: &[],
                    payload_hash: hex::encode(Sha256::digest([])),
                    operation_headers: &[("x-amz-checksum-mode", "ENABLED")],
                },
                until,
            )
            .await?;
        if reply.status != 200
            || !reply.body.is_empty()
            || reply.headers.has("content-range").map_err(|_| ())?
            || content_length(&reply.headers)? != Some(len)
        {
            return Err(());
        }
        Ok(reply)
    }
}

fn pin_from_headers(address: &str, headers: &Headers) -> Option<String> {
    let etag = headers.get("etag").ok()??;
    let version = headers.get("x-amz-version-id").ok()?;
    KofraPin::encode(address, &etag, version.as_deref())
}

fn unsupported_composite(reply: &SignedReply) -> bool {
    reply.status == 501
        && Element::document(&reply.body, "Error")
            .is_ok_and(|error| error.field("Code") == Ok(Some("NotImplemented")))
}

fn completion_etag(
    status: u16,
    body: &[u8],
    bucket: &str,
    key: &str,
    checksum: &str,
    composite: bool,
) -> Result<String, ()> {
    if status != 200 || body.windows(4).any(|bytes| bytes == b"<!--") {
        return Err(());
    }
    let root = Element::document(body, "CompleteMultipartUploadResult")?;
    let receipt = root.field("ChecksumSHA256")?;
    if root.field("Bucket")? != Some(bucket)
        || root.field("Key")? != Some(key)
        || receipt.is_some_and(|sum| sum != checksum)
        || (composite && receipt.is_none())
        || root
            .field("ChecksumType")?
            .is_some_and(|kind| kind != "COMPOSITE")
    {
        return Err(());
    }
    Ok(root.field("ETag")?.ok_or(())?.into())
}
