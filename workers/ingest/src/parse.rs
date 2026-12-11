use serde::{Deserialize, Serialize};

use crate::nzb_intake::{IntakeEstimate, DEFAULT_LIMITS};
use crate::probe::{validate_message_id, MAX_PROBE_SEGMENTS, MAX_SEGMENT_BYTES};

const MAX_ENCODED_BYTES: u64 = 64 << 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedNzb {
    pub file_count: usize,
    pub segment_count: usize,
    pub message_ids: Vec<String>,
    pub segment_bytes: Vec<Option<u64>>,
    pub file_segment_bytes: Vec<Vec<Option<u64>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseRejection {
    Invalid(&'static str),
    TooLarge,
}

pub fn parse_upload(xml: &[u8], estimate: &IntakeEstimate) -> Result<ParsedNzb, ParseRejection> {
    let document = parse_upload_document(xml, estimate)?;
    let file_count = document.files.len();
    let mut message_ids = Vec::new();
    let mut segment_bytes = Vec::new();
    let mut file_segment_bytes = Vec::new();
    for file in document.files {
        let mut per_file = Vec::with_capacity(file.segments.len());
        for segment in file.segments {
            let bytes = u64::try_from(segment.encoded_bytes)
                .ok()
                .filter(|n| *n >= 1);
            message_ids.push(segment.message_id);
            segment_bytes.push(bytes);
            per_file.push(bytes);
        }
        file_segment_bytes.push(per_file);
    }
    let parsed = ParsedNzb {
        file_count,
        segment_count: message_ids.len(),
        message_ids,
        segment_bytes,
        file_segment_bytes,
    };
    check_parsed(estimate, &parsed).map_err(ParseRejection::Invalid)?;
    Ok(parsed)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedFile {
    pub name: String,
    pub is_par2: bool,
    pub segment_ids: Vec<String>,
    pub segment_bytes: Vec<Option<u64>>,
}

pub fn parse_upload_files(
    xml: &[u8],
    estimate: &IntakeEstimate,
) -> Result<Vec<ParsedFile>, ParseRejection> {
    let document = parse_upload_document(xml, estimate)?;
    let mut files = Vec::with_capacity(document.files.len());
    for file in document.files {
        let mut segment_ids = Vec::with_capacity(file.segments.len());
        let mut segment_bytes = Vec::with_capacity(file.segments.len());
        for segment in file.segments {
            if !validate_message_id(&segment.message_id) {
                return Err(ParseRejection::Invalid(
                    "message-ids must be valid msg-ids (printable ASCII, one @)",
                ));
            }
            segment_bytes.push(
                u64::try_from(segment.encoded_bytes)
                    .ok()
                    .filter(|n| *n >= 1),
            );
            segment_ids.push(segment.message_id);
        }
        files.push(ParsedFile {
            name: file.filename.unwrap_or(file.subject),
            is_par2: file.role == "par2" || file.container == "par2",
            segment_ids,
            segment_bytes,
        });
    }
    Ok(files)
}

fn parse_upload_document(
    xml: &[u8],
    estimate: &IntakeEstimate,
) -> Result<nntune_core::nzb::Document, ParseRejection> {
    if xml.len() > DEFAULT_LIMITS.max_nzb_bytes
        || estimate.file_count > DEFAULT_LIMITS.max_files
        || estimate.segment_count > DEFAULT_LIMITS.max_segments
        || estimate.declared_bytes > DEFAULT_LIMITS.max_declared_bytes
    {
        return Err(ParseRejection::TooLarge);
    }
    let document = nntune_core::nzb::parse(xml).map_err(|error| match error {
        nntune_core::Error::Bounds { .. } => ParseRejection::TooLarge,
        _ => ParseRejection::Invalid("nntune-core rejected NZB"),
    })?;
    let segment_count: usize = document.files.iter().map(|file| file.segments.len()).sum();
    if document.files.len() != estimate.file_count
        || segment_count != estimate.segment_count
        || u64::try_from(document.encoded_bytes) != Ok(estimate.declared_bytes)
    {
        return Err(ParseRejection::Invalid(
            "parse disagrees with the intake guard",
        ));
    }
    Ok(document)
}

pub fn check_parsed(estimate: &IntakeEstimate, parsed: &ParsedNzb) -> Result<(), &'static str> {
    if parsed.file_count != estimate.file_count || parsed.segment_count != estimate.segment_count {
        return Err("parse disagrees with the intake guard");
    }
    if parsed.message_ids.len() != parsed.segment_count {
        return Err("message-id count must match the segment count");
    }
    if parsed.segment_bytes.len() != parsed.segment_count {
        return Err("segment byte-range count must match the segment count");
    }
    if parsed.file_segment_bytes.len() != parsed.file_count {
        return Err("per-file byte-range group count must match the file count");
    }
    let ranged: usize = parsed.file_segment_bytes.iter().map(|f| f.len()).sum();
    if ranged != parsed.segment_count {
        return Err("per-file byte-range count must match the segment count");
    }
    if !parsed
        .file_segment_bytes
        .iter()
        .flatten()
        .eq(parsed.segment_bytes.iter())
    {
        return Err("per-file byte ranges must match the flat segment byte ranges in order");
    }
    let total_bytes = parsed
        .segment_bytes
        .iter()
        .try_fold(0u64, |total, bytes| match bytes {
            Some(n) if *n == 0 || *n > MAX_SEGMENT_BYTES => None,
            Some(n) => total.checked_add(*n),
            None => Some(total),
        });
    let Some(total_bytes) = total_bytes else {
        return Err("segment byte ranges exceed their valid bounds");
    };
    if total_bytes > MAX_ENCODED_BYTES {
        return Err("total segment byte ranges exceed the document limit");
    }
    if parsed.message_ids.iter().any(|id| !validate_message_id(id)) {
        return Err("message-ids must be valid msg-ids (printable ASCII, one @)");
    }
    Ok(())
}

pub fn probe_batches(parsed: &ParsedNzb) -> Vec<Vec<String>> {
    parsed
        .message_ids
        .chunks(MAX_PROBE_SEGMENTS)
        .map(|c| c.to_vec())
        .collect()
}

pub fn probe_batches_with_ranges(parsed: &ParsedNzb) -> Vec<Vec<(String, Option<u64>)>> {
    assert_eq!(
        parsed.message_ids.len(),
        parsed.segment_bytes.len(),
        "message ids and segment byte ranges must be parallel"
    );
    let pairs: Vec<(String, Option<u64>)> = parsed
        .message_ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            (
                id.clone(),
                parsed.segment_bytes.get(i).copied().unwrap_or(None),
            )
        })
        .collect();
    pairs
        .chunks(MAX_PROBE_SEGMENTS)
        .map(|c| c.to_vec())
        .collect()
}

fn is_tag_name_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':')
}

fn bytes_attr(open_tag: &str) -> Option<u64> {
    let bytes = open_tag.as_bytes();
    let mut i = 0;
    while i + 5 <= bytes.len() {
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() && bytes[i] != quote {
                i += 1;
            }
            i += 1;
            continue;
        }
        if &bytes[i..i + 5] == b"bytes" {
            let prev_ok = i == 0 || !is_tag_name_char(bytes[i - 1]);
            if prev_ok {
                let mut j = i + 5;
                while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes.get(j).copied() == Some(b'=') {
                    j += 1;
                    while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let quote = bytes.get(j).copied();
                    if quote == Some(b'"') || quote == Some(b'\'') {
                        let q = quote.unwrap_or(b'"');
                        j += 1;
                        let start = j;
                        while j < bytes.len() && bytes[j] != q {
                            j += 1;
                        }
                        if j < bytes.len() {
                            let raw = &open_tag[start..j];
                            let s = raw.trim();
                            if s.is_empty() || s.starts_with('-') || s.starts_with('+') {
                                return None;
                            }
                            match s.parse::<u64>() {
                                Ok(n) if (1..=MAX_SEGMENT_BYTES).contains(&n) => return Some(n),
                                _ => return None,
                            }
                        }
                        return None;
                    }
                    return None;
                }
            }
        }
        i += 1;
    }
    None
}

/// Index of the `>` that ends an opening tag, ignoring any `>` inside a
/// quoted attribute value (valid XML such as `note="a>b"`).
fn opening_tag_end(tag: &str) -> Option<usize> {
    let bytes = tag.as_bytes();
    let mut quote: Option<u8> = None;
    for (i, &b) in bytes.iter().enumerate() {
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == b'"' || b == b'\'' => quote = Some(b),
            None if b == b'>' => return Some(i),
            None => {}
        }
    }
    None
}

fn markup_declaration_end(declaration: &str) -> Option<usize> {
    let bytes = declaration.as_bytes();
    let mut quote: Option<u8> = None;
    let mut subset_depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if quote.is_none() {
            let rest = &bytes[i..];
            if rest.starts_with(b"<!--") {
                i += rest.windows(3).position(|window| window == b"-->")? + 3;
                continue;
            }
            if rest.starts_with(b"<?") {
                i += rest.windows(2).position(|window| window == b"?>")? + 2;
                continue;
            }
        }
        let b = bytes[i];
        match quote {
            Some(q) if b == q => quote = None,
            Some(_) => {}
            None if b == 34 || b == 39 => quote = Some(b),
            None if b == b'[' => subset_depth += 1,
            None if b == b']' => subset_depth = subset_depth.saturating_sub(1),
            None if b == b'>' && subset_depth == 0 => return Some(i),
            None => {}
        }
        i += 1;
    }
    None
}

fn segment_bytes_in(slice: &str) -> Vec<Option<u64>> {
    let mut out = Vec::new();
    let mut root_name = None;
    let mut element_stack: Vec<&str> = Vec::new();
    let mut rest = slice;
    while let Some(i) = rest.find('<') {
        rest = &rest[i..];
        if rest.starts_with("<!--") {
            let Some(end) = rest.find("-->") else {
                break;
            };
            rest = &rest[end + 3..];
            continue;
        }
        if rest.starts_with("<?") {
            let Some(end) = rest.find("?>") else {
                break;
            };
            rest = &rest[end + 2..];
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let Some(end) = rest.find("]]>") else {
                break;
            };
            rest = &rest[end + 3..];
            continue;
        }
        if rest.starts_with("<!") {
            let Some(end) = markup_declaration_end(rest) else {
                break;
            };
            rest = &rest[end + 1..];
            continue;
        }
        let Some(end) = opening_tag_end(rest) else {
            break;
        };
        let tag = &rest[..end];
        let raw_name = tag.strip_prefix('<').unwrap_or_default();
        let closing = raw_name.starts_with('/');
        let name = raw_name
            .trim_start_matches('/')
            .split(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
            .next()
            .unwrap_or_default();
        let local_name = name.rsplit(':').next().unwrap_or_default();
        let self_closing = tag.trim_end().ends_with('/');
        if closing {
            element_stack.pop();
        } else {
            if element_stack.is_empty() {
                root_name = Some(local_name);
            }
            let file_depth = root_name.map(|root| if root == "file" { 0 } else { 1 });
            let parent_is_file = file_depth.is_some_and(|depth| {
                element_stack.len() == depth + 1 && element_stack[depth] == "file"
            });
            let parent_is_file_segments = file_depth.is_some_and(|depth| {
                element_stack.len() == depth + 2
                    && element_stack[depth] == "file"
                    && element_stack[depth + 1] == "segments"
            });
            if local_name == "segment" && (parent_is_file || parent_is_file_segments) {
                out.push(bytes_attr(tag));
            }
            if !self_closing {
                element_stack.push(local_name);
            }
        }
        rest = &rest[end + 1..];
    }
    out
}

fn file_blocks(doc: &str) -> Vec<&str> {
    let mut blocks = Vec::new();
    let mut rest = doc;
    let mut offset = 0;
    let mut file_start = None;
    let mut root_name = None;
    let mut element_stack: Vec<&str> = Vec::new();
    while let Some(i) = rest.find('<') {
        offset += i;
        rest = &rest[i..];
        if rest.starts_with("<!--") {
            let Some(end) = rest.find("-->") else {
                break;
            };
            let next = end + 3;
            offset += next;
            rest = &rest[next..];
            continue;
        }
        if rest.starts_with("<?") {
            let Some(end) = rest.find("?>") else {
                break;
            };
            let next = end + 2;
            offset += next;
            rest = &rest[next..];
            continue;
        }
        if rest.starts_with("<![CDATA[") {
            let Some(end) = rest.find("]]>") else {
                break;
            };
            let next = end + 3;
            offset += next;
            rest = &rest[next..];
            continue;
        }
        if rest.starts_with("<!") {
            let Some(end) = markup_declaration_end(rest) else {
                break;
            };
            let next = end + 1;
            offset += next;
            rest = &rest[next..];
            continue;
        }
        let Some(end) = opening_tag_end(rest) else {
            break;
        };
        let tag = &rest[..=end];
        let raw_name = tag.strip_prefix('<').unwrap_or_default();
        let closing = raw_name.starts_with('/');
        let name = raw_name
            .trim_start_matches('/')
            .split(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
            .next()
            .unwrap_or_default();
        let local_name = name.rsplit(':').next().unwrap_or_default();
        let self_closing = tag[..end].trim_end().ends_with('/');
        if closing {
            let is_top_level_file = local_name == "file"
                && element_stack.len() == 2
                && Some(element_stack[0]) == root_name
                && element_stack[1] == "file";
            if is_top_level_file {
                if let Some(start) = file_start.take() {
                    blocks.push(&doc[start..offset + end + 1]);
                }
            }
            element_stack.pop();
        } else {
            if element_stack.is_empty() {
                root_name = Some(local_name);
            }
            let is_top_level_file = local_name == "file"
                && element_stack.len() == 1
                && Some(element_stack[0]) == root_name;
            if is_top_level_file {
                if self_closing {
                    blocks.push(&doc[offset..offset + end + 1]);
                } else {
                    file_start = Some(offset);
                }
            }
            if !self_closing {
                element_stack.push(local_name);
            }
        }
        let next = end + 1;
        offset += next;
        rest = &rest[next..];
    }
    if let Some(start) = file_start {
        blocks.push(&doc[start..]);
    }
    blocks
}

pub fn parse_segment_byte_ranges(nzb_xml: &str) -> (Vec<Option<u64>>, Vec<Vec<Option<u64>>>) {
    let flat = segment_bytes_in(nzb_xml);
    let per_file: Vec<Vec<Option<u64>>> = file_blocks(nzb_xml)
        .iter()
        .map(|block| segment_bytes_in(block))
        .collect();
    (flat, per_file)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures::{SMALL_NZB, SMALL_NZB_SEGMENTS};
    use crate::nzb_intake::estimate_nzb;

    fn parsed_small() -> ParsedNzb {
        ParsedNzb {
            file_count: 1,
            segment_count: 2,
            message_ids: SMALL_NZB_SEGMENTS.iter().map(|s| s.to_string()).collect(),
            segment_bytes: vec![None, None],
            file_segment_bytes: vec![vec![None, None]],
        }
    }

    #[test]
    fn shared_parser_bounds_are_reported_as_too_large() {
        let xml = SMALL_NZB.replace(
            "bytes=\"100\" number=\"1\"",
            "bytes=\"3000000000\" number=\"1\"",
        );
        let est = estimate_nzb(&xml).unwrap();
        assert_eq!(
            parse_upload(xml.as_bytes(), &est),
            Err(ParseRejection::TooLarge)
        );
    }

    #[test]
    fn upload_files_projection_carries_names_roles_and_per_file_segments() {
        let xml = r#"<?xml version="1.0"?>
<nzb xmlns="http://www.newzbin.com/DTD/2003/nzb">
<file poster="a@b" date="1" subject="rel [01/03] - &quot;track01.flac&quot; yEnc (1/2)">
<groups><group>alt.binaries.music</group></groups>
<segments>
<segment bytes="100" number="1">seg-one@synthetic.invalid</segment>
<segment bytes="100" number="2">seg-two@synthetic.invalid</segment>
</segments>
</file>
<file poster="a@b" date="1" subject="rel [02/03] - &quot;track01.par2&quot; yEnc (1/1)">
<groups><group>alt.binaries.music</group></groups>
<segments>
<segment bytes="100" number="1">par2-one@synthetic.invalid</segment>
</segments>
</file>
</nzb>"#;
        let est = estimate_nzb(xml).unwrap();
        let files = parse_upload_files(xml.as_bytes(), &est).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].name, "track01.flac");
        assert!(!files[0].is_par2);
        assert_eq!(files[0].segment_ids, SMALL_NZB_SEGMENTS);
        assert_eq!(files[0].segment_bytes, vec![Some(100), Some(100)]);
        assert_eq!(files[1].name, "track01.par2");
        assert!(files[1].is_par2);
        assert_eq!(files[1].segment_ids, ["par2-one@synthetic.invalid"]);
        let flat = parse_upload(xml.as_bytes(), &est).unwrap();
        let joined: Vec<String> = files.iter().flat_map(|f| f.segment_ids.clone()).collect();
        assert_eq!(joined, flat.message_ids);
    }

    #[test]
    fn parse_disagreeing_with_intake_fails_before_probe() {
        let est = estimate_nzb(SMALL_NZB).unwrap();
        let mut wrong_counts = parsed_small();
        wrong_counts.segment_count = 99;
        assert!(check_parsed(&est, &wrong_counts).is_err());
        let mut wrong_ids = parsed_small();
        wrong_ids.message_ids.pop();
        assert!(check_parsed(&est, &wrong_ids).is_err());
        let mut bad_id = parsed_small();
        bad_id.message_ids[0].clear();
        assert!(check_parsed(&est, &bad_id).is_err());
    }

    #[test]
    fn parse_rejects_range_representations_that_disagree() {
        let est = estimate_nzb(SMALL_NZB).unwrap();
        let mut reversed = parsed_small();
        reversed.segment_bytes = vec![Some(100), Some(200)];
        reversed.file_segment_bytes = vec![vec![Some(200), Some(100)]];
        assert!(check_parsed(&est, &reversed).is_err());
        let mut wrong_groups = parsed_small();
        wrong_groups.segment_bytes = vec![Some(100), Some(200)];
        wrong_groups.file_segment_bytes = vec![vec![Some(100)], vec![Some(200)]];
        assert!(check_parsed(&est, &wrong_groups).is_err());
    }

    #[test]
    fn segment_ranges_parse_doctype_prefixed_nzb() {
        let doc = r#"<!DOCTYPE nzb PUBLIC "-//newzBin//DTD NZB 1.1//EN" "http://www.newzbin.com/DTD/nzb/nzb-1.1.dtd">
<nzb><file><segments>
<segment bytes="42" number="1">real@synthetic.invalid</segment>
<segment bytes="84" number="2">real2@synthetic.invalid</segment>
</segments></file><file><segments>
<segment bytes="126" number="1">other@synthetic.invalid</segment>
</segments></file></nzb>"#;
        let (flat, per_file) = parse_segment_byte_ranges(doc);
        assert_eq!(flat, vec![Some(42), Some(84), Some(126)]);
        assert_eq!(per_file, vec![vec![Some(42), Some(84)], vec![Some(126)]]);
    }

    #[test]
    fn segment_ranges_ignore_nested_metadata_files_and_segments() {
        let doc = r#"<nzb><head><meta><file><segments>
<segment bytes="999" number="1">metadata@synthetic.invalid</segment>
</segments></file><segment bytes="888">metadata@synthetic.invalid</segment></meta></head>
<file><segments><segment bytes="42" number="1">real@synthetic.invalid</segment></segments></file></nzb>"#;
        let (flat, per_file) = parse_segment_byte_ranges(doc);
        assert_eq!(flat, vec![Some(42)]);
        assert_eq!(per_file, vec![vec![Some(42)]]);
    }

    #[test]
    fn segment_ranges_parse_past_angle_brackets_in_quoted_attributes() {
        let doc = r#"<nzb><file><segments>
<segment note="a>b" bytes="100" number="1">seg-a1@synthetic.invalid</segment>
<segment note='x>y' bytes='200' number="2">seg-a2@synthetic.invalid</segment>
<segment note="bytes=999" bytes="300" number="3">seg-a3@synthetic.invalid</segment>
</segments></file></nzb>"#;
        let (flat, per_file) = parse_segment_byte_ranges(doc);
        assert_eq!(flat, vec![Some(100), Some(200), Some(300)]);
        assert_eq!(per_file, vec![vec![Some(100), Some(200), Some(300)]]);
    }

    #[test]
    fn parse_rejects_command_injection_ids() {
        let est = estimate_nzb(SMALL_NZB).unwrap();
        let mut evil = parsed_small();
        evil.message_ids[1] = "x@y>\r\nAUTHINFO USER attacker\r\nQUIT\r\n<z".to_string();
        assert!(check_parsed(&est, &evil).is_err());
        let mut space = parsed_small();
        space.message_ids[0] = "has space@synthetic.invalid".to_string();
        assert!(check_parsed(&est, &space).is_err());
    }

    #[test]
    fn large_parses_respect_the_probe_cap() {
        let ids: Vec<String> = (0..(crate::probe::MAX_PROBE_SEGMENTS + 1))
            .map(|i| format!("seg-{i}@synthetic.invalid"))
            .collect();
        let parsed = ParsedNzb {
            file_count: 1,
            segment_count: ids.len(),
            message_ids: ids.clone(),
            segment_bytes: vec![None; ids.len()],
            file_segment_bytes: vec![vec![None; ids.len()]],
        };
        let batches = probe_batches(&parsed);
        assert_eq!(batches.len(), 2);
        assert!(batches
            .iter()
            .all(|b| b.len() <= crate::probe::MAX_PROBE_SEGMENTS));
    }
}
