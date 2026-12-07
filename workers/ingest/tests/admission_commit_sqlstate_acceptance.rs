//! Acceptance tests: admission commit and sibling upsert failures emit SQLSTATE only.
//!
//! These Hyperdrive paths cannot execute on the host. Source predicates inspect
//! the actual execute-error closures (not unrelated events elsewhere), plus
//! one-level SQLSTATE helpers. Synthetic mutants exercise the same predicates:
//! dropping the log/category or its trace/build context must fail the guard.
//! The paired logging-standard acceptance file remains independently protected.

fn production(source: &str) -> &str {
    source
        .split_once("#[cfg(test)]")
        .expect("source must have a test module boundary")
        .0
}

/// Match a call/body delimiter without counting comments or string contents.
fn balanced_end(source: &str, open: usize, left: u8, right: u8) -> Option<usize> {
    let bytes = source.as_bytes();
    let mut depth = 0usize;
    let mut i = open;
    while i < bytes.len() {
        if bytes[i..].starts_with(b"//") {
            i += source[i..].find('\n').unwrap_or(bytes.len() - i);
            continue;
        }
        if bytes[i..].starts_with(b"/*") {
            let mut comments = 1;
            i += 2;
            while i < bytes.len() && comments > 0 {
                if bytes[i..].starts_with(b"/*") {
                    comments += 1;
                    i += 2;
                } else if bytes[i..].starts_with(b"*/") {
                    comments -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if bytes[i] == b'"' {
            // A raw string's closing quote has the same hash suffix as its opener.
            let hashes = bytes[..i].iter().rev().take_while(|b| **b == b'#').count();
            let raw = i > hashes && bytes[i - hashes - 1] == b'r';
            i += 1;
            if raw {
                let suffix = format!("\"{}", "#".repeat(hashes));
                i += source[i..].find(&suffix)? + suffix.len();
            } else {
                while i < bytes.len() && bytes[i] != b'"' {
                    i += if bytes[i] == b'\\' { 2 } else { 1 };
                }
                i += 1;
            }
            continue;
        }
        if bytes[i] == left {
            depth += 1;
        } else if bytes[i] == right {
            depth -= 1;
            if depth == 0 {
                return Some(i + 1);
            }
        }
        i += 1;
    }
    None
}

fn fn_body<'a>(source: &'a str, name: &str) -> Option<&'a str> {
    let start = source.find(&format!("fn {name}("))?;
    let open = source[start..].find('{')? + start;
    Some(&source[open..balanced_end(source, open, b'{', b'}')?])
}

fn execute_error_handler<'a>(body: &'a str, sql: &str) -> &'a str {
    let after_execute = body
        .split_once(sql)
        .expect("execute SQL anchor must exist")
        .1;
    let after_map = after_execute
        .split_once(".map_err(")
        .expect("execute failure must have an error handler")
        .1;
    let open = after_map.find('{').expect("error closure must have a body");
    &after_map[open..balanced_end(after_map, open, b'{', b'}').expect("closed error handler")]
}

fn upsert_handler() -> &'static str {
    let consumer = production(include_str!("../src/queue_consumer.rs"));
    let edge_impl = consumer
        .split_once("impl MatchWriteRuntime for EdgeMatchWrite<'_>")
        .expect("edge upsert impl must exist")
        .1;
    let upsert = fn_body(edge_impl, "upsert").expect("edge upsert body must exist");
    execute_error_handler(upsert, "upsert_library_sql()")
}

fn compact(source: &str) -> String {
    source.chars().filter(|c| !c.is_whitespace()).collect()
}

/// Pin all four emit arguments together; another log cannot supply missing fields.
fn assert_failure_event(handler: &str, event: &str, trace: &str, build: &str, category: &str) {
    let calls: Vec<&str> = handler
        .match_indices("emit(")
        .filter(|(i, _)| {
            *i == 0
                || !handler.as_bytes()[i - 1].is_ascii_alphanumeric()
                    && handler.as_bytes()[i - 1] != b'_'
        })
        .filter_map(|(i, _)| {
            let open = i + "emit".len();
            let end = balanced_end(handler, open, b'(', b')')?;
            Some(&handler[i..end])
        })
        .filter(|call| call.contains(&format!("\"{event}\"")))
        .collect();
    assert_eq!(
        calls.len(),
        1,
        "failure handler must emit {event} exactly once"
    );
    let call = compact(calls[0]);
    assert!(
        call.starts_with(&format!("emit(Level::Error,{trace},\"{event}\","))
            || call.starts_with(&format!(
                "emit(nntune_logging::Level::Error,{trace},\"{event}\","
            )),
        "failure event must keep Error level and the originating trace: {call}"
    );
    assert!(
        call.contains("serde_json::json!({"),
        "structured fields required: {call}"
    );
    assert!(
        call.contains(&format!("\"build_sha\":{build}")),
        "build identity missing: {call}"
    );
    assert!(
        call.contains(&format!("\"sqlstate\":{category}")),
        "SQLSTATE category missing: {call}"
    );
}

fn assert_upsert_event(handler: &str) {
    assert_failure_event(
        handler,
        "ingest.library.upsert_failed",
        "self.trace_id",
        "crate::build_sha_from_env(self.env)",
        "sqlstate.unwrap_or(\"none\")",
    );
}

#[test]
fn sibling_precedent_still_logs_sqlstate_only() {
    let handler = upsert_handler();
    assert!(handler.contains("error.as_db_error().map(|db| db.code().code())"));
    assert_upsert_event(handler);
}
