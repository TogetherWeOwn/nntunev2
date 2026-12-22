use nntune_stream::yenc::{decode, decode_part, YencError};

const YENC_RS: &str = include_str!("../src/yenc.rs");

fn strip_rust_comments(src: &str) -> String {
    let chars: Vec<char> = src.chars().collect();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut block_depth = 0usize;
    let mut in_line = false;
    let mut in_str: Option<char> = None;
    let mut escaped = false;
    let mut in_raw: Option<usize> = None;

    while i < chars.len() {
        if in_line {
            if chars[i] == '\n' {
                in_line = false;
                out.push('\n');
            } else {
                out.push(' ');
            }
            i += 1;
            continue;
        }
        if block_depth > 0 {
            if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
                block_depth += 1;
                out.push(' ');
                out.push(' ');
                i += 2;
                continue;
            }
            if chars[i] == '*' && i + 1 < chars.len() && chars[i + 1] == '/' {
                block_depth -= 1;
                out.push(' ');
                out.push(' ');
                i += 2;
                continue;
            }
            if chars[i] == '\n' {
                out.push('\n');
            } else {
                out.push(' ');
            }
            i += 1;
            continue;
        }
        if let Some(hashes) = in_raw {
            if chars[i] == '"' {
                let mut ok = true;
                for k in 0..hashes {
                    if i + 1 + k >= chars.len() || chars[i + 1 + k] != '#' {
                        ok = false;
                        break;
                    }
                }
                if ok {
                    out.push('"');
                    for _ in 0..hashes {
                        out.push('#');
                    }
                    i += 1 + hashes;
                    in_raw = None;
                    continue;
                }
            }
            out.push(chars[i]);
            i += 1;
            continue;
        }
        if let Some(q) = in_str {
            out.push(chars[i]);
            if escaped {
                escaped = false;
            } else if chars[i] == '\\' {
                escaped = true;
            } else if chars[i] == q {
                in_str = None;
            }
            i += 1;
            continue;
        }
        if let Some((hashes, len)) = raw_start(&chars, i) {
            for k in 0..len {
                out.push(chars[i + k]);
            }
            i += len;
            in_raw = Some(hashes);
            continue;
        }
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '/' {
            in_line = true;
            out.push(' ');
            out.push(' ');
            i += 2;
            continue;
        }
        if chars[i] == '/' && i + 1 < chars.len() && chars[i + 1] == '*' {
            block_depth = 1;
            out.push(' ');
            out.push(' ');
            i += 2;
            continue;
        }
        if chars[i] == '"' {
            in_str = Some('"');
            out.push('"');
            i += 1;
            continue;
        }
        if chars[i] == '\'' {
            let mut is_char = false;
            for k in 1..=4 {
                if i + k >= chars.len() {
                    break;
                }
                if chars[i + k] == '\'' {
                    is_char = true;
                    break;
                }
                if matches!(chars[i + k], '\n' | ' ' | ';' | ',' | '(' | ')') {
                    break;
                }
            }
            if is_char {
                in_str = Some('\'');
            }
            out.push('\'');
            i += 1;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn raw_start(chars: &[char], i: usize) -> Option<(usize, usize)> {
    let prev_is_ident = i > 0 && (chars[i - 1].is_ascii_alphanumeric() || chars[i - 1] == '_');
    if prev_is_ident {
        return None;
    }
    if chars[i] == 'b'
        && i + 1 < chars.len()
        && chars[i + 1] == 'r'
        && !(i + 2 < chars.len() && (chars[i + 2].is_ascii_alphanumeric() || chars[i + 2] == '_'))
    {
        let mut j = i + 2;
        let mut hashes = 0usize;
        while j < chars.len() && chars[j] == '#' {
            hashes += 1;
            j += 1;
        }
        if j < chars.len() && chars[j] == '"' {
            return Some((hashes, j - i + 1));
        }
        return None;
    }
    if chars[i] == 'r' {
        if i + 1 < chars.len() && (chars[i + 1].is_ascii_alphanumeric() || chars[i + 1] == '_') {
            return None;
        }
        let mut j = i + 1;
        let mut hashes = 0usize;
        while j < chars.len() && chars[j] == '#' {
            hashes += 1;
            j += 1;
        }
        if j < chars.len() && chars[j] == '"' {
            return Some((hashes, j - i + 1));
        }
    }
    None
}

fn narrows_to_usize(stripped: &str, name: &str) -> bool {
    let bytes = stripped.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = stripped[from..].find(name) {
        let abs = from + rel;
        let before_ok =
            abs == 0 || !(bytes[abs - 1].is_ascii_alphanumeric() || bytes[abs - 1] == b'_');
        let after_name = abs + name.len();
        let after_ok = after_name >= bytes.len()
            || !(bytes[after_name].is_ascii_alphanumeric() || bytes[after_name] == b'_');
        if before_ok && after_ok {
            let mut k = after_name;
            loop {
                while k < bytes.len() && matches!(bytes[k], b' ' | b'\t' | b'\n' | b'\r') {
                    k += 1;
                }
                if k < bytes.len() && bytes[k] == b')' {
                    k += 1;
                    continue;
                }
                break;
            }
            if stripped[k..].starts_with("as") {
                let after_as = k + 2;
                let as_after_ok = after_as >= bytes.len()
                    || !(bytes[after_as].is_ascii_alphanumeric() || bytes[after_as] == b'_');
                if as_after_ok {
                    let mut j = after_as;
                    while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r') {
                        j += 1;
                    }
                    if stripped[j..].starts_with("usize") {
                        let after_usize = j + "usize".len();
                        let usize_after_ok = after_usize >= bytes.len()
                            || !(bytes[after_usize].is_ascii_alphanumeric()
                                || bytes[after_usize] == b'_');
                        if usize_after_ok {
                            return true;
                        }
                    }
                }
            }
        }
        from = abs + name.len();
    }
    false
}

fn article(ybegin_size: u64, yend_size: u64) -> Vec<u8> {
    format!("=ybegin line=128 size={ybegin_size} name=a.bin\r\nXYZ\r\n=yend size={yend_size}\r\n")
        .into_bytes()
}

#[test]
fn single_part_size_compares_do_not_narrow_declared_u64() {
    let stripped = strip_rust_comments(YENC_RS);
    for name in ["yend_size", "file_size"] {
        assert!(
            !narrows_to_usize(&stripped, name),
            "workers/stream/src/yenc.rs still narrows `{name}` with `as usize`; \
             compare yEnc sizes in `u64` (widen `out.len()`, as the multipart \
             path already does with `out.len() as u64`)"
        );
    }
    assert!(
        stripped.contains("SizeMismatch"),
        "yenc.rs must still report SizeMismatch for single-part size lies"
    );
    assert!(
        stripped.contains("yend_size") && stripped.contains("file_size"),
        "yenc.rs must still track both single-part declared sizes"
    );
}

#[test]
fn exact_size_single_part_decodes() {
    let text = article(3, 3);
    assert_eq!(decode(&text).expect("exact size must decode").len(), 3);
    let got = decode_part(&text).expect("exact size must decode");
    assert_eq!(got.data.len(), 3);
    assert_eq!((got.file_size, got.offset, got.multipart), (3, 0, false));
}

#[test]
fn yend_size_plus_one_is_size_mismatch() {
    let text = article(3, 4);
    assert!(matches!(
        decode_part(&text),
        Err(YencError::SizeMismatch {
            expected: 4,
            actual: 3
        })
    ));
    assert!(matches!(decode(&text), Err(YencError::SizeMismatch { .. })));
}

#[test]
fn yend_size_minus_one_is_size_mismatch() {
    let text = article(3, 2);
    assert!(matches!(
        decode_part(&text),
        Err(YencError::SizeMismatch {
            expected: 2,
            actual: 3
        })
    ));
    assert!(matches!(decode(&text), Err(YencError::SizeMismatch { .. })));
}

#[test]
fn file_size_minus_one_is_size_mismatch() {
    let text = article(2, 3);
    assert!(matches!(
        decode_part(&text),
        Err(YencError::SizeMismatch {
            expected: 2,
            actual: 3
        })
    ));
    assert!(matches!(decode(&text), Err(YencError::SizeMismatch { .. })));
}

#[test]
fn file_size_plus_one_is_size_mismatch() {
    let text = article(4, 3);
    assert!(matches!(
        decode_part(&text),
        Err(YencError::SizeMismatch {
            expected: 4,
            actual: 3
        })
    ));
    assert!(matches!(decode(&text), Err(YencError::SizeMismatch { .. })));
}

#[cfg(target_pointer_width = "32")]
#[test]
fn wrap_around_yend_size_is_mismatch_on_32bit() {
    const WRAP: u64 = (1u64 << 32) + 3;
    let text = article(3, WRAP);
    assert!(
        matches!(
            decode_part(&text),
            Err(YencError::SizeMismatch {
                expected: WRAP,
                actual: 3
            })
        ),
        "yend_size differing by 2^32 must not compare equal on 32-bit"
    );
}

#[cfg(target_pointer_width = "32")]
#[test]
fn wrap_around_file_size_is_mismatch_on_32bit() {
    const WRAP: u64 = (1u64 << 32) + 3;
    let text = article(WRAP, 3);
    assert!(
        matches!(
            decode_part(&text),
            Err(YencError::SizeMismatch {
                expected: WRAP,
                actual: 3
            })
        ),
        "file_size differing by 2^32 must not compare equal on 32-bit"
    );
}
