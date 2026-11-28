//! Bounded, exact UploadPart receipt observations from the provider.

use base64::{engine::general_purpose::STANDARD, Engine};
use xml::reader::XmlEvent::{self, *};

use super::{
    s3_receipt_reader, MultipartError, Plan, UploadTarget, UploadedPart, S3_XML_NAMESPACE,
};
use MultipartError::PartReceipt;

pub(super) const PAGE_SIZE: u32 = 12;

type Result<T> = std::result::Result<T, MultipartError>;

pub(super) struct ObservedPart {
    pub number: u32,
    pub size: usize,
    pub etag: String,
    pub digest: [u8; 32],
}

pub(super) struct PartPage {
    pub parts: Vec<ObservedPart>,
    pub next: Option<u32>,
}

impl PartPage {
    /// Verify target echoes, pagination and receipt shape. Match the returned
    /// observations against independent commitments before completing.
    pub fn parse(body: &[u8], target: UploadTarget<'_>, marker: u32) -> Result<Self> {
        let mut reader = s3_receipt_reader(body).map_err(|_| PartReceipt)?;
        if body.windows(4).any(|window| window == b"<!--") {
            return Err(PartReceipt);
        }
        let mut next = || loop {
            match reader.next().map_err(|_| PartReceipt)? {
                StartDocument { .. } | Whitespace(_) => {}
                event => return Ok(event),
            }
        };
        let StartElement { name: root, .. } = next()? else {
            return Err(PartReceipt);
        };
        if root.local_name != "ListPartsResult"
            || !matches!(root.namespace.as_deref(), None | Some(S3_XML_NAMESPACE))
        {
            return Err(PartReceipt);
        }
        let namespace = root.namespace.as_deref();
        let mut bucket = None;
        let mut key = None;
        let mut upload = None;
        let mut started = None;
        let mut following = None;
        let mut truncated = None;
        let mut parts = Vec::new();
        while let Some(field) = item(&mut next, namespace)? {
            match field.as_str() {
                "Bucket" => take_text(&mut next, &mut bucket)?,
                "Key" => take_text(&mut next, &mut key)?,
                "UploadId" => take_text(&mut next, &mut upload)?,
                "PartNumberMarker" => take_text(&mut next, &mut started)?,
                "NextPartNumberMarker" => take_text(&mut next, &mut following)?,
                "IsTruncated" => take_text(&mut next, &mut truncated)?,
                "Part" if parts.len() < PAGE_SIZE as usize => {
                    parts.push(ObservedPart::parse(&mut next, namespace)?)
                }
                "Initiator" | "Owner" | "StorageClass" | "ChecksumAlgorithm" | "ChecksumType"
                | "MaxParts" => skip(&mut next)?,
                _ => return Err(PartReceipt),
            }
        }
        if (bucket.as_deref(), key.as_deref(), upload.as_deref())
            != (
                Some(target.bucket),
                Some(target.key),
                Some(target.upload_id),
            )
            || started.as_deref().and_then(|n| n.parse().ok()) != Some(marker)
            || !matches!(next()?, EndDocument)
            || parts
                .iter()
                .enumerate()
                .any(|(i, part)| part.number != marker + i as u32 + 1)
        {
            return Err(PartReceipt);
        }
        let next = match truncated.as_deref() {
            Some("false") => None,
            Some("true") => {
                let cursor = following.and_then(|n| n.parse().ok()).ok_or(PartReceipt)?;
                if parts.last().map(|p| p.number) != Some(cursor) {
                    return Err(PartReceipt);
                }
                Some(cursor)
            }
            _ => return Err(PartReceipt),
        };
        Ok(Self { parts, next })
    }
}

impl ObservedPart {
    fn parse(next: &mut impl FnMut() -> Result<XmlEvent>, namespace: Option<&str>) -> Result<Self> {
        let mut number = None;
        let mut size = None;
        let mut etag = None;
        let mut checksum = None;
        while let Some(field) = item(next, namespace)? {
            match field.as_str() {
                "PartNumber" => take_text(next, &mut number)?,
                "Size" => take_text(next, &mut size)?,
                "ETag" => take_text(next, &mut etag)?,
                "ChecksumSHA256" => take_text(next, &mut checksum)?,
                "LastModified" => skip(next)?,
                _ => return Err(PartReceipt),
            }
        }
        let etag = etag.ok_or(PartReceipt)?;
        if etag.len() > 128
            || !etag
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .is_some_and(|tag| {
                    !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_graphic() && b != b'"')
                })
        {
            return Err(PartReceipt);
        }
        let checksum = checksum
            .filter(|value| value.len() == 44)
            .ok_or(PartReceipt)?;
        Ok(Self {
            number: number
                .and_then(|value| value.parse().ok())
                .ok_or(PartReceipt)?,
            size: size
                .and_then(|value| value.parse().ok())
                .ok_or(PartReceipt)?,
            etag,
            digest: STANDARD
                .decode(checksum)
                .ok()
                .and_then(|bytes| bytes.try_into().ok())
                .ok_or(PartReceipt)?,
        })
    }

    pub(super) fn confirm<'a>(
        self,
        plan: Plan<'a>,
        etag: &str,
        checksum: [u8; 32],
    ) -> Result<UploadedPart<'a>> {
        if plan.ciphertext_part_len(self.number) != Some(self.size)
            || self.etag != etag
            || self.digest != checksum
        {
            return Err(PartReceipt);
        }
        Ok(UploadedPart {
            plan,
            number: self.number,
            len: self.size,
            etag: self.etag,
            digest: self.digest,
            checksum: STANDARD.encode(self.digest),
        })
    }
}

fn item(
    next: &mut impl FnMut() -> Result<XmlEvent>,
    namespace: Option<&str>,
) -> Result<Option<String>> {
    match next()? {
        StartElement { name, .. } if name.namespace.as_deref() == namespace => {
            Ok(Some(name.local_name))
        }
        EndElement { .. } => Ok(None),
        _ => Err(PartReceipt),
    }
}

fn take_text(
    next: &mut impl FnMut() -> Result<XmlEvent>,
    field: &mut Option<String>,
) -> Result<()> {
    let Characters(value) = next()? else {
        return Err(PartReceipt);
    };
    if field.is_some() || !matches!(next()?, EndElement { .. }) {
        return Err(PartReceipt);
    }
    *field = Some(value);
    Ok(())
}

fn skip(next: &mut impl FnMut() -> Result<XmlEvent>) -> Result<()> {
    let mut depth = 1;
    while depth > 0 {
        match next()? {
            StartElement { .. } => depth += 1,
            EndElement { .. } => depth -= 1,
            EndDocument => return Err(PartReceipt),
            _ => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use nntune_core::origin_sealer::OriginSealer;

    #[test]
    fn list_receipts_bind_target_pagination_and_exact_part() {
        let target = UploadTarget {
            bucket: "fixture",
            key: "media/object",
            upload_id: "a&b",
        };
        let checksum = STANDARD.encode([5; 32]);
        let body = format!("<ListPartsResult xmlns=\"{S3_XML_NAMESPACE}\"><Bucket>fixture</Bucket>\
            <Key>media/object</Key><UploadId>a&amp;b</UploadId><PartNumberMarker>0</PartNumberMarker>\
            <IsTruncated>false</IsTruncated><Part><PartNumber>1</PartNumber><ETag>&quot;opaque&quot;</ETag>\
            <Size>65</Size><ChecksumSHA256>{checksum}</ChecksumSHA256></Part></ListPartsResult>");
        let parse = |body: &str| PartPage::parse(body.as_bytes(), target, 0);
        let mut observed = parse(&body).unwrap();
        assert_eq!(observed.next, None);
        assert_eq!(observed.parts.len(), 1);
        let header = OriginSealer::new(1).unwrap().header();
        let plan = Plan::new(target, header, 1).unwrap();
        assert!(observed
            .parts
            .pop()
            .unwrap()
            .confirm(plan, "\"opaque\"", [5; 32])
            .is_ok());
        let other = parse(&body.replace("<Size>65", "<Size>66"))
            .unwrap()
            .parts
            .pop()
            .unwrap();
        assert!(other.confirm(plan, "\"opaque\"", [5; 32]).is_err());
        for bad in [
            body.replace("<Bucket>fixture", "<Bucket>wrong"),
            body.replace("<Size>65</Size>", "<Size>65</Size><Size>65</Size>"),
            body.replace("<IsTruncated>false", "<IsTruncated>true"),
            body.replace("<PartNumber>1", "<PartNumber>2"),
        ] {
            assert!(parse(&bad).is_err());
        }
    }
}
