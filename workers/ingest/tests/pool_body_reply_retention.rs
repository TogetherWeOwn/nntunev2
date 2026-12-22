fn production_source() -> &'static str {
    let source = include_str!("../src/pool_body.rs");
    source
        .split_once("#[cfg(test)]")
        .map(|(head, _)| head)
        .unwrap_or(source)
}

fn code_without_comments(source: &str) -> String {
    let bytes = source.as_bytes();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    let mut in_string = false;
    let mut in_char = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_string {
            out.push(b as char);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_string = false;
            }
            i += 1;
            continue;
        }
        if in_char {
            out.push(b as char);
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'\'' {
                in_char = false;
            }
            i += 1;
            continue;
        }
        if b == b'"' {
            in_string = true;
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'\'' {
            in_char = true;
            out.push(b as char);
            i += 1;
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b == b'/' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push(' ');
            continue;
        }
        out.push(b as char);
        i += 1;
    }
    out
}

fn call_pool_body_code() -> String {
    let production = production_source();
    let start = production
        .find("fn call_pool_body")
        .expect("pool_body.rs must define fn call_pool_body");
    code_without_comments(&production[start..])
}

#[test]
fn fetcher_must_not_buffer_unbounded_body_before_cap() {
    let fetcher = call_pool_body_code();
    assert!(
        !fetcher.contains(".bytes()"),
        "call_pool_body must not drain the pool reply with response.bytes() before the cap: \
         that retains the whole (unbounded) body first and only then rejects oversize"
    );
    assert!(
        !fetcher.contains(".text()"),
        "call_pool_body must not drain the pool reply with response.text() before the cap: \
         that retains the whole body as text first instead of enforcing the byte cap while reading"
    );
    assert!(
        !fetcher.contains(".json()"),
        "call_pool_body must not drain the pool reply with response.json() before the cap"
    );
}

#[test]
fn fetcher_must_enforce_cap_and_fail_closed_as_rejected() {
    let fetcher = call_pool_body_code();
    assert!(
        fetcher.contains("MAX_BODY_REPLY_BYTES"),
        "call_pool_body itself must enforce MAX_BODY_REPLY_BYTES while reading: \
         leaving the cap to classify_body_reply means the full body was already retained"
    );
    assert!(
        fetcher.contains("Rejected"),
        "call_pool_body must be able to fail closed as PoolBodyError::Rejected on oversize: \
         passing a silently truncated 16 MiB prefix to classify_body_reply yields Bytes, not Rejected, \
         so the fetcher must observe that more bytes existed"
    );
}
