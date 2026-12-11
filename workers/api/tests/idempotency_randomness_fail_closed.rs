use std::collections::HashSet;

use nntune_api::api_error::ApiError;
use nntune_api::b64;
use nntune_api::ledger::{new_idempotency_key, prepare_ledger_row, LedgerError};

const LEDGER_SRC: &str = include_str!("../src/ledger.rs");

trait MintOutcome {
    fn into_key_result(self) -> Result<String, LedgerError>;
    fn is_fallible(&self) -> bool;
}

impl MintOutcome for String {
    fn into_key_result(self) -> Result<String, LedgerError> {
        Ok(self)
    }
    fn is_fallible(&self) -> bool {
        false
    }
}

impl MintOutcome for Result<String, LedgerError> {
    fn into_key_result(self) -> Result<String, LedgerError> {
        self
    }
    fn is_fallible(&self) -> bool {
        true
    }
}

fn minted_key() -> String {
    new_idempotency_key()
        .into_key_result()
        .expect("minting with a working OS RNG must succeed")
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

fn normalized(source: &str) -> String {
    source.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn mint_body() -> String {
    let start = LEDGER_SRC
        .find("pub fn new_idempotency_key")
        .expect("ledger.rs must define pub fn new_idempotency_key");
    let rest = &LEDGER_SRC[start..];
    let end = rest
        .find("\n}\n")
        .expect("new_idempotency_key must end with a closing brace at column zero");
    normalized(&rest[..end])
}

#[test]
fn mint_is_fallible_and_returns_typed_ledger_error() {
    let outcome = new_idempotency_key();
    assert!(
        outcome.is_fallible(),
        "new_idempotency_key must return Result<String, LedgerError> so a \
         randomness failure is a typed error, not a panic"
    );
    assert!(
        outcome.into_key_result().is_ok(),
        "the success path must still mint a key"
    );
    assert!(
        normalized(LEDGER_SRC)
            .contains("pub fn new_idempotency_key() -> Result<String, LedgerError>"),
        "signature must be exactly \
         `pub fn new_idempotency_key() -> Result<String, LedgerError>`"
    );
}

#[test]
fn ledger_source_has_no_expect_on_secure_randomness() {
    assert!(
        !LEDGER_SRC.contains(".expect(\"secure randomness unavailable\")"),
        "no production path in ledger.rs may panic when secure randomness \
         is unavailable; propagate a typed error instead"
    );
}

#[test]
fn randomness_failure_propagates_instead_of_panicking_or_falling_back() {
    let body = mint_body();
    assert!(
        body.contains(
            "crate::random::secure_random_bytes::<16>() \
             .map_err(|_| LedgerError::RandomnessUnavailable)?;"
        ),
        "entropy must come from the shared helper and its failure must \
         propagate as LedgerError::RandomnessUnavailable via \
         map_err(...)?, body was: {body}"
    );
    assert!(
        !body.contains("[0u8;"),
        "the helper owns the entropy buffer: no local zero buffer may be \
         encoded on any path, body was: {body}"
    );
    assert!(
        body.contains("Ok(crate::b64::encode(&bytes))"),
        "success path must stay byte-identical: Ok(crate::b64::encode(&bytes)), \
         body was: {body}"
    );
    assert_eq!(
        body.matches("Ok(").count(),
        1,
        "exactly one Ok( in the mint body: any fallback Ok( means a key was \
         minted without entropy, body was: {body}"
    );
    assert_eq!(
        body.matches("secure_random_bytes").count(),
        1,
        "the mint must draw entropy exactly once, body was: {body}"
    );
    assert_eq!(
        getrandom_word_count(&body),
        0,
        "the mint must not bypass the shared helper with a direct fill \
         under any spelling, body was: {body}"
    );
    assert_eq!(
        getrandom_word_count(LEDGER_SRC),
        0,
        "ledger.rs must contain no getrandom token under any spelling \
         (sole fill is the shared helper in random.rs)"
    );
    for src in [
        "use getrandom as gr;\ngr::fill(&mut b).expect(\"probe\");",
        "getrandom /* entropy */ ::fill(&mut b).expect(\"probe\");",
        "::getrandom::fill(&mut b).expect(\"probe\");",
        "getrandom :: fill (&mut b).expect(\"probe\");",
    ] {
        assert!(getrandom_word_count(src) > 0, "must count: {src}");
    }
    for src in [
        "// getrandom::fill(&mut b).expect(\"gone\");",
        "/* getrandom::fill(&mut b).expect(\"gone\"); */",
        "let s = \"getrandom::fill(&mut b)\";",
        "let my_getrandom_x = 1;",
    ] {
        assert_eq!(getrandom_word_count(src), 0, "must ignore: {src}");
    }
    for banned in [
        ".expect(",
        ".unwrap(",
        ".unwrap_or",
        "panic!",
        "todo!",
        "unimplemented!",
        "OnceLock",
        "static ",
    ] {
        assert!(
            !body.contains(banned),
            "mint body must never panic or fall back: found `{banned}` in: {body}"
        );
    }
}

#[test]
fn randomness_unavailable_is_a_distinct_503_typed_error() {
    let source = normalized(LEDGER_SRC);
    assert!(
        source.contains("RandomnessUnavailable,"),
        "LedgerError must declare a dedicated RandomnessUnavailable variant"
    );
    assert!(
        source.contains("LedgerError::RandomnessUnavailable => 503,"),
        "RandomnessUnavailable must map to HTTP 503 in http_status() so \
         callers can emit the existing service_unavailable shape"
    );
    assert!(
        source.contains(
            "LedgerError::RandomnessUnavailable => write!(f, \"secure randomness unavailable\")"
        ),
        "Display must give the typed error a generic, input-free name"
    );
    assert!(
        source.matches("RandomnessUnavailable").count() >= 4,
        "the variant must appear in the enum, http_status, Display, and the \
         map_err propagation (found {})",
        source.matches("RandomnessUnavailable").count()
    );
    assert!(
        source.contains("LedgerError::Invalid => 422,"),
        "Invalid must stay the 422 variant"
    );
}

#[test]
fn minted_keys_keep_the_existing_22_char_base64url_shape() {
    let key = minted_key();
    assert_eq!(key.len(), 22, "128-bit key must stay 22 base64url chars");
    assert!(
        key.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'),
        "key must stay in the unpadded base64url alphabet: {key}"
    );
    let raw = b64::decode(&key).expect("minted key must decode as base64url");
    assert_eq!(raw.len(), 16, "minted key must still carry 128 bits");
    assert_ne!(
        key, "AAAAAAAAAAAAAAAAAAAAAA",
        "the all-zero encoding must never be minted: entropy must be drawn \
         and its failure must not degrade to a zero key"
    );
    assert!(
        raw.iter().any(|&b| b != 0),
        "minted key bytes must not be zero"
    );
    let row = prepare_ledger_row("user-alice", "track-1", &key, 48_000, 1, 1_767_225_600)
        .expect("a fresh minted key must prepare a ledger row");
    assert_eq!(row.idempotency_key, key);
}

#[test]
fn minted_keys_are_fresh_never_reused() {
    let keys: HashSet<String> = (0..128).map(|_| minted_key()).collect();
    assert_eq!(
        keys.len(),
        128,
        "every mint must be a fresh key: no caching, no reuse"
    );
}

#[test]
fn existing_service_unavailable_shape_is_the_503_caller_mapping() {
    let err = ApiError::service_unavailable("secure randomness unavailable");
    assert_eq!(err.status, 503);
    assert_eq!(err.code, "service_unavailable");
    assert!(err.retryable, "503 service_unavailable must stay retryable");
    assert_eq!(
        err.body_json(),
        r#"{"code":"service_unavailable","message":"service unavailable","retryable":true}"#,
        "the 503 wire shape must stay byte-identical"
    );
}
