//! Conditional Kofra writes. Publication still requires authenticated readback.

use super::*;

impl S3CompletionSender {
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
