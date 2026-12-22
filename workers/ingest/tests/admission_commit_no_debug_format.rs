fn production(source: &str) -> &str {
    source
        .split_once("#[cfg(test)]")
        .expect("source must have a test module boundary")
        .0
}

fn mark_queued_body() -> &'static str {
    let prod = production(include_str!("../src/lib.rs"));
    let pg_impl = prod
        .split_once("impl AdmissionLedger for PgAdmissionLedger")
        .expect("PgAdmissionLedger impl must exist")
        .1;
    pg_impl
        .split_once("async fn mark_queued")
        .expect("PgAdmissionLedger::mark_queued must exist")
        .1
        .split_once("async fn release_claim")
        .expect("release_claim must bound mark_queued")
        .0
}

fn fn_body(source: &str, name: &str) -> Option<String> {
    let start = source.find(&format!("fn {name}("))?;
    let open = source[start..].find('{')? + start;
    let mut depth = 0usize;
    for (i, ch) in source[open..].char_indices() {
        match ch {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(source[open..=open + i].to_string());
                }
            }
            _ => {}
        }
    }
    None
}

fn commit_context() -> String {
    let body = mark_queued_body();
    let mut context = body.to_string();
    let sources = [
        production(include_str!("../src/lib.rs")),
        production(include_str!("../src/library.rs")),
    ];
    let mut names: Vec<&str> = Vec::new();
    for (i, _) in body.match_indices('(') {
        let name: String = body[..i]
            .chars()
            .rev()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if !name.is_empty() {
            names.push(Box::leak(name.into_boxed_str()));
        }
    }
    for name in names {
        for source in sources {
            if let Some(helper) = fn_body(source, name) {
                context.push_str("\n// helper: ");
                context.push_str(name);
                context.push('\n');
                context.push_str(&helper);
            }
        }
    }
    context
}

fn string_literal_bodies(context: &str) -> Vec<&str> {
    let b = context.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'/' && b.get(i + 1) == Some(&b'/') {
            while i < b.len() && b[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
            let mut depth = 1usize;
            i += 2;
            while i < b.len() && depth > 0 {
                if b[i] == b'/' && b.get(i + 1) == Some(&b'*') {
                    depth += 1;
                    i += 2;
                } else if b[i] == b'*' && b.get(i + 1) == Some(&b'/') {
                    depth -= 1;
                    i += 2;
                } else {
                    i += 1;
                }
            }
            continue;
        }
        if let Some((hashes, body_start, is_byte)) = raw_string_open(b, i) {
            match raw_string_end(b, body_start, hashes) {
                Some((body_end, next)) => {
                    if !is_byte {
                        out.push(&context[body_start..body_end]);
                    }
                    i = next;
                }
                None => break,
            }
            continue;
        }
        if b[i] == b'b' && b.get(i + 1) == Some(&b'"') && !prev_is_ident(b, i) {
            i = cooked_end(b, i + 2).1;
            continue;
        }
        if b[i] == b'"' {
            let (body_end, next) = cooked_end(b, i + 1);
            out.push(&context[i + 1..body_end]);
            i = next;
            continue;
        }
        if b[i] == b'\'' {
            if let Some(next) = char_end(b, i) {
                i = next;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn prev_is_ident(b: &[u8], i: usize) -> bool {
    i.checked_sub(1)
        .is_some_and(|p| b[p].is_ascii_alphanumeric() || b[p] == b'_')
}

fn raw_string_open(b: &[u8], i: usize) -> Option<(usize, usize, bool)> {
    let (mut j, is_byte) = match b[i] {
        b'r' => (i + 1, false),
        b'b' if b.get(i + 1) == Some(&b'r') => (i + 2, true),
        _ => return None,
    };
    if prev_is_ident(b, i) {
        return None;
    }
    let mut hashes = 0;
    while b.get(j) == Some(&b'#') {
        hashes += 1;
        j += 1;
    }
    if b.get(j) == Some(&b'"') {
        Some((hashes, j + 1, is_byte))
    } else {
        None
    }
}

fn raw_string_end(b: &[u8], start: usize, hashes: usize) -> Option<(usize, usize)> {
    let mut j = start;
    while j < b.len() {
        if b[j] == b'"' {
            let mut k = j + 1;
            let mut n = 0;
            while n < hashes && b.get(k) == Some(&b'#') {
                n += 1;
                k += 1;
            }
            if n == hashes {
                return Some((j, k));
            }
        }
        j += 1;
    }
    None
}

fn cooked_end(b: &[u8], start: usize) -> (usize, usize) {
    let mut j = start;
    while j < b.len() {
        if b[j] == b'\\' {
            j += 2;
            continue;
        }
        if b[j] == b'"' {
            return (j, j + 1);
        }
        j += 1;
    }
    (b.len(), b.len())
}

fn char_end(b: &[u8], i: usize) -> Option<usize> {
    let c1 = *b.get(i + 1)?;
    if c1 == b'\\' {
        let mut j = i + 2;
        while j < b.len() && b[j] != b'\'' {
            j += 1;
        }
        return if j < b.len() { Some(j + 1) } else { None };
    }
    if b.get(i + 2) == Some(&b'\'') {
        return Some(i + 3);
    }
    None
}

fn debug_placeholder(body: &str) -> Option<&str> {
    let b = body.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'{' {
            if b.get(i + 1) == Some(&b'{') {
                i += 2;
                continue;
            }
            if let Some(len) = b[i + 1..].iter().position(|c| *c == b'}') {
                let placeholder = &body[i..i + 1 + len + 1];
                let inner = placeholder[1..placeholder.len() - 1].trim_end();
                if inner.contains(':') && inner.ends_with('?') {
                    return Some(placeholder);
                }
                i += 1 + len + 1;
                continue;
            }
            break;
        }
        i += 1;
    }
    None
}

fn assert_no_debug_format(context: &str) {
    for body in string_literal_bodies(context) {
        assert!(
            debug_placeholder(body).is_none(),
            "failure path must not Debug-format server details: {body}"
        );
    }
}

#[test]
fn failure_contexts_use_no_debug_format_specifier() {
    assert_no_debug_format(&commit_context());
    assert_no_debug_format(&upsert_context());
}

fn log_statements(context: &str) -> Vec<&str> {
    let literals = string_literal_bodies(context);
    let mut out = Vec::new();
    for name in [
        "emit(",
        "console_log!(",
        "console_error!(",
        "format!(",
        "format_args!(",
    ] {
        for (start, _) in context.match_indices(name) {
            let open = start + name.len() - 1;
            let mut depth = 0usize;
            for (offset, ch) in context[open..].char_indices() {
                let i = open + offset;
                let in_literal = literals.iter().any(|body| {
                    let body_start = body.as_ptr() as usize - context.as_ptr() as usize;
                    (body_start..body_start + body.len()).contains(&i)
                });
                if in_literal {
                    continue;
                }
                if ch == '(' {
                    depth += 1;
                } else if ch == ')' {
                    depth -= 1;
                    if depth == 0 {
                        out.push(&context[start..=i]);
                        break;
                    }
                }
            }
        }
    }
    out
}

fn upsert_context() -> String {
    let consumer = production(include_str!("../src/queue_consumer.rs"));
    let edge_impl = consumer
        .split_once("impl MatchWriteRuntime for EdgeMatchWrite<'_>")
        .expect("edge upsert impl must exist")
        .1;
    fn_body(edge_impl, "upsert").expect("edge upsert body must exist")
}

fn scrub_sqlstate_calls(statement: &str) -> String {
    const HELPER: &str = "admission_commit_sqlstate";
    let mut out = String::with_capacity(statement.len());
    let mut rest = statement;
    while let Some(i) = rest.find(HELPER) {
        out.push_str(&rest[..i]);
        let after = &rest[i + HELPER.len()..];
        match sqlstate_call_len(after).filter(|_| !prev_is_ident(rest.as_bytes(), i)) {
            Some(len) => {
                out.push(' ');
                rest = &after[len..];
            }
            None => {
                out.push_str(HELPER);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn sqlstate_call_len(s: &str) -> Option<usize> {
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if b.get(i) != Some(&b'(') {
        return None;
    }
    i += 1;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if b.get(i) != Some(&b'&') {
        return None;
    }
    i += 1;
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    let start = i;
    while i < b.len() && (b[i].is_ascii_alphanumeric() || b[i] == b'_') {
        i += 1;
    }
    if &s[start..i] != "e" && &s[start..i] != "error" {
        return None;
    }
    while i < b.len() && b[i].is_ascii_whitespace() {
        i += 1;
    }
    if b.get(i) != Some(&b')') {
        return None;
    }
    Some(i + 1)
}

fn raw_error_tokens(statement: &str) -> Vec<&str> {
    statement
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|tok| *tok == "e" || *tok == "error")
        .collect()
}

fn assert_no_raw_error(context: &str) {
    assert_no_debug_format(context);
    let compact: String = context.chars().filter(|c| !c.is_whitespace()).collect();
    for leak in [".message()", ".detail()", ".hint()"] {
        assert!(
            !compact.contains(leak),
            "server detail accessor {leak}: {context}"
        );
    }
    for raw in ["e.to_string()", "error.to_string()"] {
        assert!(
            !compact
                .match_indices(raw)
                .any(|(i, _)| !prev_is_ident(compact.as_bytes(), i)),
            "helper must not Display-format the raw error: {context}"
        );
    }
    let statements = log_statements(context);
    assert!(
        !statements.is_empty(),
        "privacy guard must inspect a real log invocation"
    );
    for statement in statements {
        let scrubbed = scrub_sqlstate_calls(statement);
        assert!(
            raw_error_tokens(&scrubbed).is_empty(),
            "log must not capture, format or serialize the raw error: {statement}"
        );
    }
}

#[test]
fn failure_logs_never_interpolate_the_raw_error() {
    for (context, event) in [
        (commit_context(), "ingest.admission.commit_failed"),
        (upsert_context(), "ingest.library.upsert_failed"),
    ] {
        assert!(
            log_statements(&context)
                .iter()
                .any(|stmt| stmt.starts_with("emit(") && stmt.contains(event)),
            "privacy guard must inspect the structured {event} invocation"
        );
        assert_no_raw_error(&context);
    }
}

#[test]
fn structured_emit_guards_reject_captured_and_positional_error_mutants() {
    for event in [
        "ingest.admission.commit_failed",
        "ingest.library.upsert_failed",
    ] {
        for value in [
            "format!(\"{e:?}\")",
            "format!(\"{error:#?}\")",
            "format!(\"{:?}\", e)",
            "format!(\"{:#?}\", error)",
            "format!(\"{error:x?}\")",
            "format!(\"{e:10? }\")",
            "format!(r#\"{error:#?}\"#)",
            "format!(\"{e}\")",
            "format!(\"{error:}\")",
            "format!(\"{}\",\n e\n)",
            "format!(\"{0}\", error)",
            "format!(r#\"{e}\"#)",
            "format!(\"benign ); {}\", e)",
            "e.to_string()",
            "error.to_string()",
            "e",
            "error",
            "error.as_db_error().unwrap().message()",
            "error.as_db_error().unwrap().detail()",
            "error.as_db_error().unwrap().hint()",
        ] {
            let mutant = format!(
                "emit(Level::Error, trace_id, {event:?}, serde_json::json!({{\"build_sha\": build_sha, \"sqlstate\": {value}}}));"
            );
            assert!(
                std::panic::catch_unwind(|| assert_no_raw_error(&mutant)).is_err(),
                "privacy guard accepted leaked error: {mutant}"
            );
        }
    }
}

#[test]
fn structured_emit_guards_accept_only_sanitized_error_uses() {
    let commit = r#"emit(Level::Error, trace_id, "ingest.admission.commit_failed",
        serde_json::json!({"build_sha": build_sha, "sqlstate": admission_commit_sqlstate(&e)}));"#;
    let upsert = r#"crate::emit(nntune_logging::Level::Error, trace_id, "ingest.library.upsert_failed",
        serde_json::json!({"build_sha": build_sha, "sqlstate": sqlstate.unwrap_or("none")}));"#;
    assert_eq!(log_statements(commit).len(), 1);
    assert_eq!(log_statements(upsert).len(), 1);
    assert_no_raw_error(commit);
    assert_no_raw_error(upsert);
    assert_no_debug_format(r#"bar()?; let literal = "{{error:?}}"; let raw = r"{{e:#?}}";"#);
    assert!(std::panic::catch_unwind(|| assert_no_raw_error("no log invocation")).is_err());
}

#[test]
fn structured_emit_guard_cannot_scrub_a_second_raw_error_argument() {
    let mutant = r#"emit(Level::Error, trace_id, "ingest.admission.commit_failed",
        serde_json::json!({"build_sha": build_sha,
            "sqlstate": admission_commit_sqlstate(&e), "extra": format!("{e}")}));"#;
    assert!(std::panic::catch_unwind(|| assert_no_raw_error(mutant)).is_err());
    let disguised_helper = mutant
        .replace(
            "admission_commit_sqlstate",
            "unsafe_admission_commit_sqlstate",
        )
        .replace(", \"extra\": format!(\"{e}\")", "");
    assert!(std::panic::catch_unwind(|| assert_no_raw_error(&disguised_helper)).is_err());
    for rendering in [
        "format!(\"{error:#?}\")",
        "format!(\"{error}\")",
        "format!(\"{}\", error)",
        "error.to_string()",
    ] {
        let helper_leak = format!(
            r#"emit(Level::Error, trace_id, "ingest.admission.commit_failed",
            serde_json::json!({{"sqlstate": admission_commit_sqlstate(&e)}}));
            fn admission_commit_sqlstate(error: &Error) -> String {{ {rendering} }}"#
        );
        assert!(std::panic::catch_unwind(|| assert_no_raw_error(&helper_leak)).is_err());
    }
}

#[test]
fn legacy_console_leaks_are_still_rejected() {
    for mutant in [
        r#"console_log!("{}", e);"#,
        r#"console_error!("{error}");"#,
        r#"console_log!("{e:#?}");"#,
    ] {
        assert!(std::panic::catch_unwind(|| assert_no_raw_error(mutant)).is_err());
    }
}
