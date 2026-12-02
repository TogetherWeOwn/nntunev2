use base64::{engine::general_purpose::STANDARD, Engine};

use super::{s3_xml::Element, MultipartError, Plan, UploadTarget, UploadedPart};
use MultipartError::PartReceipt;

pub(super) const PAGE_SIZE: u32 = 12;

pub(super) struct ObservedPart {
    pub number: u32,
    pub size: usize,
    pub etag: String,
    pub digest: Option<[u8; 32]>,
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
        allow_missing_digest: bool,
    ) -> Result<Self, MultipartError> {
        Self::parse_inner(body, target, marker, allow_missing_digest).map_err(|()| PartReceipt)
    }

    fn parse_inner(
        body: &[u8],
        target: UploadTarget<'_>,
        marker: u32,
        allow_missing_digest: bool,
    ) -> Result<Self, ()> {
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
                || (part.digest.is_none() && !allow_missing_digest)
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
        let digest = record
            .field("ChecksumSHA256")?
            .map(|checksum| {
                if checksum.len() != 44 {
                    return Err(());
                }
                STANDARD
                    .decode(checksum)
                    .map_err(|_| ())?
                    .try_into()
                    .map_err(|_| ())
            })
            .transpose()?;
        Ok(Self {
            number: field("PartNumber")?.parse().map_err(|_| ())?,
            size: field("Size")?.parse().map_err(|_| ())?,
            etag: etag.to_owned(),
            digest,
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
            || self.digest.is_some_and(|digest| digest != checksum)
        {
            return Err(PartReceipt);
        }
        Ok(UploadedPart {
            plan,
            number: self.number,
            len: self.size,
            etag: self.etag,
            digest: checksum,
            checksum: STANDARD.encode(checksum),
        })
    }
}

#[cfg(test)]
#[path = "../../tests/fixtures/programmatic_list_parts.rs"]
mod tests;
