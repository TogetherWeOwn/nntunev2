use base64::{engine::general_purpose::STANDARD, Engine};

use super::{s3_xml::Element, MultipartError, Plan, UploadTarget, UploadedPart};
use MultipartError::PartReceipt;

pub(super) const PAGE_SIZE: u32 = 12;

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
    pub fn parse(
        body: &[u8],
        target: UploadTarget<'_>,
        marker: u32,
    ) -> Result<Self, MultipartError> {
        Self::parse_inner(body, target, marker).map_err(|()| PartReceipt)
    }

    fn parse_inner(body: &[u8], target: UploadTarget<'_>, marker: u32) -> Result<Self, ()> {
        if body.windows(4).any(|window| window == b"<!--") {
            return Err(());
        }
        let page = Element::document(body, "ListPartsResult")?;
        if page.field("Bucket")? != Some(target.bucket)
            || page.field("Key")? != Some(target.key)
            || page.field("UploadId")? != Some(target.upload_id)
            || page.field("PartNumberMarker")?.and_then(|n| n.parse().ok()) != Some(marker)
        {
            return Err(());
        }
        let mut parts = Vec::with_capacity(PAGE_SIZE as usize);
        for record in page.children.iter().filter(|child| child.name == "Part") {
            let part = ObservedPart::parse(record)?;
            if parts.len() == PAGE_SIZE as usize
                || Some(part.number) != marker.checked_add(parts.len() as u32 + 1)
            {
                return Err(());
            }
            parts.push(part);
        }
        let next = match page.field("IsTruncated")? {
            Some("false") => None,
            Some("true") => {
                let cursor = page
                    .field("NextPartNumberMarker")?
                    .ok_or(())?
                    .parse()
                    .map_err(|_| ())?;
                if parts.last().map(|p| p.number) != Some(cursor) {
                    return Err(());
                }
                Some(cursor)
            }
            _ => return Err(()),
        };
        Ok(Self { parts, next })
    }
}

impl ObservedPart {
    fn parse(record: &Element) -> Result<Self, ()> {
        let field = |name| record.field(name)?.ok_or(());
        let etag = field("ETag")?;
        if etag.len() > 128
            || !etag
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .is_some_and(|tag| {
                    !tag.is_empty() && tag.bytes().all(|b| b.is_ascii_graphic() && b != b'"')
                })
        {
            return Err(());
        }
        let checksum = field("ChecksumSHA256")?;
        if checksum.len() != 44 {
            return Err(());
        }
        Ok(Self {
            number: field("PartNumber")?.parse().map_err(|_| ())?,
            size: field("Size")?.parse().map_err(|_| ())?,
            etag: etag.to_owned(),
            digest: STANDARD
                .decode(checksum)
                .map_err(|_| ())?
                .try_into()
                .map_err(|_| ())?,
        })
    }

    pub(super) fn confirm<'a>(
        self,
        plan: Plan<'a>,
        etag: &str,
        checksum: [u8; 32],
    ) -> Result<UploadedPart<'a>, MultipartError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::multipart::S3_XML_NAMESPACE;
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
