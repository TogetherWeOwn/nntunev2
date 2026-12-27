use std::path::PathBuf;

const NAMED_FILES: &[&str] = &[
    "auth.rs",
    "library.rs",
    "handlers.rs",
    "session.rs",
    "vault.rs",
    "native_rest.rs",
];

const EXPECT_BAN: &[&str] = &[".expect("];
const UNWRAP_BAN: &[&str] = &[
    ".unwrap(",
    ".unwrap_or(",
    ".unwrap_or_else(",
    ".unwrap_or_default(",
];

fn src_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn read_src(rel: &str) -> String {
    let path = src_dir().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()))
}

fn collect_rs_files(dir: &std::path::Path, out: &mut Vec<PathBuf>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot list {}: {e}", dir.display()));
    for entry in entries {
        let entry = entry.unwrap_or_else(|e| panic!("cannot read dir entry: {e}"));
        let path = entry.path();
        if path.is_dir() {
            collect_rs_files(&path, out);
        } else if path.extension().is_some_and(|ext| ext == "rs") {
            out.push(path);
        }
    }
    out.sort();
}

fn ident_continue(c: char) -> bool {
    c == '_' || c.is_alphanumeric() || !c.is_ascii()
}

fn ident_start(c: char) -> bool {
    c == '_' || c.is_alphabetic() || !c.is_ascii()
}

fn is_raw_prefix_at(chars: &[char], i: usize) -> bool {
    let mut run_start = i;
    while run_start > 0 {
        let prev = chars[run_start - 1];
        if ident_continue(prev) {
            run_start -= 1;
        } else {
            break;
        }
    }
    let run: String = chars[run_start..=i].iter().collect();
    if run != "r" && run != "br" && run != "cr" {
        return false;
    }
    if run_start > 0 {
        let before = chars[run_start - 1];
        if before == '"' || before == '\'' {
            return false;
        }
    }
    true
}

fn strip_code_for_scan(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        if c == 'r' && (next == Some('"') || next == Some('#')) && is_raw_prefix_at(&chars, i) {
            let mut j = i + 1;
            let mut hashes = 0usize;
            while chars.get(j).copied() == Some('#') {
                hashes += 1;
                j += 1;
            }
            if chars.get(j).copied() == Some('"') {
                for ch in chars.iter().take(j + 1).skip(i) {
                    out.push(*ch);
                }
                i = j + 1;
                loop {
                    if i >= chars.len() {
                        break;
                    }
                    if chars[i] == '"'
                        && (0..hashes).all(|h| chars.get(i + 1 + h).copied() == Some('#'))
                    {
                        out.push('"');
                        for h in 0..hashes {
                            out.push(chars[i + 1 + h]);
                        }
                        i += 1 + hashes;
                        break;
                    }
                    if chars[i] == '\n' {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                    i += 1;
                }
                while i < chars.len() && ident_continue(chars[i]) {
                    out.push(chars[i]);
                    i += 1;
                }
                continue;
            }
            if hashes >= 1 && chars.get(j).is_some_and(|&d| ident_start(d)) {
                let mut run_start = i;
                while run_start > 0 && ident_continue(chars[run_start - 1]) {
                    run_start -= 1;
                }
                let run: String = chars[run_start..=i].iter().collect();
                if run == "r" {
                    while i < j {
                        out.push(chars[i]);
                        i += 1;
                    }
                    while i < chars.len() && ident_continue(chars[i]) {
                        out.push(chars[i]);
                        i += 1;
                    }
                    continue;
                }
            }
        }
        if c == '/' && next == Some('/') {
            out.push(' ');
            out.push(' ');
            i += 2;
            while i < chars.len() && chars[i] != '\n' {
                out.push(' ');
                i += 1;
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            out.push(' ');
            out.push(' ');
            i += 2;
            let mut depth = 1usize;
            while i < chars.len() && depth > 0 {
                let d = chars[i];
                let dn = chars.get(i + 1).copied();
                if d == '/' && dn == Some('*') {
                    depth += 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    continue;
                }
                if d == '*' && dn == Some('/') {
                    depth -= 1;
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    continue;
                }
                if d == '\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                i += 1;
            }
            continue;
        }
        if c == '"' {
            out.push('"');
            i += 1;
            while i < chars.len() {
                let d = chars[i];
                if d == '\\' {
                    out.push(' ');
                    out.push(' ');
                    i += 2;
                    continue;
                }
                if d == '"' {
                    out.push('"');
                    i += 1;
                    break;
                }
                if d == '\n' {
                    out.push('\n');
                } else {
                    out.push(' ');
                }
                i += 1;
            }
            while i < chars.len() && ident_continue(chars[i]) {
                out.push(chars[i]);
                i += 1;
            }
            continue;
        }
        if c == '\'' {
            let mut j = i + 1;
            let mut closed = false;
            while j < chars.len() && chars[j] != '\n' {
                if chars[j] == '\\' {
                    j += 2;
                    continue;
                }
                if chars[j] == '\'' {
                    closed = true;
                    break;
                }
                j += 1;
            }
            let escape_led = chars.get(i + 1).copied() == Some('\\');
            if closed && (j.saturating_sub(i) == 2 || escape_led) {
                out.push('\'');
                i += 1;
                while i < j {
                    if chars[i] == '\n' {
                        out.push('\n');
                    } else {
                        out.push(' ');
                    }
                    i += 1;
                }
                out.push('\'');
                i += 1;
                while i < chars.len() && ident_continue(chars[i]) {
                    out.push(chars[i]);
                    i += 1;
                }
                continue;
            }
            out.push(c);
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

fn word_indices(haystack: &str, word: &str) -> Vec<usize> {
    let chars: Vec<(usize, char)> = haystack.char_indices().collect();
    let want: Vec<char> = word.chars().collect();
    let mut out = Vec::new();
    if want.is_empty() || chars.len() < want.len() {
        return out;
    }
    for i in 0..=chars.len() - want.len() {
        if (0..want.len()).all(|k| chars[i + k].1 == want[k]) {
            let before_ok = i == 0 || !ident_continue(chars[i - 1].1);
            let after = i + want.len();
            let after_ok = after >= chars.len() || !ident_continue(chars[after].1);
            if before_ok && after_ok {
                out.push(chars[i].0);
            }
        }
    }
    out
}

fn getrandom_word_count(source: &str) -> usize {
    word_indices(&strip_code_for_scan(source), "getrandom").len()
}

fn getrandom_anchors(stripped: &str) -> Vec<String> {
    let mut anchors = vec!["getrandom".to_string(), "secure_random_bytes".to_string()];
    for idx in word_indices(stripped, "getrandom") {
        let stmt_start = stripped[..idx].rfind([';', '{', '}']).map_or(0, |p| p + 1);
        let prefix = &stripped[stmt_start..idx];
        if word_indices(prefix, "use").is_empty() && word_indices(prefix, "extern").is_empty() {
            continue;
        }
        let rest = &stripped[idx + "getrandom".len()..];
        let seg_end = rest.find([';', ',', '}']).unwrap_or(rest.len());
        let seg = &rest[..seg_end];
        if let Some(as_at) = word_indices(seg, "as").into_iter().next() {
            let alias: String = seg[as_at + 2..]
                .chars()
                .skip_while(|c| !ident_start(*c))
                .take_while(|c| ident_continue(*c))
                .collect();
            if !alias.is_empty() && !anchors.contains(&alias) {
                anchors.push(alias);
            }
        } else {
            let flat: String = seg.chars().filter(|c| !c.is_whitespace()).collect();
            if flat == "::fill" && !anchors.iter().any(|a| a == "fill") {
                anchors.push("fill".to_string());
            }
        }
    }
    anchors
}

fn getrandom_offenders(label: &str, source: &str, banned: &[&str]) -> Vec<String> {
    let stripped = strip_code_for_scan(source);
    let mut found: Vec<(usize, usize, String)> = Vec::new();
    for anchor in getrandom_anchors(&stripped) {
        for idx in word_indices(&stripped, &anchor) {
            let end = stripped[idx..]
                .find(';')
                .map_or(stripped.len(), |semi| idx + semi + 1);
            let statement = &stripped[idx..end];
            if banned.iter().any(|b| statement.contains(b)) {
                let line = stripped[..idx].matches('\n').count() + 1;
                let flat: String = statement.split_whitespace().collect::<Vec<_>>().join(" ");
                found.push((idx, end, format!("{label}:{line}: {flat}")));
            }
        }
    }
    found.sort_by_key(|(idx, _, _)| *idx);
    let mut seen_ends = std::collections::BTreeSet::new();
    found
        .into_iter()
        .filter(|(_, end, _)| seen_ends.insert(*end))
        .map(|(_, _, entry)| entry)
        .collect()
}

fn named_file_offenders(banned: &[&str]) -> Vec<String> {
    NAMED_FILES
        .iter()
        .flat_map(|rel| getrandom_offenders(rel, &read_src(rel), banned))
        .collect()
}

#[test]
fn nine_named_files_no_unwrap_on_getrandom() {
    use nntune_api::{
        api_error::ApiError, auth::AuthError, random::CryptoError, session::SessionError,
    };

    let offenders = named_file_offenders(UNWRAP_BAN);
    assert!(
        offenders.is_empty(),
        "randomness failure must propagate, not panic or fall back via \
         unwrap*; offending getrandom statements:\n{}",
        offenders.join("\n")
    );

    let failure = CryptoError::RandomnessUnavailable;
    let outcome = |error: ApiError| (error.status, error.code, error.retryable);
    let unavailable = (503, "service_unavailable", true);
    assert_eq!(outcome(AuthError::from(failure).into()), unavailable);
    assert_eq!(outcome(SessionError::from(failure).into()), unavailable);
    assert_eq!(
        outcome(SessionError::Invalid.into()),
        (401, "unauthorized", false)
    );
}

#[test]
fn crate_wide_no_expect_on_getrandom_including_ledger() {
    let mut files = Vec::new();
    collect_rs_files(&src_dir(), &mut files);
    assert!(
        files
            .iter()
            .any(|p| p.file_name().is_some_and(|n| n == "ledger.rs")),
        "crate-wide scan must cover ledger.rs (no exclusion)"
    );
    let mut offenders = Vec::new();
    for path in files {
        let source = std::fs::read_to_string(&path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        let label = path
            .strip_prefix(src_dir())
            .unwrap_or(&path)
            .display()
            .to_string();
        offenders.extend(getrandom_offenders(&label, &source, EXPECT_BAN));
    }
    assert!(
        offenders.is_empty(),
        "no getrandom statement anywhere in the crate — ledger.rs \
         included, no exclusions — may .expect(..); offending \
         statements:\n{}",
        offenders.join("\n")
    );
}

#[test]
fn crate_still_uses_getrandom() {
    let mut files = Vec::new();
    collect_rs_files(&src_dir(), &mut files);
    let uses = files.iter().any(|path| {
        let source = std::fs::read_to_string(path)
            .unwrap_or_else(|e| panic!("cannot read {}: {e}", path.display()));
        getrandom_word_count(&source) > 0
    });
    assert!(uses, "crate must still draw randomness via getrandom");
}

#[test]
fn scanner_flags_same_line_expect() {
    let src = r#"getrandom::fill(&mut b).expect("secure randomness unavailable");"#;
    let offenders = getrandom_offenders("x.rs", src, EXPECT_BAN);
    assert_eq!(offenders.len(), 1);
    assert!(offenders[0].starts_with("x.rs:1:"), "{offenders:?}");
    for src in [
        "use getrandom as gr;\ngr::fill(&mut b).expect(\"probe\");",
        "use getrandom::fill as f;\nf(&mut b).expect(\"probe\");",
        "use getrandom::fill;\nfill(&mut b).expect(\"probe\");",
        "getrandom /* entropy */ ::fill(&mut b).expect(\"probe\");",
        "getrandom :: fill (&mut b).expect(\"probe\");",
        "::getrandom::fill(&mut b).expect(\"probe\");",
        "getrandom::fill(&mut b).map_err(|_| (\";\", E)).expect(\"probe\");",
    ] {
        assert_eq!(
            getrandom_offenders("x.rs", src, EXPECT_BAN).len(),
            1,
            "must flag: {src}"
        );
    }
}

#[test]
fn scanner_flags_multiline_expect() {
    let src = "getrandom::fill(&mut b)\n    .expect(\"secure randomness unavailable\");";
    assert_eq!(getrandom_offenders("x.rs", src, EXPECT_BAN).len(), 1);
}

#[test]
fn scanner_flags_unwrap_variants() {
    for src in [
        "getrandom::fill(&mut b).unwrap();",
        "getrandom::fill(&mut b).unwrap_or_default();",
        "getrandom::fill(&mut b).unwrap_or_else(|_| ());",
    ] {
        assert_eq!(
            getrandom_offenders("x.rs", src, UNWRAP_BAN).len(),
            1,
            "must flag: {src}"
        );
    }
}
