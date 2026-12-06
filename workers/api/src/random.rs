//! Shared fail-closed secure randomness for the API worker.
//!
//! All request-serving randomness in this crate flows through
//! [`secure_random_bytes`]: one audited `getrandom` call site whose failure
//! propagates as [`CryptoError::RandomnessUnavailable`] (HTTP 503
//! `service_unavailable`, retryable) instead of panicking. Callers map the
//! error into their module error (each of which renders the existing
//! `service_unavailable` shape) with `?` — never `.expect(..)`, never
//! `.unwrap(..)`, never a fallback or reused key.
//!
//! The success path is byte-identical to the previous per-module fills: the
//! same `N` entropy bytes from the same `getrandom` backend, encoded by the
//! caller exactly as before.
//!
//! [`crate::ledger`]'s `new_idempotency_key` also mints through this
//! helper, mapping failure to `LedgerError::RandomnessUnavailable`
//! (HTTP 503 `service_unavailable`).

use crate::api_error::ApiError;

/// Secure-randomness failure. Exactly one variant today: the OS RNG was
/// unavailable while minting request-serving key material. Never a fallback
/// key, never a reused key — the request fails closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    /// `getrandom` failed: HTTP 503 `service_unavailable` (retryable).
    RandomnessUnavailable,
}

impl CryptoError {
    /// Stable registry code for the structured error envelope.
    pub fn code(&self) -> &'static str {
        match self {
            CryptoError::RandomnessUnavailable => "service_unavailable",
        }
    }

    /// HTTP status for the envelope.
    pub fn http_status(&self) -> u16 {
        match self {
            CryptoError::RandomnessUnavailable => 503,
        }
    }
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Sealed public text: matches the `service_unavailable` envelope
        // message, carries no OS or crypto internals.
        match self {
            CryptoError::RandomnessUnavailable => write!(f, "service unavailable"),
        }
    }
}

impl From<CryptoError> for ApiError {
    fn from(_: CryptoError) -> Self {
        // `by_code` seals 5xx messages to fixed public text.
        Self::service_unavailable("service unavailable")
    }
}

/// Fill `N` bytes from the OS CSPRNG, failing closed on unavailability.
///
/// Success is byte-identical to the historical per-module
/// `getrandom::fill(&mut buf)` fills: same backend, same `N` bytes, no
/// transformation. Failure returns [`CryptoError::RandomnessUnavailable`]
/// so the caller fails the request closed with the existing 503
/// `service_unavailable` shape.
pub fn secure_random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| CryptoError::RandomnessUnavailable)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Structural pin: the single audited `getrandom` call site must
    /// propagate failure as `RandomnessUnavailable` — never panic
    /// (`.expect(`/unwrap spellings), never discard the result
    /// (`let _ =` / `.ok()`), which would serve zero-filled key material
    /// as constant tokens, session ids, vault DEK and nonces. OS RNG
    /// failure cannot be induced portably in a unit test, so this source
    /// shape is the regression protection for the fail-closed claim
    /// (complementing the paired `randomness_fail_closed_nine` suite,
    /// which scans the six caller files).
    ///
    /// Only real code satisfies the pin: line comments, block comments
    /// (nesting-aware) and string/char/raw-string contents are stripped
    /// before scanning, so needles carried by comments or strings cannot
    /// fabricate propagation evidence.
    ///
    /// NOTE (paired-suite false-positive avoidance): this module lives
    /// under `src/`, so the crate-wide `EXPECT_BAN` scan sees it. The
    /// scanner below builds its `getrandom` needles at runtime via
    /// concatenation, so this file contributes no additional raw
    /// `getrandom::` occurrences beyond production; synthetic mutant
    /// sources are likewise built with `format!`, keeping their banned
    /// spellings outside any scanned statement window.
    /// Identifier-continue for literal suffixes and raw identifiers
    /// (conservative XID-Continue: non-ASCII in code outside strings and
    /// comments only occurs in identifiers, and `is_alphanumeric` misses
    /// XID-Continue chars like U+203F and U+0301 that rustc eats as suffix).
    fn ident_continue(c: char) -> bool {
        c == '_' || c.is_alphanumeric() || !c.is_ascii()
    }

    /// Identifier-start for raw identifiers (`r#ident`, possibly multi-`#`).
    fn ident_start(c: char) -> bool {
        c == '_' || c.is_alphabetic() || !c.is_ascii()
    }

    /// True when the `r` at `chars[i]` starts a raw-string prefix at a token
    /// boundary (mirrors `rustc_lexer`): the maximal identifier-char run
    /// ending at this `r` must be exactly `r`, `br` or `cr` — a digit-led run
    /// like `1r` is excluded by the exact-run rule — and the char before that
    /// run must not be a quote, so a literal suffix (`"a"r`, `'a'r`) never
    /// counts as a raw prefix. The run walk uses [`ident_continue`] so
    /// XID-Continue suffixes (`"a"e<U+203F>r`) are read as one suffix, not
    /// as a bare `r`. Hash-closed raw suffixes (`r#"a"#r`) and raw
    /// identifiers (`r#r`) are handled by forward token consumption in the
    /// stripper, not by this backward check.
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

    fn strip_code_for_propagation_pin(source: &str) -> String {
        let chars: Vec<char> = source.chars().collect();
        let mut out = String::with_capacity(source.len());
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            let next = chars.get(i + 1).copied();
            // Raw string `r#"..."#` / `r"..."` (and `br`/`cr` forms): `r` +
            // hashes + `"` only at a token boundary, so a literal suffix `r`
            // never blanks a following plain string with raw rules.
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
                    // Blank the raw-string body; preserve newlines.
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
                    // Consume a following literal suffix (`r#"a"#r`) as part of
                    // this literal, so its trailing `r` never re-enters the
                    // raw branch with `#` before it.
                    while i < chars.len() && ident_continue(chars[i]) {
                        out.push(chars[i]);
                        i += 1;
                    }
                    continue;
                }
                // Raw identifier `r#ident` (possibly multi-`#`): consume `r` +
                // hashes + identifier as one token, so the identifier's
                // trailing `r` (as in `r#r`) never re-enters the raw branch.
                // Only bare `r` starts a raw identifier; `br`/`cr` + `#` is an
                // identifier plus `#` and correctly falls through.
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
                // Consume a following literal suffix (`"a"e<U+203F>r`) as part
                // of this literal, so its trailing `r` never re-enters the raw
                // branch.
                while i < chars.len() && ident_continue(chars[i]) {
                    out.push(chars[i]);
                    i += 1;
                }
                continue;
            }
            if c == '\'' {
                // Char literal on one line: blank its body so a `?` inside
                // cannot satisfy the pin. Non-escape bodies are exactly one
                // character (quotes exactly 2 apart); a 2-3 char body is
                // never a valid char, only a lifetime/label quote reaching
                // a later quote (e.g. `break 'a "'...'"` spans exactly 4).
                // Escape-led bodies (`'\..'`) are accepted at any width
                // because lifetimes never contain a backslash. Lifetimes
                // and labels fall through as plain code.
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
                    // Blank via the escape-aware lookahead endpoint `j`:
                    // rescanning for the first `'` would stop at an escaped
                    // quote (`'\''`) and reinterpret the real closer as a new
                    // char start, leaking a following string as code.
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
                    // Consume a following literal suffix as part of this char
                    // literal, mirroring the string branches.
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

    /// Check a production-source slice for fail-closed propagation.
    /// Returns `Ok(())` when every audited call propagates, `Err(reason)`
    /// otherwise. Takes the source as a parameter (mirroring
    /// `getrandom_offenders` in the paired suite) so self-tests can pin
    /// comment/string-carried mutants without touching production.
    ///
    /// The positive check is an EXACT statement match, not a substring
    /// search: any combinator that swallows the mapped error (`.or(..)`,
    /// `.or_else(..)`, `.ok()`, ...) changes the statement text and is
    /// rejected. The banned list below stays for precise diagnostics only.
    fn check_secure_random_propagation(source: &str) -> Result<(), String> {
        // Build needles at runtime so this scanner contributes no raw
        // `getrandom::` text of its own (see module note).
        let gr = "getrandom";
        let fill_needle = format!("{gr}::fill");
        let call_needle = format!("{gr}::");
        let discard_needle = format!("let _ = {gr}");
        let fill_call = format!("{fill_needle}(&mut bytes)");
        let expected = format!("{fill_call}.map_err(|_| CryptoError::RandomnessUnavailable)?;");
        let stripped = strip_code_for_propagation_pin(source);
        let norm = stripped.split_whitespace().collect::<Vec<_>>().join(" ");
        if !norm.contains(&fill_needle) {
            return Err("helper must still draw randomness via getrandom::fill".into());
        }
        if norm.contains(&discard_needle) {
            return Err("getrandom result must be propagated, never discarded with let _ =".into());
        }
        let mut found = false;
        let mut search_from = 0usize;
        while let Some(rel) = norm[search_from..].find(&call_needle) {
            let idx = search_from + rel;
            let end = norm[idx..]
                .find(';')
                .map_or(norm.len(), |semi| idx + semi + 1);
            let stmt = &norm[idx..end];
            for banned in [
                ".expect(",
                ".unwrap(",
                ".unwrap_or(",
                ".unwrap_or_else(",
                ".unwrap_or_default(",
                ".ok()",
            ] {
                if stmt.contains(banned) {
                    return Err(format!(
                        "getrandom statement must propagate, found banned {banned}: {stmt}"
                    ));
                }
            }
            if *stmt != *expected {
                return Err(format!(
                    "getrandom statement must be exactly {expected}: {stmt}"
                ));
            }
            found = true;
            search_from = end;
        }
        if !found {
            return Err("no audited getrandom:: call found".into());
        }
        Ok(())
    }

    #[test]
    fn helper_propagates_randomness_failure() {
        // Slice ONLY the pre-test production source first: the banned
        // needles below appear verbatim in this test's own literals, so
        // searching the whole file would match the test itself.
        let source = include_str!("random.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        check_secure_random_propagation(production)
            .expect("helper must propagate getrandom failure as RandomnessUnavailable");
    }
}
