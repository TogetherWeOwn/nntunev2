//! `opus-64`: ffmpeg (`libopus`) pins 48 kHz stereo but randomises the Ogg page serial even
//! under `-fflags +bitexact`, so [`normalize_ogg_serial`] rewrites it for byte-identical output.
//! `opusenc --serial` is deterministic but keeps the input rate and channel count.

/// Profile name carried on grant bindings and API `?profile=` values.
pub const PROFILE_NAME: &str = "opus-64";
pub const FORMAT: &str = "opus";
pub const BITRATE_KBPS: u32 = 64;
pub const SAMPLE_RATE_HZ: u32 = 48000;
pub const CHANNELS: u32 = 2;

/// Fixed Ogg page serial every artifact normalises to. Serials only
/// need uniqueness within one chained stream (RFC 3533 §6) and each
/// artifact is a single logical stream, so a constant is safe and is
/// exactly what makes cross-path bytes identical.
pub const OGG_FIXED_SERIAL: u32 = 1;

/// Pinned ffmpeg invocation for the profile. `input` is the verified
/// source audio path, `output` the artifact path; both are passed as
/// single argv elements (no shell). Flags, in order:
///
/// - `-map 0:a:0 -vn`: first audio stream only; embedded cover art
///   (a video stream in tagged FLAC/MP3) must never reach the muxer.
/// - `-c:a libopus -b:a 64k -vbr off -ar 48000 -ac 2`: the §4.1 profile.
///   Explicit CBR keeps packet bitrate at 64k; libopus's default VBR
///   treats `-b:a` as a target and can exceed the profile's envelope.
pub fn ffmpeg_argv(input: &str, output: &str) -> Vec<String> {
    vec![
        "-v".to_string(),
        "error".to_string(),
        "-fflags".to_string(),
        "+bitexact".to_string(),
        "-i".to_string(),
        input.to_string(),
        "-map".to_string(),
        "0:a:0".to_string(),
        "-vn".to_string(),
        "-map_metadata".to_string(),
        "-1".to_string(),
        "-c:a".to_string(),
        "libopus".to_string(),
        "-b:a".to_string(),
        "64k".to_string(),
        "-vbr".to_string(),
        "off".to_string(),
        "-ar".to_string(),
        "48000".to_string(),
        "-ac".to_string(),
        "2".to_string(),
        output.to_string(),
    ]
}

// Ogg page framing offsets (RFC 3533 §6).
const OGG_CAPTURE: &[u8; 4] = b"OggS";
const OGG_MIN_HEADER: usize = 27;
const OGG_SERIAL_OFFSET: usize = 14;
const OGG_CRC_OFFSET: usize = 22;
const OGG_NSEG_OFFSET: usize = 26;

/// Ogg page CRC lookup table (RFC 3533 §6, the libogg direct
/// algorithm): polynomial `0x04C11DB7`, MSB-first, initial value 0,
/// no reflection, no final XOR. This is NOT the IEEE 802.3 / zlib
/// CRC-32 (`crc32fast`): same nominal polynomial, genuinely
/// different checksum — a page stamped with the IEEE value fails
/// decoder verification and is rejected or skipped.
const fn ogg_crc_table() -> [u32; 256] {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut r = (i as u32) << 24;
        let mut j = 0;
        while j < 8 {
            r = if r & 0x8000_0000 != 0 {
                (r << 1) ^ 0x04C1_1DB7
            } else {
                r << 1
            };
            j += 1;
        }
        table[i] = r;
        i += 1;
    }
    table
}

static OGG_CRC_TABLE: [u32; 256] = ogg_crc_table();

fn ogg_crc(data: &[u8]) -> u32 {
    data.iter().fold(0u32, |crc, &b| {
        (crc << 8) ^ OGG_CRC_TABLE[(((crc >> 24) as u8) ^ b) as usize]
    })
}

/// `UnsupportedVersion`: the page is not RFC 3533 version 0, the only version this parser reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OggNormalizeError {
    Empty,
    BadCapture { offset: usize },
    UnsupportedVersion { offset: usize, version: u8 },
    Truncated { offset: usize },
}

pub fn split_ogg_pages(ogg: &[u8]) -> Result<Vec<(usize, usize)>, OggNormalizeError> {
    if ogg.is_empty() {
        return Err(OggNormalizeError::Empty);
    }
    let mut spans = Vec::new();
    let mut offset = 0;
    while offset < ogg.len() {
        let rest = &ogg[offset..];
        if rest.len() < OGG_MIN_HEADER {
            if rest.starts_with(OGG_CAPTURE) {
                return Err(OggNormalizeError::Truncated { offset });
            }
            return Err(OggNormalizeError::BadCapture { offset });
        }
        if !rest.starts_with(OGG_CAPTURE) {
            return Err(OggNormalizeError::BadCapture { offset });
        }
        if rest[4] != 0 {
            return Err(OggNormalizeError::UnsupportedVersion {
                offset,
                version: rest[4],
            });
        }
        let nseg = rest[OGG_NSEG_OFFSET] as usize;
        let table_end = OGG_MIN_HEADER + nseg;
        if rest.len() < table_end {
            return Err(OggNormalizeError::Truncated { offset });
        }
        let body_len: usize = rest[OGG_MIN_HEADER..table_end]
            .iter()
            .map(|&b| b as usize)
            .sum();
        let page_len = table_end + body_len;
        if rest.len() < page_len {
            return Err(OggNormalizeError::Truncated { offset });
        }
        spans.push((offset, page_len));
        offset += page_len;
    }
    Ok(spans)
}

/// Rewrite every Ogg page serial in `ogg` to `serial`, recomputing
/// each page's CRC (the Ogg direct CRC-32, [`ogg_crc`], over the page
/// with the CRC field zeroed). All other bytes — headers, packets,
/// granule positions — pass through untouched, so normalising the
/// same logical stream twice (or normalising an already-normalised
/// artifact) is idempotent.
///
/// Fails closed on anything that is not a clean run of Ogg pages;
/// the caller treats that as an undecodable encode, never as bytes
/// to publish.
pub fn normalize_ogg_serial(ogg: &[u8], serial: u32) -> Result<Vec<u8>, OggNormalizeError> {
    let spans = split_ogg_pages(ogg)?;
    let mut out = Vec::with_capacity(ogg.len());
    for (offset, len) in spans {
        let mut page = ogg[offset..offset + len].to_vec();
        page[OGG_SERIAL_OFFSET..OGG_SERIAL_OFFSET + 4].copy_from_slice(&serial.to_le_bytes());
        page[OGG_CRC_OFFSET..OGG_CRC_OFFSET + 4].copy_from_slice(&[0, 0, 0, 0]);
        let crc = ogg_crc(&page);
        page[OGG_CRC_OFFSET..OGG_CRC_OFFSET + 4].copy_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&page);
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyError {
    BadLength { len: usize },
    NonHex { offset: usize },
}

/// Canonical lowercase hex for a 64-char hex digest. Accepts either
/// case on input (producers emit lowercase via `hex::encode`; the
/// canonicaliser makes case confusion impossible downstream).
pub fn canonical_sha256_hex(raw: &str) -> Result<String, KeyError> {
    if raw.len() != 64 {
        return Err(KeyError::BadLength { len: raw.len() });
    }
    let mut out = String::with_capacity(64);
    for (offset, b) in raw.bytes().enumerate() {
        if !b.is_ascii_hexdigit() {
            return Err(KeyError::NonHex { offset });
        }
        out.push((b as char).to_ascii_lowercase());
    }
    Ok(out)
}

/// Content-addressed R2 key for artifact bytes in the ADR 0003
/// layout: `audio/{hh}/{hh}/{sha256hex}`. The hash is canonicalised
/// (see [`canonical_sha256_hex`]) so differently-cased spellings of
/// one digest name one object.
pub fn artifact_r2_key(artifact_sha256_hex: &str) -> Result<String, KeyError> {
    let sha = canonical_sha256_hex(artifact_sha256_hex)?;
    Ok(format!("audio/{}/{}/{}", &sha[0..2], &sha[2..4], sha))
}

/// Staged transcode input object name: `{index:04}-{sha256(file_name)}`
/// (69 chars), exactly the verify-staged name
/// (`VerifyProgress::file_key`) the front reads back from
/// `{scratch_prefix}in/`. The index keeps two files that share a name
/// from sharing one staged object; the name hash keeps hostile NZB
/// bytes out of key space entirely.
pub fn validate_transcode_input_key(key: &str) -> bool {
    let bytes = key.as_bytes();
    if bytes.len() != 69 || bytes[4] != b'-' {
        return false;
    }
    if !bytes[..4].iter().all(|b| b.is_ascii_digit()) {
        return false;
    }
    bytes[5..]
        .iter()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
}

pub const MAX_TRANSCODE_PREFIX_BYTES: usize = 256;

/// True only for a verify staging round directory with the canonical
/// `ingest-scratch/{job_id}/r{round}/` spelling.
pub fn validate_transcode_prefix(prefix: &str, job_id: &str) -> bool {
    if prefix.len() > MAX_TRANSCODE_PREFIX_BYTES
        || !(1..=64).contains(&job_id.len())
        || !job_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return false;
    }
    prefix
        .strip_prefix("ingest-scratch/")
        .and_then(|path| path.strip_prefix(job_id))
        .and_then(|path| path.strip_prefix("/r"))
        .and_then(|round| round.strip_suffix('/'))
        .is_some_and(|round| {
            (round == "0" || !round.starts_with('0'))
                && round.bytes().all(|b| b.is_ascii_digit())
                && round.parse::<u32>().is_ok()
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffmpeg_argv_is_pinned() {
        assert_eq!(
            ffmpeg_argv("/in/flac", "/out/ogg"),
            vec![
                "-v",
                "error",
                "-fflags",
                "+bitexact",
                "-i",
                "/in/flac",
                "-map",
                "0:a:0",
                "-vn",
                "-map_metadata",
                "-1",
                "-c:a",
                "libopus",
                "-b:a",
                "64k",
                "-vbr",
                "off",
                "-ar",
                "48000",
                "-ac",
                "2",
                "/out/ogg",
            ]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
        );
    }

    #[test]
    fn profile_consts_match_section_4_1() {
        assert_eq!(PROFILE_NAME, "opus-64");
        assert_eq!(FORMAT, "opus");
        assert_eq!(BITRATE_KBPS, 64);
        assert_eq!(SAMPLE_RATE_HZ, 48000);
        assert_eq!(CHANNELS, 2);
    }

    fn test_page(serial: u32, body: &[u8], sequence: u32) -> Vec<u8> {
        let mut page = Vec::new();
        page.extend_from_slice(b"OggS");
        page.push(0);
        page.push(0);
        page.extend_from_slice(&0u64.to_le_bytes());
        page.extend_from_slice(&serial.to_le_bytes());
        page.extend_from_slice(&sequence.to_le_bytes());
        page.extend_from_slice(&[0, 0, 0, 0]);
        let mut rest = body.len();
        let mut table = Vec::new();
        if rest == 0 {
            table.push(0);
        }
        while rest > 0 {
            let take = rest.min(255);
            table.push(take as u8);
            rest -= take;
        }
        page.push(table.len() as u8);
        page.extend_from_slice(&table);
        page.extend_from_slice(body);
        let crc = ogg_crc(&page);
        page[OGG_CRC_OFFSET..OGG_CRC_OFFSET + 4].copy_from_slice(&crc.to_le_bytes());
        page
    }

    fn crcs_verify(ogg: &[u8]) -> bool {
        let Ok(spans) = split_ogg_pages(ogg) else {
            return false;
        };
        spans.iter().all(|&(offset, len)| {
            let mut page = ogg[offset..offset + len].to_vec();
            let stored =
                u32::from_le_bytes(page[OGG_CRC_OFFSET..OGG_CRC_OFFSET + 4].try_into().unwrap());
            page[OGG_CRC_OFFSET..OGG_CRC_OFFSET + 4].copy_from_slice(&[0, 0, 0, 0]);
            ogg_crc(&page) == stored
        })
    }

    const REAL_ENCODER_PAGE: &[u8; 58] = &[
        0x4f, 0x67, 0x67, 0x53, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x5d,
        0xc0, 0xb3, 0x47, 0x00, 0x00, 0x00, 0x00, 0xd6, 0x10, 0x13, 0x27, 0x01, 0x1e, 0x01, 0x76,
        0x6f, 0x72, 0x62, 0x69, 0x73, 0x00, 0x00, 0x00, 0x00, 0x02, 0x44, 0xac, 0x00, 0x00, 0x00,
        0x00, 0x00, 0x00, 0x03, 0x71, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0xb8, 0x01,
    ];

    #[test]
    fn ogg_crc_matches_a_real_encoder_page() {
        assert!(crcs_verify(REAL_ENCODER_PAGE));
        let mut zeroed = REAL_ENCODER_PAGE.to_vec();
        zeroed[OGG_CRC_OFFSET..OGG_CRC_OFFSET + 4].copy_from_slice(&[0, 0, 0, 0]);
        assert_eq!(ogg_crc(&zeroed), 0x2713_10d6);
        assert_ne!(crc32fast::hash(&zeroed), 0x2713_10d6);

        let out = normalize_ogg_serial(REAL_ENCODER_PAGE, OGG_FIXED_SERIAL).unwrap();
        assert!(crcs_verify(&out));
        let serial = u32::from_le_bytes(
            out[OGG_SERIAL_OFFSET..OGG_SERIAL_OFFSET + 4]
                .try_into()
                .unwrap(),
        );
        assert_eq!(serial, OGG_FIXED_SERIAL);
        assert_eq!(
            &out[OGG_MIN_HEADER + 1..],
            &REAL_ENCODER_PAGE[OGG_MIN_HEADER + 1..]
        );
    }

    #[test]
    fn normalise_rewrites_serial_and_crc_only() {
        let mut ogg = test_page(0xDEAD_BEEF, b"OpusHead-payload", 0);
        ogg.extend_from_slice(&test_page(0xDEAD_BEEF, &vec![0xABu8; 600], 1));
        assert!(crcs_verify(&ogg));

        let out = normalize_ogg_serial(&ogg, OGG_FIXED_SERIAL).unwrap();
        assert_eq!(out.len(), ogg.len());
        assert!(crcs_verify(&out));

        let spans = split_ogg_pages(&out).unwrap();
        assert_eq!(spans.len(), 2);
        for (offset, _) in &spans {
            let serial = u32::from_le_bytes(out[*offset + 14..*offset + 18].try_into().unwrap());
            assert_eq!(serial, OGG_FIXED_SERIAL);
        }
        let strip = |bytes: &[u8]| -> Vec<u8> {
            split_ogg_pages(bytes)
                .unwrap()
                .iter()
                .flat_map(|&(o, l)| {
                    let nseg = bytes[o + OGG_NSEG_OFFSET] as usize;
                    bytes[o + OGG_MIN_HEADER + nseg..o + l].to_vec()
                })
                .collect()
        };
        assert_eq!(strip(&out), strip(&ogg));
    }

    #[test]
    fn normalise_rejects_non_ogg() {
        assert_eq!(normalize_ogg_serial(&[], 1), Err(OggNormalizeError::Empty));
        assert_eq!(
            normalize_ogg_serial(b"RIFF....", 1),
            Err(OggNormalizeError::BadCapture { offset: 0 })
        );
        assert_eq!(
            normalize_ogg_serial(b"OggS", 1),
            Err(OggNormalizeError::Truncated { offset: 0 })
        );
        let mut bad_ver = test_page(1, b"x", 0);
        bad_ver[4] = 7;
        assert_eq!(
            normalize_ogg_serial(&bad_ver, 1),
            Err(OggNormalizeError::UnsupportedVersion {
                offset: 0,
                version: 7
            })
        );
        let mut trailing = test_page(1, b"x", 0);
        trailing.extend_from_slice(b"junk");
        assert_eq!(
            normalize_ogg_serial(&trailing, 1),
            Err(OggNormalizeError::BadCapture {
                offset: test_page(1, b"x", 0).len()
            })
        );
        let mut cut = test_page(1, b"longer-body", 0);
        cut.truncate(cut.len() - 3);
        assert_eq!(
            normalize_ogg_serial(&cut, 1),
            Err(OggNormalizeError::Truncated { offset: 0 })
        );
    }

    #[test]
    fn artifact_key_layout_and_canonicalisation() {
        let sha = "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
        assert_eq!(artifact_r2_key(sha).unwrap(), format!("audio/9d/70/{sha}"));
        assert_eq!(
            artifact_r2_key(&sha.to_ascii_uppercase()).unwrap(),
            format!("audio/9d/70/{sha}")
        );
        assert_eq!(artifact_r2_key("abc"), Err(KeyError::BadLength { len: 3 }));
        let mut non_hex = "0".repeat(64);
        non_hex.replace_range(7..8, "z");
        assert_eq!(
            artifact_r2_key(&non_hex),
            Err(KeyError::NonHex { offset: 7 })
        );
    }

    #[test]
    fn transcode_input_key_shape_is_indexed_staged_name() {
        let hex = "9d70f11bc759d734ebb343f5932f005cebb343f5932f005c9d70f11bc759d734";
        assert!(validate_transcode_input_key(&format!("0007-{hex}")));
        assert!(validate_transcode_input_key(&format!("1023-{hex}")));
        assert!(!validate_transcode_input_key(hex));
        assert!(!validate_transcode_input_key("7-9d70"));
        assert!(!validate_transcode_input_key(&format!("0007_{hex}")));
        assert!(!validate_transcode_input_key(&format!(
            "0007-{}",
            hex.to_ascii_uppercase()
        )));
        assert!(!validate_transcode_input_key(&format!("0007-{hex}/")));
        assert!(!validate_transcode_input_key("../0007-x"));
        assert!(!validate_transcode_input_key(""));
        assert!(!validate_transcode_input_key(&format!("0007-{hex}x")));
    }
}
