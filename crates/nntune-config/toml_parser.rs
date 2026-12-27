use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TomlValue {
    String(String),
    Integer(i64),
    Float(u64),
    Bool(bool),
    DateTime(String),
    Array(Vec<TomlValue>),
    Table(BTreeMap<String, TomlValue>),
}

impl TomlValue {
    pub fn as_table(&self) -> Option<&BTreeMap<String, TomlValue>> {
        match self {
            Self::Table(map) => Some(map),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[TomlValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum PathSeg {
    Key(String),
    Index(usize),
}

pub fn parse_toml(input: &str) -> Result<BTreeMap<String, TomlValue>, String> {
    let src = input.strip_prefix('\u{FEFF}').unwrap_or(input);
    let mut parser = Parser::new(src);
    parser.parse_document()
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    root: BTreeMap<String, TomlValue>,
    current_table: Vec<PathSeg>,
    explicit_tables: BTreeSet<Vec<PathSeg>>,
    closed_tables: BTreeSet<Vec<PathSeg>>,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            root: BTreeMap::new(),
            current_table: Vec::new(),
            explicit_tables: BTreeSet::new(),
            closed_tables: BTreeSet::new(),
        }
    }

    fn err(&self, msg: impl Into<String>) -> String {
        let (line, col) = self.line_col();
        format!("TOML parse error at {line}:{col}: {}", msg.into())
    }

    fn line_col(&self) -> (usize, usize) {
        let prefix = &self.src[..self.pos.min(self.src.len())];
        let mut line = 1usize;
        let mut col = 1usize;
        for ch in prefix.chars() {
            if ch == '\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_n(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn starts_with(&self, needle: &str) -> bool {
        self.rest().starts_with(needle)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t')) {
            self.pos += 1;
        }
    }

    fn skip_ws_and_comments_multiline(&mut self) {
        loop {
            match self.peek() {
                Some(b' ' | b'\t' | b'\n' | b'\r') => self.pos += 1,
                Some(b'#') => self.skip_comment(),
                _ => break,
            }
        }
    }

    fn skip_comment(&mut self) {
        while let Some(b) = self.peek() {
            if b == b'\n' || b == b'\r' {
                break;
            }
            self.pos += 1;
        }
    }

    fn expect_line_end_or_eof(&mut self) -> Result<(), String> {
        self.skip_ws();
        if self.peek() == Some(b'#') {
            self.skip_comment();
        }
        match self.peek() {
            None => Ok(()),
            Some(b'\n') => {
                self.pos += 1;
                Ok(())
            }
            Some(b'\r') if self.peek_n(1) == Some(b'\n') => {
                self.pos += 2;
                Ok(())
            }
            Some(other) => Err(self.err(format!(
                "expected newline or EOF, found {:?}",
                other as char
            ))),
        }
    }

    fn parse_document(&mut self) -> Result<BTreeMap<String, TomlValue>, String> {
        loop {
            self.skip_ws_and_comments_multiline();
            let Some(b) = self.peek() else {
                break;
            };
            if b == b'[' {
                if self.peek_n(1) == Some(b'[') {
                    self.parse_array_table_header()?;
                } else {
                    self.parse_table_header()?;
                }
            } else {
                let keys = self.parse_key_path()?;
                self.skip_ws();
                if self.peek() != Some(b'=') {
                    return Err(self.err("expected `=` after key"));
                }
                self.pos += 1;
                self.skip_ws();
                let value = self.parse_value()?;
                self.expect_line_end_or_eof()?;
                let base = self.current_table.clone();
                self.insert_key_value(&base, &keys, value, false)?;
            }
        }
        Ok(std::mem::take(&mut self.root))
    }

    fn parse_table_header(&mut self) -> Result<(), String> {
        self.pos += 1;
        self.skip_ws();
        let keys = self.parse_key_path()?;
        self.skip_ws();
        if self.peek() != Some(b']') {
            return Err(self.err("expected `]` to close table header"));
        }
        self.pos += 1;
        self.expect_line_end_or_eof()?;

        let resolved = self.open_standard_table(&keys)?;
        self.current_table = resolved;
        Ok(())
    }

    fn parse_array_table_header(&mut self) -> Result<(), String> {
        self.pos += 2;
        self.skip_ws();
        let keys = self.parse_key_path()?;
        self.skip_ws();
        if !self.starts_with("]]") {
            return Err(self.err("expected `]]` to close array-of-tables header"));
        }
        self.pos += 2;
        self.expect_line_end_or_eof()?;

        let resolved = self.open_array_table(&keys)?;
        self.current_table = resolved;
        Ok(())
    }

    fn open_standard_table(&mut self, keys: &[String]) -> Result<Vec<PathSeg>, String> {
        let mut path = Vec::with_capacity(keys.len());
        let mut cursor: &mut BTreeMap<String, TomlValue> = &mut self.root;
        let last_idx = keys.len().saturating_sub(1);
        for (idx, key) in keys.iter().enumerate() {
            path.push(PathSeg::Key(key.clone()));
            if self.closed_tables.contains(&path) {
                return Err(self.err(format!("cannot reopen closed table `{key}`")));
            }
            if idx < last_idx {
                let entry = cursor
                    .entry(key.clone())
                    .or_insert_with(|| TomlValue::Table(BTreeMap::new()));
                match entry {
                    TomlValue::Table(map) => cursor = map,
                    TomlValue::Array(items) => {
                        let Some(last_pos) = items.len().checked_sub(1) else {
                            return Err(self.err(format!("empty array table `{key}`")));
                        };
                        let Some(TomlValue::Table(map)) = items.get_mut(last_pos) else {
                            return Err(
                                self.err(format!("cannot traverse non-table array `{key}`"))
                            );
                        };
                        path.push(PathSeg::Index(last_pos));
                        cursor = map;
                    }
                    _ => {
                        return Err(self.err(format!("key `{key}` is not a table")));
                    }
                }
            } else {
                if self.explicit_tables.contains(&path) {
                    return Err(self.err(format!("duplicate table header `{}`", keys.join("."))));
                }
                match cursor.get_mut(key) {
                    Some(TomlValue::Table(_)) => {}
                    Some(_) => {
                        return Err(self.err(format!(
                            "cannot redefine non-table `{}` as table",
                            keys.join(".")
                        )));
                    }
                    None => {
                        cursor.insert(key.clone(), TomlValue::Table(BTreeMap::new()));
                    }
                }
                self.explicit_tables.insert(path.clone());
            }
        }
        Ok(path)
    }

    fn open_array_table(&mut self, keys: &[String]) -> Result<Vec<PathSeg>, String> {
        let mut path = Vec::with_capacity(keys.len() + 1);
        let mut cursor: &mut BTreeMap<String, TomlValue> = &mut self.root;
        let last_idx = keys.len().saturating_sub(1);
        for (idx, key) in keys.iter().enumerate() {
            path.push(PathSeg::Key(key.clone()));
            if self.closed_tables.contains(&path) {
                return Err(self.err(format!("cannot extend closed table `{key}`")));
            }
            if idx < last_idx {
                let entry = cursor
                    .entry(key.clone())
                    .or_insert_with(|| TomlValue::Table(BTreeMap::new()));
                match entry {
                    TomlValue::Table(map) => cursor = map,
                    TomlValue::Array(items) => {
                        let Some(last_pos) = items.len().checked_sub(1) else {
                            return Err(self.err(format!("empty array table `{key}`")));
                        };
                        let Some(TomlValue::Table(map)) = items.get_mut(last_pos) else {
                            return Err(
                                self.err(format!("cannot traverse non-table array `{key}`"))
                            );
                        };
                        path.push(PathSeg::Index(last_pos));
                        cursor = map;
                    }
                    _ => {
                        return Err(self.err(format!("key `{key}` is not a table")));
                    }
                }
            } else {
                if self.explicit_tables.contains(&path) {
                    return Err(self.err(format!(
                        "cannot redefine table `{}` as array of tables",
                        keys.join(".")
                    )));
                }
                let entry = cursor
                    .entry(key.clone())
                    .or_insert_with(|| TomlValue::Array(Vec::new()));
                let TomlValue::Array(items) = entry else {
                    return Err(self.err(format!(
                        "key `{}` is already defined as a non-array",
                        keys.join(".")
                    )));
                };
                let new_idx = items.len();
                items.push(TomlValue::Table(BTreeMap::new()));
                path.push(PathSeg::Index(new_idx));
                self.explicit_tables.insert(path.clone());
            }
        }
        Ok(path)
    }

    fn insert_key_value(
        &mut self,
        base: &[PathSeg],
        keys: &[String],
        value: TomlValue,
        from_inline: bool,
    ) -> Result<(), String> {
        let mut full_path = base.to_vec();
        let Some(mut cursor) = table_at_path_mut(&mut self.root, base) else {
            return Err(self.err("internal error: active table path missing"));
        };
        let last_idx = keys.len().saturating_sub(1);
        for (idx, key) in keys.iter().enumerate() {
            full_path.push(PathSeg::Key(key.clone()));
            if self.closed_tables.contains(&full_path) {
                return Err(self.err(format!("cannot modify closed inline table `{key}`")));
            }
            if idx < last_idx {
                let entry = cursor
                    .entry(key.clone())
                    .or_insert_with(|| TomlValue::Table(BTreeMap::new()));
                let TomlValue::Table(map) = entry else {
                    return Err(self.err(format!("key `{key}` is not a table")));
                };
                cursor = map;
            } else {
                if cursor.contains_key(key) {
                    return Err(self.err(format!("duplicate key `{}`", keys.join("."))));
                }
                let is_inline_table = matches!(value, TomlValue::Table(_));
                cursor.insert(key.clone(), value);
                if is_inline_table || from_inline {
                    self.closed_tables.insert(full_path);
                }
                return Ok(());
            }
        }
        Err(self.err("empty key path"))
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, String> {
        let mut keys = Vec::new();
        loop {
            self.skip_ws();
            keys.push(self.parse_simple_key()?);
            self.skip_ws();
            if self.peek() == Some(b'.') {
                self.pos += 1;
            } else {
                break;
            }
        }
        Ok(keys)
    }

    fn parse_simple_key(&mut self) -> Result<String, String> {
        match self.peek() {
            Some(b'"') => self.parse_basic_string(),
            Some(b'\'') => self.parse_literal_string(),
            Some(b) if is_bare_key_byte(b) => {
                let start = self.pos;
                while self.peek().is_some_and(is_bare_key_byte) {
                    self.pos += 1;
                }
                Ok(self.src[start..self.pos].to_string())
            }
            Some(other) => Err(self.err(format!("unexpected key token {:?}", other as char))),
            None => Err(self.err("unexpected EOF while parsing key")),
        }
    }

    fn parse_value(&mut self) -> Result<TomlValue, String> {
        match self.peek() {
            Some(b'"') => {
                if self.starts_with("\"\"\"") {
                    self.parse_multiline_basic_string().map(TomlValue::String)
                } else {
                    self.parse_basic_string().map(TomlValue::String)
                }
            }
            Some(b'\'') => {
                if self.starts_with("'''") {
                    self.parse_multiline_literal_string().map(TomlValue::String)
                } else {
                    self.parse_literal_string().map(TomlValue::String)
                }
            }
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_inline_table(),
            Some(_) => self.parse_scalar(),
            None => Err(self.err("unexpected EOF while parsing value")),
        }
    }

    fn parse_basic_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'"') {
            return Err(self.err("expected `\"`"));
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(ch) = self.rest().chars().next() else {
                return Err(self.err("unterminated basic string"));
            };
            match ch {
                '"' => {
                    self.pos += 1;
                    return Ok(out);
                }
                '\n' | '\r' => return Err(self.err("newline inside single-line basic string")),
                '\\' => {
                    self.pos += 1;
                    out.push(self.parse_escape()?);
                }
                c => {
                    self.pos += c.len_utf8();
                    out.push(c);
                }
            }
        }
    }

    fn parse_multiline_basic_string(&mut self) -> Result<String, String> {
        self.pos += 3;
        if self.peek() == Some(b'\n') {
            self.pos += 1;
        } else if self.peek() == Some(b'\r') && self.peek_n(1) == Some(b'\n') {
            self.pos += 2;
        }
        let mut out = String::new();
        loop {
            if self.starts_with("\"\"\"") {
                let mut quotes = 0usize;
                while self.peek_n(quotes) == Some(b'"') {
                    quotes += 1;
                }
                if quotes > 5 {
                    return Err(self.err("too many quotes in multiline basic string"));
                }
                for _ in 0..(quotes - 3) {
                    out.push('"');
                }
                self.pos += quotes;
                return Ok(out);
            }
            let Some(ch) = self.rest().chars().next() else {
                return Err(self.err("unterminated multiline basic string"));
            };
            if ch == '\\' {
                self.pos += 1;
                let save = self.pos;
                self.skip_ws();
                if self.peek() == Some(b'\n')
                    || (self.peek() == Some(b'\r') && self.peek_n(1) == Some(b'\n'))
                {
                    while matches!(self.peek(), Some(b' ' | b'\t' | b'\n' | b'\r')) {
                        self.pos += 1;
                    }
                } else {
                    self.pos = save;
                    out.push(self.parse_escape()?);
                }
            } else {
                self.pos += ch.len_utf8();
                out.push(ch);
            }
        }
    }

    fn parse_escape(&mut self) -> Result<char, String> {
        let Some(b) = self.peek() else {
            return Err(self.err("unexpected EOF in escape sequence"));
        };
        self.pos += 1;
        match b {
            b'"' => Ok('"'),
            b'\\' => Ok('\\'),
            b'b' => Ok('\u{0008}'),
            b'e' => Ok('\u{001B}'),
            b'f' => Ok('\u{000C}'),
            b'n' => Ok('\n'),
            b'r' => Ok('\r'),
            b't' => Ok('\t'),
            b'x' => self.parse_unicode_escape(2),
            b'u' => self.parse_unicode_escape(4),
            b'U' => self.parse_unicode_escape(8),
            other => Err(self.err(format!("invalid escape `\\{}`", other as char))),
        }
    }

    fn parse_unicode_escape(&mut self, len: usize) -> Result<char, String> {
        let end = self
            .pos
            .checked_add(len)
            .ok_or_else(|| self.err("escape offset overflow"))?;
        let slice = self
            .src
            .get(self.pos..end)
            .ok_or_else(|| self.err("truncated unicode escape"))?;
        if !slice.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(self.err(format!("invalid unicode escape `{slice}`")));
        }
        self.pos = end;
        let code = u32::from_str_radix(slice, 16)
            .map_err(|_| self.err(format!("invalid unicode escape `{slice}`")))?;
        char::from_u32(code).ok_or_else(|| self.err(format!("invalid scalar value U+{code:X}")))
    }

    fn parse_literal_string(&mut self) -> Result<String, String> {
        if self.peek() != Some(b'\'') {
            return Err(self.err("expected `'`"));
        }
        self.pos += 1;
        let start = self.pos;
        loop {
            match self.peek() {
                Some(b'\'') => {
                    let s = self.src[start..self.pos].to_string();
                    self.pos += 1;
                    return Ok(s);
                }
                Some(b'\n' | b'\r') => {
                    return Err(self.err("newline inside single-line literal string"));
                }
                Some(_) => {
                    let ch = self
                        .rest()
                        .chars()
                        .next()
                        .ok_or_else(|| self.err("unterminated literal string"))?;
                    self.pos += ch.len_utf8();
                }
                None => return Err(self.err("unterminated literal string")),
            }
        }
    }

    fn parse_multiline_literal_string(&mut self) -> Result<String, String> {
        self.pos += 3;
        if self.peek() == Some(b'\n') {
            self.pos += 1;
        } else if self.peek() == Some(b'\r') && self.peek_n(1) == Some(b'\n') {
            self.pos += 2;
        }
        let mut out = String::new();
        loop {
            if self.starts_with("'''") {
                let mut quotes = 0usize;
                while self.peek_n(quotes) == Some(b'\'') {
                    quotes += 1;
                }
                if quotes > 5 {
                    return Err(self.err("too many quotes in multiline literal string"));
                }
                for _ in 0..(quotes - 3) {
                    out.push('\'');
                }
                self.pos += quotes;
                return Ok(out);
            }
            let Some(ch) = self.rest().chars().next() else {
                return Err(self.err("unterminated multiline literal string"));
            };
            self.pos += ch.len_utf8();
            out.push(ch);
        }
    }

    fn parse_array(&mut self) -> Result<TomlValue, String> {
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws_and_comments_multiline();
            if self.peek() == Some(b']') {
                self.pos += 1;
                return Ok(TomlValue::Array(items));
            }
            items.push(self.parse_value()?);
            self.skip_ws_and_comments_multiline();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(TomlValue::Array(items));
                }
                Some(other) => {
                    return Err(self.err(format!(
                        "expected `,` or `]` in array, found {:?}",
                        other as char
                    )));
                }
                None => return Err(self.err("unterminated array")),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<TomlValue, String> {
        self.pos += 1;
        let mut map = BTreeMap::new();
        let mut closed = BTreeSet::new();
        loop {
            self.skip_ws_and_comments_multiline();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                return Ok(TomlValue::Table(map));
            }
            let keys = self.parse_key_path()?;
            self.skip_ws_and_comments_multiline();
            if self.peek() != Some(b'=') {
                return Err(self.err("expected `=` in inline table"));
            }
            self.pos += 1;
            self.skip_ws_and_comments_multiline();
            let value = self.parse_value()?;
            insert_inline_key_value(&mut map, &mut closed, &keys, value)
                .map_err(|msg| self.err(msg))?;
            self.skip_ws_and_comments_multiline();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(TomlValue::Table(map));
                }
                Some(other) => {
                    return Err(self.err(format!(
                        "expected `,` or `}}` in inline table, found {:?}",
                        other as char
                    )));
                }
                None => return Err(self.err("unterminated inline table")),
            }
        }
    }

    fn parse_scalar(&mut self) -> Result<TomlValue, String> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if matches!(b, b',' | b']' | b'}' | b'#' | b'\n' | b'\r' | b'\t') {
                break;
            }
            if b == b' ' {
                // TOML allows a single space between date and time (YYYY-MM-DD HH:MM:SS).
                let so_far = &self.src[start..self.pos];
                if so_far.len() == 10
                    && so_far.as_bytes()[4] == b'-'
                    && so_far.as_bytes()[7] == b'-'
                    && self.peek_n(1).is_some_and(|n| n.is_ascii_digit())
                {
                    self.pos += 1;
                    continue;
                }
                break;
            }
            self.pos += 1;
        }
        let token = &self.src[start..self.pos];
        if token.is_empty() {
            return Err(self.err("expected value"));
        }
        if token == "true" {
            return Ok(TomlValue::Bool(true));
        }
        if token == "false" {
            return Ok(TomlValue::Bool(false));
        }
        if is_datetime_token(token) {
            return Ok(TomlValue::DateTime(token.to_string()));
        }
        if let Some(int_val) = parse_toml_int(token) {
            return Ok(TomlValue::Integer(int_val));
        }
        if let Some(float_bits) = parse_toml_float(token) {
            return Ok(TomlValue::Float(float_bits));
        }
        Err(self.err(format!("invalid value `{token}`")))
    }
}

fn table_at_path_mut<'a>(
    root: &'a mut BTreeMap<String, TomlValue>,
    path: &[PathSeg],
) -> Option<&'a mut BTreeMap<String, TomlValue>> {
    let mut cursor = root;
    let mut idx = 0;
    while idx < path.len() {
        let PathSeg::Key(key) = &path[idx] else {
            return None;
        };
        let next = cursor.get_mut(key)?;
        match next {
            TomlValue::Table(map) => {
                cursor = map;
                idx += 1;
            }
            TomlValue::Array(items) => {
                let PathSeg::Index(elem_idx) = path.get(idx + 1)? else {
                    return None;
                };
                let TomlValue::Table(map) = items.get_mut(*elem_idx)? else {
                    return None;
                };
                cursor = map;
                idx += 2;
            }
            _ => return None,
        }
    }
    Some(cursor)
}

fn insert_inline_key_value(
    root: &mut BTreeMap<String, TomlValue>,
    closed: &mut BTreeSet<Vec<String>>,
    keys: &[String],
    value: TomlValue,
) -> Result<(), String> {
    let mut path = Vec::with_capacity(keys.len());
    let mut cursor = root;
    let last_idx = keys.len().saturating_sub(1);
    for (idx, key) in keys.iter().enumerate() {
        path.push(key.clone());
        if closed.contains(&path) {
            return Err(format!("cannot modify closed inline table `{key}`"));
        }
        if idx < last_idx {
            let entry = cursor
                .entry(key.clone())
                .or_insert_with(|| TomlValue::Table(BTreeMap::new()));
            let TomlValue::Table(map) = entry else {
                return Err(format!("key `{key}` is not a table"));
            };
            cursor = map;
        } else {
            if cursor.contains_key(key) {
                return Err(format!(
                    "duplicate key `{}` in inline table",
                    keys.join(".")
                ));
            }
            if matches!(value, TomlValue::Table(_)) {
                closed.insert(path);
            }
            cursor.insert(key.clone(), value);
            return Ok(());
        }
    }
    Err("empty key path in inline table".to_string())
}

fn is_bare_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn is_datetime_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    (bytes.len() >= 10
        && bytes[0..4].iter().all(u8::is_ascii_digit)
        && bytes[4] == b'-'
        && bytes[5..7].iter().all(u8::is_ascii_digit)
        && bytes[7] == b'-'
        && bytes[8..10].iter().all(u8::is_ascii_digit))
        || (bytes.len() >= 5
            && bytes[0..2].iter().all(u8::is_ascii_digit)
            && bytes[2] == b':'
            && bytes[3..5].iter().all(u8::is_ascii_digit))
}

fn strip_underscores(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.starts_with('_') || raw.ends_with('_') || raw.contains("__") {
        return None;
    }
    Some(raw.replace('_', ""))
}

fn parse_toml_int(token: &str) -> Option<i64> {
    if let Some(hex) = token.strip_prefix("0x") {
        let clean = strip_underscores(hex)?;
        return i64::from_str_radix(&clean, 16).ok();
    }
    if let Some(oct) = token.strip_prefix("0o") {
        let clean = strip_underscores(oct)?;
        return i64::from_str_radix(&clean, 8).ok();
    }
    if let Some(bin) = token.strip_prefix("0b") {
        let clean = strip_underscores(bin)?;
        return i64::from_str_radix(&clean, 2).ok();
    }
    let (sign, digits) = if let Some(rest) = token.strip_prefix('+') {
        ("+", rest)
    } else if let Some(rest) = token.strip_prefix('-') {
        ("-", rest)
    } else {
        ("", token)
    };
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit() || b == b'_') {
        return None;
    }
    let clean = strip_underscores(digits)?;
    if clean.len() > 1 && clean.starts_with('0') {
        return None;
    }
    format!("{sign}{clean}").parse::<i64>().ok()
}

fn parse_toml_float(token: &str) -> Option<u64> {
    match token {
        "inf" | "+inf" => return Some(f64::INFINITY.to_bits()),
        "-inf" => return Some(f64::NEG_INFINITY.to_bits()),
        "nan" | "+nan" | "-nan" => return Some(f64::NAN.to_bits()),
        _ => {}
    }
    if !token.contains('.') && !token.contains('e') && !token.contains('E') {
        return None;
    }
    let clean = token.replace('_', "");
    let parsed = clean.parse::<f64>().ok()?;
    if parsed.is_nan() {
        Some(f64::NAN.to_bits())
    } else {
        Some(parsed.to_bits())
    }
}
