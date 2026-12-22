use crate::api_error::ApiError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CryptoError {
    RandomnessUnavailable,
}

impl CryptoError {
    pub fn code(&self) -> &'static str {
        match self {
            CryptoError::RandomnessUnavailable => "service_unavailable",
        }
    }

    pub fn http_status(&self) -> u16 {
        match self {
            CryptoError::RandomnessUnavailable => 503,
        }
    }
}

impl std::fmt::Display for CryptoError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CryptoError::RandomnessUnavailable => write!(f, "service unavailable"),
        }
    }
}

impl From<CryptoError> for ApiError {
    fn from(_: CryptoError) -> Self {
        Self::service_unavailable("service unavailable")
    }
}

pub fn secure_random_bytes<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes).map_err(|_| CryptoError::RandomnessUnavailable)?;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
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

    fn strip_code_for_propagation_pin(source: &str) -> String {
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

    fn check_secure_random_propagation(source: &str) -> Result<(), String> {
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
        let source = include_str!("random.rs");
        let production = source
            .split_once("#[cfg(test)]")
            .expect("test module must exist")
            .0;
        check_secure_random_propagation(production)
            .expect("helper must propagate getrandom failure as RandomnessUnavailable");
    }
}
