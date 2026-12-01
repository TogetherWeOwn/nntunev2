use super::*;
use crate::multipart::S3_XML_NAMESPACE;
use nntune_core::media::Header;

const TARGET: UploadTarget<'static> = UploadTarget {
    bucket: "fixture",
    key: "media/object",
    upload_id: "a&b",
};

fn body(marker: u32, count: u32, next: Option<u32>) -> String {
    let next_marker = next
        .map(|cursor| format!("<NextPartNumberMarker>{cursor}</NextPartNumberMarker>"))
        .unwrap_or_default();
    let checksum = STANDARD.encode([5; 32]);
    let mut parts = String::new();
    for number in marker + 1..=marker + count {
        parts.push_str(&format!(
            "<Part><PartNumber>{number}</PartNumber><ETag>&quot;opaque&quot;</ETag>\
            <Size>65</Size><ChecksumSHA256>{checksum}</ChecksumSHA256></Part>"
        ));
    }
    format!("<ListPartsResult xmlns=\"{S3_XML_NAMESPACE}\"><Bucket>fixture</Bucket>\
        <Key>media/object</Key><UploadId>a&amp;b</UploadId><PartNumberMarker>{marker}</PartNumberMarker>\
        <IsTruncated>{}</IsTruncated>{next_marker}{parts}</ListPartsResult>", next.is_some())
}

#[test]
fn list_receipts_bind_target_pagination_and_exact_part() {
    let parse = |body: &str, marker| PartPage::parse(body.as_bytes(), TARGET, marker, false);
    let first = parse(&body(0, PAGE_SIZE, Some(PAGE_SIZE)), 0).unwrap();
    assert_eq!(first.parts.len(), PAGE_SIZE as usize);
    assert_eq!(first.next, Some(PAGE_SIZE));
    let last = parse(&body(PAGE_SIZE, 1, None), PAGE_SIZE).unwrap();
    assert_eq!(last.parts[0].number, PAGE_SIZE + 1);
    assert_eq!(last.next, None);
    assert!(parse(&body(0, PAGE_SIZE + 1, None), 0).is_err());
    assert!(parse(&body(0, 1, Some(2)), 0).is_err());
    assert!(parse(&body(0, 0, Some(0)), 0).is_err());
    assert!(parse(&body(1, 0, None), 0).is_err());

    let wire = body(0, 1, None);
    let plan = Plan::new(TARGET, Header::from_bytes(&[0; 48]), 1).unwrap();
    let confirm = |body: &str, etag, checksum| {
        parse(body, 0)
            .unwrap()
            .parts
            .pop()
            .unwrap()
            .confirm(plan, etag, checksum)
    };
    assert!(confirm(&wire, "\"opaque\"", [5; 32]).is_ok());
    assert!(confirm(&wire, "\"different\"", [5; 32]).is_err());
    assert!(confirm(&wire, "\"opaque\"", [6; 32]).is_err());
    assert!(confirm(&wire.replace("<Size>65", "<Size>66"), "\"opaque\"", [5; 32]).is_err());

    let checksum = STANDARD.encode([5; 32]);
    for bad in [
        wire.replace("<Bucket>fixture", "<Bucket>wrong"),
        wire.replace("<Bucket>fixture", "<Bucket>fix<!--x-->ture"),
        wire.replace("<Size>65</Size>", "<Size>65</Size><Size>65</Size>"),
        wire.replace("<IsTruncated>false", "<IsTruncated>true"),
        wire.replace("<PartNumber>1", "<PartNumber>2"),
        wire.replace("&quot;opaque&quot;", "opaque"),
        wire.replace("opaque", &"a".repeat(127)),
        wire.replace(&checksum, &checksum[..43]),
        wire.replace(&checksum, &"?".repeat(44)),
    ] {
        assert!(parse(&bad, 0).is_err());
    }
}
