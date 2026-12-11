const REPAIR_RS: &str = include_str!("../src/repair.rs");

fn production_source() -> &'static str {
    REPAIR_RS
        .split_once("#[cfg(test)]")
        .expect("test module must exist")
        .0
}

fn fn_body(source: &str, name: &str, next: &str) -> String {
    let after = source
        .split_once(name)
        .unwrap_or_else(|| panic!("{name} must exist"))
        .1;
    after
        .split_once(next)
        .map(|(head, _)| head.to_string())
        .unwrap_or_else(|| after.to_string())
}

fn strip_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < bytes.len() {
        if (bytes[i] == b'r' || (bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'r'))
            && i + 1 < bytes.len()
        {
            let mut j = i;
            if bytes[j] == b'b' {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'r' {
                j += 1;
                let mut hashes = 0usize;
                while j < bytes.len() && bytes[j] == b'#' {
                    hashes += 1;
                    j += 1;
                }
                if j < bytes.len() && bytes[j] == b'"' {
                    let closing: Vec<u8> = std::iter::once(b'"')
                        .chain(std::iter::repeat_n(b'#', hashes))
                        .collect();
                    out.push_str(&source[i..=j]);
                    i = j + 1;
                    loop {
                        if i >= bytes.len() {
                            break;
                        }
                        if source.as_bytes()[i..].starts_with(&closing) {
                            out.push_str(&source[i..i + closing.len()]);
                            i += closing.len();
                            break;
                        }
                        out.push(bytes[i] as char);
                        i += 1;
                    }
                    continue;
                }
            }
        }
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i];
            out.push(quote as char);
            i += 1;
            while i < bytes.len() {
                let c = bytes[i];
                out.push(c as char);
                if c == b'\\' && i + 1 < bytes.len() {
                    out.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
                if c == quote {
                    i += 1;
                    break;
                }
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            continue;
        }
        out.push(bytes[i] as char);
        i += 1;
    }
    out
}

#[test]
fn call_repair_streams_reply_within_cap() {
    let source = production_source();
    let body = fn_body(source, "pub async fn call_repair", "#[cfg(test)]");
    let code = strip_comments(&body);
    assert!(
        !code.contains("bytes().await"),
        "call_repair must not collect the full reply with an unbounded \
         whole-body read before the cap (repair.rs:141); stream the reply \
         within MAX_REPAIR_REPLY_BYTES instead"
    );
    assert!(
        code.contains("MAX_REPAIR_REPLY_BYTES"),
        "call_repair must enforce MAX_REPAIR_REPLY_BYTES while reading the \
         reply, not only inside classify_repair_reply after the full body is buffered"
    );
}
