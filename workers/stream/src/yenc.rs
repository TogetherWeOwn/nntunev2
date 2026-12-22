#[derive(Clone, Debug, PartialEq, Eq)]
pub enum YencError {
    Truncated,
    BadEscape,
    BadPart,
    BadFraming,
    SizeMismatch { expected: u64, actual: u64 },
    CrcMismatch { expected: u32, actual: u32 },
    BadChecksum,
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for b in data {
        crc ^= *b as u32;
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB88320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

const WRAP_COL: usize = 128;

pub fn encode(data: &[u8], name: &str) -> Vec<u8> {
    let mut out = format!(
        "=ybegin line={WRAP_COL} size={} name={name}\r\n",
        data.len()
    )
    .into_bytes();
    push_body(&mut out, data);
    out.extend_from_slice(
        format!(
            "\r\n=yend size={} crc32={:08x}\r\n",
            data.len(),
            crc32(data)
        )
        .as_bytes(),
    );
    out
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decoded {
    pub data: Vec<u8>,
    pub file_size: u64,
    pub offset: u64,
    pub multipart: bool,
}

#[derive(Clone, Copy, Debug)]
pub struct PartSpec {
    pub file_size: u64,
    pub part: u32,
    pub total: u32,
    pub offset: u64,
    pub file_crc: Option<u32>,
}

pub fn encode_part(data: &[u8], name: &str, spec: PartSpec) -> Vec<u8> {
    let begin = spec.offset + 1;
    let end = spec.offset + data.len() as u64;
    let mut out = format!(
        "=ybegin part={} total={} line={WRAP_COL} size={} name={name}\r\n=ypart begin={begin} end={end}\r\n",
        spec.part, spec.total, spec.file_size
    )
    .into_bytes();
    push_body(&mut out, data);
    let file_crc = spec
        .file_crc
        .map(|c| format!(" crc32={c:08x}"))
        .unwrap_or_default();
    out.extend_from_slice(
        format!(
            "\r\n=yend size={} part={} pcrc32={:08x}{file_crc}\r\n",
            data.len(),
            spec.part,
            crc32(data)
        )
        .as_bytes(),
    );
    out
}

fn push_body(out: &mut Vec<u8>, data: &[u8]) {
    let mut col = 0usize;
    for b in data {
        let c = b.wrapping_add(42);
        let width = if matches!(c, 0x00 | 0x0A | 0x0D | 0x3D) {
            2
        } else {
            1
        };
        if col + width > WRAP_COL {
            out.extend_from_slice(b"\r\n");
            col = 0;
        }
        if width == 2 {
            out.push(b'=');
            out.push(c.wrapping_add(64));
        } else {
            out.push(c);
        }
        col += width;
    }
}

pub fn decode(text: &[u8]) -> Result<Vec<u8>, YencError> {
    decode_part(text).map(|d| d.data)
}

pub fn decode_part(text: &[u8]) -> Result<Decoded, YencError> {
    let mut out = Vec::new();
    let mut in_body = false;
    let mut seen_begin = false;
    let mut seen_trailer = false;
    let mut seen_body = false;
    let mut file_size: Option<u64> = None;
    let mut part = None;
    let mut part_range: Option<(u64, u64)> = None;
    let mut yend_size: Option<u64> = None;
    let mut crc: Option<Result<u32, YencError>> = None;
    let mut pcrc: Option<Result<u32, YencError>> = None;
    for raw_line in text.split(|&b| b == b'\n') {
        let line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
        let marker = line.split(|&b| b == b' ' || b == b'\t').next();
        if marker == Some(&b"=ybegin"[..]) {
            if seen_begin {
                return Err(YencError::BadFraming);
            }
            in_body = true;
            seen_begin = true;
            let fields = before_filename(line);
            file_size = tag_u64(fields, b"size", YencError::Truncated)?;
            part = tag_u64(fields, b"part", YencError::BadPart)?;
            let total = tag_u64(fields, b"total", YencError::BadPart)?;
            if part == Some(0) || total.is_some_and(|total| part.is_none_or(|part| part > total)) {
                return Err(YencError::BadPart);
            }
            continue;
        }
        if marker == Some(&b"=ypart"[..]) {
            if !seen_begin || seen_trailer || seen_body || part_range.is_some() {
                return Err(YencError::BadFraming);
            }
            if part.is_none() {
                return Err(YencError::BadPart);
            }
            part_range = match (
                tag_u64(line, b"begin", YencError::BadPart)?,
                tag_u64(line, b"end", YencError::BadPart)?,
            ) {
                (Some(b), Some(e)) if b >= 1 && e >= b => Some((b, e)),
                _ => return Err(YencError::BadPart),
            };
            continue;
        }
        if marker == Some(&b"=yend"[..]) {
            if !seen_begin || seen_trailer {
                return Err(YencError::BadFraming);
            }
            in_body = false;
            seen_trailer = true;
            yend_size = tag_u64(line, b"size", YencError::Truncated)?;
            if tag_u64(line, b"part", YencError::BadPart)?.is_some_and(|n| Some(n) != part) {
                return Err(YencError::BadPart);
            }
            crc = tag_hex_u32(line, b"crc32");
            pcrc = tag_hex_u32(line, b"pcrc32");
            continue;
        }
        if !in_body || line.is_empty() {
            continue;
        }
        seen_body = true;
        let mut i = 0;
        while i < line.len() {
            if line[i] == b'=' {
                i += 1;
                if i >= line.len() {
                    return Err(YencError::BadEscape);
                }
                out.push(line[i].wrapping_sub(64).wrapping_sub(42));
            } else {
                out.push(line[i].wrapping_sub(42));
            }
            i += 1;
        }
    }
    let (Some(file_size), Some(yend_size)) = (file_size, yend_size) else {
        return Err(YencError::Truncated);
    };
    if !seen_begin || !seen_trailer {
        return Err(YencError::Truncated);
    }
    if yend_size != out.len() as u64 {
        return Err(YencError::SizeMismatch {
            expected: yend_size,
            actual: out.len() as u64,
        });
    }
    let multipart = part.is_some();
    let offset = if multipart {
        let (begin, end) = part_range.ok_or(YencError::BadPart)?;
        if end - begin + 1 != out.len() as u64 || end > file_size {
            return Err(YencError::BadPart);
        }
        begin - 1
    } else {
        if file_size != out.len() as u64 {
            return Err(YencError::SizeMismatch {
                expected: file_size,
                actual: out.len() as u64,
            });
        }
        0
    };
    let covering = if multipart { pcrc } else { crc.or(pcrc) };
    if let Some(expected) = covering {
        let expected = expected?;
        let actual = crc32(&out);
        if actual != expected {
            return Err(YencError::CrcMismatch { expected, actual });
        }
    }
    Ok(Decoded {
        data: out,
        file_size,
        offset,
        multipart,
    })
}

fn before_filename(line: &[u8]) -> &[u8] {
    let mut pos = 0;
    while pos < line.len() {
        if line[pos..].starts_with(b"name=") {
            return &line[..pos];
        }
        match line[pos..].iter().position(|&b| b == b' ' || b == b'\t') {
            Some(sep) => pos += sep + 1,
            None => break,
        }
    }
    line
}

fn tag_value<'a>(line: &'a [u8], key: &[u8]) -> Option<Result<&'a [u8], YencError>> {
    let mut values = line.split(|&b| b == b' ' || b == b'\t').filter_map(|tok| {
        let (k, v) = tok.split_at_checked(key.len())?;
        if k == key {
            v.strip_prefix(b"=")
        } else {
            None
        }
    });
    let value = values.next()?;
    Some(match values.next() {
        Some(_) => Err(YencError::BadFraming),
        None => Ok(value),
    })
}

fn tag_u64(line: &[u8], key: &[u8], malformed: YencError) -> Result<Option<u64>, YencError> {
    let Some(raw) = tag_value(line, key).transpose()? else {
        return Ok(None);
    };
    if !raw.iter().all(u8::is_ascii_digit) {
        return Err(malformed);
    }
    std::str::from_utf8(raw)
        .ok()
        .and_then(|text| text.parse().ok())
        .map(Some)
        .ok_or(malformed)
}

fn tag_hex_u32(line: &[u8], key: &[u8]) -> Option<Result<u32, YencError>> {
    let raw = match tag_value(line, key)? {
        Ok(raw) => raw,
        Err(error) => return Some(Err(error)),
    };
    if raw.is_empty() || !raw.iter().all(u8::is_ascii_hexdigit) {
        return Some(Err(YencError::BadChecksum));
    }
    let text = std::str::from_utf8(raw).map_err(|_| YencError::BadChecksum);
    Some(text.and_then(|t| u32::from_str_radix(t, 16).map_err(|_| YencError::BadChecksum)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_published_test_vector() {
        assert_eq!(crc32(b"123456789"), 0xCBF43926);
    }

    #[test]
    fn round_trip_covers_every_byte_value() {
        let all: Vec<u8> = (0..=255u8).collect();
        let text = encode(&all, "all.bin");
        assert_eq!(decode(&text).expect("decode"), all);
    }

    #[test]
    fn escaping_is_present_for_special_bytes() {
        let data = [214u8, 224, 227, 19];
        let text = encode(&data, "esc.bin");
        assert!(text.contains(&b'='), "expected escape sequences");
        assert_eq!(decode(&text).expect("decode"), data);
    }

    #[test]
    fn tampered_body_fails_crc() {
        let data = b"hello streaming world, this is a longer payload for crc";
        let mut text = encode(data, "t.bin");
        let body_pos = text.iter().position(|&b| b == b'\n').unwrap() + 1;
        text[body_pos] = text[body_pos].wrapping_add(1);
        assert!(matches!(decode(&text), Err(YencError::CrcMismatch { .. })));
    }

    #[test]
    fn missing_trailer_is_truncated() {
        let text = encode(b"some data here", "x.bin");
        let pos = text
            .windows(5)
            .rposition(|w| w == b"=yend")
            .expect("trailer present");
        assert_eq!(decode(&text[..pos]), Err(YencError::Truncated));
    }

    fn part(data: &[u8], spec: PartSpec) -> Vec<u8> {
        encode_part(data, "m.bin", spec)
    }

    #[test]
    fn multipart_part_with_only_pcrc32_decodes_with_placement() {
        let data: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let text = part(
            &data,
            PartSpec {
                file_size: 3000,
                part: 2,
                total: 3,
                offset: 1000,
                file_crc: None,
            },
        );
        let got = decode_part(&text).expect("decode multipart");
        assert_eq!(got.data, data);
        assert_eq!(
            (got.file_size, got.offset, got.multipart),
            (3000, 1000, true)
        );
    }

    #[test]
    fn whole_file_crc_on_a_part_is_not_checked_against_the_part() {
        let data = b"last part payload bytes".to_vec();
        let text = part(
            &data,
            PartSpec {
                file_size: 5000,
                part: 3,
                total: 3,
                offset: 4977,
                file_crc: Some(0xDEAD_BEEF),
            },
        );
        assert_eq!(decode_part(&text).expect("decode").data, data);
    }

    #[test]
    fn multipart_without_ypart_or_with_wrong_length_is_bad_part() {
        let data = b"abcdef".to_vec();
        let spec = PartSpec {
            file_size: 6,
            part: 1,
            total: 1,
            offset: 0,
            file_crc: None,
        };
        let good = part(&data, spec);
        let no_ypart: Vec<u8> = good
            .split(|&b| b == b'\n')
            .filter(|l| !l.starts_with(b"=ypart"))
            .flat_map(|l| [l, b"\n"].concat())
            .collect();
        assert_eq!(decode_part(&no_ypart), Err(YencError::BadPart));
        let at = good
            .windows(6)
            .position(|w| w == b"end=6\r")
            .expect("ypart end tag");
        let mut wrong_len = good.clone();
        wrong_len[at + 4] = b'9';
        assert_eq!(decode_part(&wrong_len), Err(YencError::BadPart));
    }

    #[test]
    fn ypart_begin_zero_or_end_past_file_size_is_bad_part() {
        let spec = |file_size| PartSpec {
            file_size,
            part: 1,
            total: 1,
            offset: 0,
            file_crc: None,
        };
        let good = String::from_utf8(part(b"77", spec(2))).unwrap();
        assert!(good.contains("begin=1 end=2"));
        let zero = good.replace("begin=1 end=2", "begin=0 end=1");
        assert_eq!(decode_part(zero.as_bytes()), Err(YencError::BadPart));
        assert_eq!(decode_part(&part(b"77", spec(1))), Err(YencError::BadPart));
        assert!(decode_part(good.as_bytes()).is_ok());
    }

    #[test]
    fn latin1_filename_does_not_break_decode() {
        let data: Vec<u8> = (0..=255u8).cycle().take(500).collect();
        let text = part(
            &data,
            PartSpec {
                file_size: 1500,
                part: 1,
                total: 3,
                offset: 0,
                file_crc: None,
            },
        );
        let mut latin1 = text.clone();
        let from = b"name=m.bin";
        let at = latin1
            .windows(from.len())
            .position(|w| w == from)
            .expect("name tag present");
        latin1.splice(
            at..at + from.len(),
            b"name="
                .iter()
                .chain(b"Bj\xf6rk - Joga.flac".iter())
                .copied(),
        );
        let got = decode_part(&latin1).expect("latin-1 name must decode");
        assert_eq!(got.data, data);
        assert_eq!((got.file_size, got.offset, got.multipart), (1500, 0, true));
    }

    #[test]
    fn single_part_without_crc_still_checks_size() {
        let text = b"=ybegin line=128 size=3 name=a\r\nXYZ\r\n=yend size=3\r\n";
        assert_eq!(decode(text).expect("size-only").len(), 3);
        let bad = b"=ybegin line=128 size=4 name=a\r\nXYZ\r\n=yend size=4\r\n";
        assert!(matches!(decode(bad), Err(YencError::SizeMismatch { .. })));
    }
}
