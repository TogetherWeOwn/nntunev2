#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Table {
    Artist,
    ReleaseGroup,
    Release,
    Recording,
    Track,
    Url,
    ArtistUrl,
    RecordingUrl,
    RecordingMusicVideo,
    RecordingIsrc,
    RecordingArtist,
    RecordingRedirect,
    ArtistRedirect,
}

impl Table {
    pub fn parse(raw: &str) -> Option<Table> {
        match raw {
            "artist" => Some(Table::Artist),
            "release_group" => Some(Table::ReleaseGroup),
            "release" => Some(Table::Release),
            "recording" => Some(Table::Recording),
            "track" => Some(Table::Track),
            "url" => Some(Table::Url),
            "artist_url" => Some(Table::ArtistUrl),
            "recording_url" => Some(Table::RecordingUrl),
            "recording_music_video" => Some(Table::RecordingMusicVideo),
            "recording_isrc" => Some(Table::RecordingIsrc),
            "recording_artist" => Some(Table::RecordingArtist),
            "recording_redirect" => Some(Table::RecordingRedirect),
            "artist_redirect" => Some(Table::ArtistRedirect),
            _ => None,
        }
    }

    pub fn fields(self) -> usize {
        match self {
            Table::Artist => 6,
            Table::ReleaseGroup => 5,
            Table::Release => 8,
            Table::Recording => 6,
            Table::Track => 6,
            Table::Url => 3,
            Table::ArtistUrl => 4,
            Table::RecordingUrl => 5,
            Table::RecordingMusicVideo => 3,
            Table::RecordingIsrc => 3,
            Table::RecordingArtist => 4,
            Table::RecordingRedirect | Table::ArtistRedirect => 3,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Table::Artist => "artist",
            Table::ReleaseGroup => "release_group",
            Table::Release => "release",
            Table::Recording => "recording",
            Table::Track => "track",
            Table::Url => "url",
            Table::ArtistUrl => "artist_url",
            Table::RecordingUrl => "recording_url",
            Table::RecordingMusicVideo => "recording_music_video",
            Table::RecordingIsrc => "recording_isrc",
            Table::RecordingArtist => "recording_artist",
            Table::RecordingRedirect => "recording_redirect",
            Table::ArtistRedirect => "artist_redirect",
        }
    }
}

/// Machine-readable poison reasons. Lowercase snake_case, no tabs: they are
/// copied verbatim into the dead-letter table.
pub mod reason {
    pub const COLUMN_COUNT: &str = "column_count";
    pub const EMPTY_LINE: &str = "empty_line";
    pub const BAD_UUID: &str = "bad_uuid";
    pub const BAD_INT: &str = "bad_int";
    pub const BAD_TIMESTAMP: &str = "bad_timestamp";
    pub const BAD_ESCAPE: &str = "bad_escape";
    pub const NULL_IN_NOT_NULL: &str = "null_in_not_null";
    pub const BAD_COUNTRY: &str = "bad_country";
    pub const NEGATIVE_DURATION: &str = "negative_duration";
    pub const NEGATIVE_POSITION: &str = "negative_position";
    pub const BAD_ISRC: &str = "bad_isrc";
    pub const BAD_BOOL: &str = "bad_bool";
    pub const INVALID_ENCODING: &str = "invalid_encoding";
    pub const BAD_LINE_NUMBER: &str = "bad_line_number";
    pub const BAD_VIDEO_PAIR: &str = "bad_video_pair";
}

pub fn validate_line(table: Table, line_no: u64, raw: &str) -> Result<String, (&'static str, u64)> {
    let err = |why: &'static str| Err((why, line_no));
    if raw.is_empty() {
        return err(reason::EMPTY_LINE);
    }
    let fields: Vec<&str> = raw.splitn(table.fields() + 1, '\t').collect();
    if fields.len() != table.fields() {
        return err(reason::COLUMN_COUNT);
    }
    let mut out: Vec<String> = Vec::with_capacity(fields.len());
    let spec: &[(FieldKind, bool)] = match table {
        Table::Artist => &[
            (FieldKind::Uuid, true),
            (FieldKind::Text, true),
            (FieldKind::Text, true),
            (FieldKind::Text, false),
            (FieldKind::Country, false),
            (FieldKind::Timestamp, true),
        ],
        Table::ReleaseGroup => &[
            (FieldKind::Uuid, true),
            (FieldKind::Text, true),
            (FieldKind::Uuid, false),
            (FieldKind::Text, false),
            (FieldKind::Timestamp, true),
        ],
        Table::Release => &[
            (FieldKind::Uuid, true),
            (FieldKind::Uuid, false),
            (FieldKind::Text, true),
            (FieldKind::Text, false),
            (FieldKind::Smallint, false),
            (FieldKind::Text, false),
            (FieldKind::Uuid, false),
            (FieldKind::Timestamp, true),
        ],
        Table::Recording => &[
            (FieldKind::Uuid, true),
            (FieldKind::Uuid, false),
            (FieldKind::Text, true),
            (FieldKind::Smallint, false),
            (FieldKind::Duration, false),
            (FieldKind::Timestamp, true),
        ],
        Table::Track => &[
            (FieldKind::Uuid, true),
            (FieldKind::Uuid, true),
            (FieldKind::Position, true),
            (FieldKind::Position, true),
            (FieldKind::Text, false),
            (FieldKind::Timestamp, true),
        ],
        Table::Url => &[
            (FieldKind::Uuid, true),
            (FieldKind::Text, true),
            (FieldKind::Timestamp, true),
        ],
        Table::ArtistUrl => &[
            (FieldKind::Uuid, true),
            (FieldKind::Uuid, true),
            (FieldKind::Text, true),
            (FieldKind::Timestamp, true),
        ],
        Table::RecordingUrl => &[
            (FieldKind::Uuid, true),
            (FieldKind::Uuid, true),
            (FieldKind::Text, true),
            (FieldKind::Bool, true),
            (FieldKind::Timestamp, true),
        ],
        Table::RecordingMusicVideo | Table::RecordingRedirect | Table::ArtistRedirect => &[
            (FieldKind::Uuid, true),
            (FieldKind::Uuid, true),
            (FieldKind::Timestamp, true),
        ],
        Table::RecordingIsrc => &[
            (FieldKind::Uuid, true),
            (FieldKind::Isrc, true),
            (FieldKind::Timestamp, true),
        ],
        Table::RecordingArtist => &[
            (FieldKind::Uuid, true),
            (FieldKind::Position, true),
            (FieldKind::Uuid, true),
            (FieldKind::Timestamp, true),
        ],
    };
    for (value, (kind, not_null)) in fields.iter().zip(spec.iter()) {
        match kind.check(value, *not_null) {
            Ok(normalized) => out.push(normalized),
            Err(why) => return err(why),
        }
    }
    out.push(copy_line_number(table, line_no, &out).map_err(|why| (why, line_no))?);
    Ok(out.join("\t"))
}

pub fn escape_poison_field(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\0' => out.push_str("\\\\x00"),
            _ => out.push(c),
        }
    }
    out
}

pub fn plan_chunks(completed: u64, total: u64, size: u64) -> ChunkPlan {
    ChunkPlan {
        completed,
        total,
        size,
    }
}

#[derive(Clone, Debug)]
pub struct ChunkPlan {
    completed: u64,
    total: u64,
    size: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FieldKind {
    Uuid,
    Smallint,
    Timestamp,
    Country,
    Duration,
    Position,
    Bool,
    Isrc,
    Text,
}

impl FieldKind {
    fn check(self, value: &str, not_null: bool) -> Result<String, &'static str> {
        // `COPY (FORMAT text)` reads a bare `\N` as NULL. A dump line that
        // holds it verbatim in a NOT NULL text column would otherwise load
        // as NULL and violate the constraint inside the transaction: catch
        // it here so the row goes to the dead-letter table instead, while
        // `\N` in a nullable column normalizes to the same NULL marker.
        // This gate sees the RAW token on purpose: an ENCODED backslash-N
        // (e.g. `\134N`, which decodes to the two characters `\` + `N`) is
        // data, never NULL, and keeps flowing to the checks below.
        if value == "\\N" {
            if not_null {
                return Err(reason::NULL_IN_NOT_NULL);
            }
            return Ok("\\N".to_string());
        }
        let decoded = decode_copy_field(value)?;
        if decoded.is_empty() {
            if not_null {
                return match self {
                    FieldKind::Timestamp => Err(reason::BAD_TIMESTAMP),
                    FieldKind::Uuid => Err(reason::BAD_UUID),
                    FieldKind::Smallint | FieldKind::Duration | FieldKind::Position => {
                        Err(reason::BAD_INT)
                    }
                    FieldKind::Bool => Err(reason::BAD_BOOL),
                    FieldKind::Isrc => Err(reason::BAD_ISRC),
                    _ => Ok(String::new()),
                };
            }
            return Ok("\\N".to_string());
        }
        match self {
            FieldKind::Uuid => {
                if is_uuid(&decoded) {
                    Ok(decoded.to_ascii_lowercase())
                } else {
                    Err(reason::BAD_UUID)
                }
            }
            FieldKind::Smallint => match decoded.parse::<i16>() {
                Ok(n) => Ok(n.to_string()),
                Err(_) => Err(reason::BAD_INT),
            },
            FieldKind::Timestamp => {
                if is_timestamp(&decoded) {
                    Ok(decoded)
                } else {
                    Err(reason::BAD_TIMESTAMP)
                }
            }
            FieldKind::Country => {
                if decoded.chars().count() == 2 {
                    Ok(escape_copy_text(&decoded))
                } else {
                    Err(reason::BAD_COUNTRY)
                }
            }
            FieldKind::Bool => match decoded.as_str() {
                "true" | "false" => Ok(decoded),
                _ => Err(reason::BAD_BOOL),
            },
            FieldKind::Isrc => {
                let canonical = decoded.to_ascii_uppercase();
                if is_isrc(&canonical) {
                    Ok(canonical)
                } else {
                    Err(reason::BAD_ISRC)
                }
            }
            FieldKind::Duration => match decoded.parse::<i32>() {
                Ok(n) if n >= 0 => Ok(n.to_string()),
                Ok(_) => Err(reason::NEGATIVE_DURATION),
                Err(_) => Err(reason::BAD_INT),
            },
            FieldKind::Position => match decoded.parse::<i16>() {
                Ok(n) if n >= 0 => Ok(n.to_string()),
                Ok(_) => Err(reason::NEGATIVE_POSITION),
                Err(_) => Err(reason::BAD_INT),
            },
            // Text passes through byte-equal: Postgres decodes COPY text
            // escapes on import, so the stored value is the decoded meaning
            // of the dump's encoded bytes. The decoder above already refused
            // anything COPY would load mangled.
            FieldKind::Text => Ok(value.to_string()),
        }
    }
}

/// Deliberately stricter than `COPY (FORMAT text)`, which loads any other backslashed
/// character as itself (`\q` loads as `q`): only the documented control-character,
/// octal and hex escapes pass; anything else is poison for the dead-letter table.
fn decode_copy_field(value: &str) -> Result<String, &'static str> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if matches!(bytes[i], b'\r' | b'\n') {
            return Err(reason::BAD_ESCAPE);
        }
        if bytes[i] != b'\\' {
            decoded.push(bytes[i]);
            i += 1;
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            return Err(reason::BAD_ESCAPE);
        }
        match bytes[i] {
            b'b' => decoded.push(0x08),
            b'f' => decoded.push(0x0c),
            b'n' => decoded.push(b'\n'),
            b'r' => decoded.push(b'\r'),
            b't' => decoded.push(b'\t'),
            b'v' => decoded.push(0x0b),
            b'\\' => decoded.push(b'\\'),
            b'0'..=b'7' => {
                let mut byte = (bytes[i] - b'0') as u32;
                i += 1;
                for _ in 0..2 {
                    if i < bytes.len() && bytes[i].is_ascii_digit() && bytes[i] < b'8' {
                        byte = byte * 8 + (bytes[i] - b'0') as u32;
                        i += 1;
                    } else {
                        break;
                    }
                }
                if byte > 0o377 {
                    return Err(reason::BAD_ESCAPE);
                }
                decoded.push(byte as u8);
                continue;
            }
            b'x' => {
                i += 1;
                let start = i;
                let mut byte = 0;
                while let Some(d) = hex_digit(bytes, i, start) {
                    byte = byte * 16 + d;
                    i += 1;
                }
                if i == start {
                    return Err(reason::BAD_ESCAPE);
                }
                decoded.push(byte);
                continue;
            }
            _ => return Err(reason::BAD_ESCAPE),
        }
        i += 1;
    }
    if decoded.contains(&0) {
        return Err(reason::BAD_ESCAPE);
    }
    String::from_utf8(decoded).map_err(|_| reason::BAD_ESCAPE)
}

fn escape_copy_text(decoded: &str) -> String {
    let mut out = String::with_capacity(decoded.len());
    for c in decoded.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
            '\x0b' => out.push_str("\\v"),
            _ => out.push(c),
        }
    }
    out
}

fn is_uuid(value: &str) -> bool {
    const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
    let parts: Vec<&str> = value.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    parts
        .iter()
        .zip(GROUPS)
        .all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn is_isrc(value: &str) -> bool {
    let bytes = value.as_bytes();
    if bytes.len() != 12 {
        return false;
    }
    let country = &bytes[..2];
    let registrant = &bytes[2..5];
    let designation = &bytes[5..];
    country.iter().all(|b| b.is_ascii_uppercase())
        && registrant
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        && designation.iter().all(|b| b.is_ascii_digit())
}

fn is_timestamp(value: &str) -> bool {
    let bare = match split_zone(value) {
        Some(bare) => bare,
        None => return false,
    };
    if bare.is_empty() {
        return false;
    }
    let split = bare.find('T').or_else(|| bare.find(' '));
    let (date, time) = match split {
        Some(i) => (&bare[..i], Some(&bare[i + 1..])),
        None => (bare.as_str(), None),
    };
    if !is_date(date) {
        return false;
    }
    match time {
        None => true,
        Some(t) => is_time(t),
    }
}

fn split_zone(value: &str) -> Option<String> {
    if let Some(bare) = value.strip_suffix('Z').or_else(|| value.strip_suffix('z')) {
        return Some(bare.to_string());
    }
    let bytes = value.as_bytes();
    let mut i = bytes.len();
    while i > 0 && (bytes[i - 1].is_ascii_digit() || bytes[i - 1] == b':') {
        i -= 1;
    }
    if i > 0 && (bytes[i - 1] == b'+' || bytes[i - 1] == b'-') && i > 1 {
        let bare = &value[..i - 1];
        if !bare.bytes().any(|b| b == b'T' || b == b't' || b == b' ') {
            return Some(value.to_string());
        }
        let zone = &value[i - 1..];
        let digits = match zone.len() {
            3 if zone[1..].bytes().all(|b| b.is_ascii_digit()) => zone[1..].to_string(),
            5 if zone[1..].bytes().all(|b| b.is_ascii_digit()) => zone[1..].to_string(),
            6 if zone.as_bytes()[3] == b':'
                && zone[1..3].bytes().all(|b| b.is_ascii_digit())
                && zone[4..6].bytes().all(|b| b.is_ascii_digit()) =>
            {
                format!("{}{}", &zone[1..3], &zone[4..6])
            }
            _ => return None,
        };
        let hh = digits[..2].parse::<u32>().ok()?;
        let mm = if digits.len() == 4 {
            digits[2..].parse::<u32>().ok()?
        } else {
            0
        };
        // PostgreSQL rejects timezone displacements above 15 hours.
        if hh <= 15 && mm <= 59 {
            return Some(bare.to_string());
        }
        return None;
    }
    Some(value.to_string())
}

fn is_date(date: &str) -> bool {
    let p: Vec<&str> = date.split('-').collect();
    if p.len() != 3
        || p[0].len() != 4
        || p[1].len() != 2
        || p[2].len() != 2
        || !p
            .iter()
            .all(|part| part.bytes().all(|b| b.is_ascii_digit()))
    {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (
        p[0].parse::<i32>(),
        p[1].parse::<u32>(),
        p[2].parse::<u32>(),
    ) else {
        return false;
    };
    if y < 1 || !(1..=12).contains(&m) || d < 1 {
        return false;
    }
    let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
    let max = match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    d <= max
}

fn is_time(time: &str) -> bool {
    if !time
        .bytes()
        .all(|b| b.is_ascii_digit() || matches!(b, b':' | b'.'))
    {
        return false;
    }
    let p: Vec<&str> = time.split(':').collect();
    if p.len() != 3 {
        return false;
    }
    if p[0].len() != 2 || p[1].len() != 2 {
        return false;
    }
    let (Ok(h), Ok(mi)) = (p[0].parse::<u32>(), p[1].parse::<u32>()) else {
        return false;
    };
    if h > 23 || mi > 59 {
        return false;
    }
    {
        let (sec, frac) = match p[2].split_once('.') {
            Some((s, f)) => (s, Some(f)),
            None => (p[2], None),
        };
        if sec.len() != 2 {
            return false;
        }
        let Ok(sec) = sec.parse::<u32>() else {
            return false;
        };
        if sec > 60 {
            return false;
        }
        if let Some(f) = frac {
            if f.is_empty() || f.len() > 6 || !f.bytes().all(|b| b.is_ascii_digit()) {
                return false;
            }
            // Postgres caps a time at 24:00:00: a fractional leap second
            // in the day's last minute would abort the COPY chunk.
            if (h, mi, sec) == (23, 59, 60) && f.bytes().any(|b| b != b'0') {
                return false;
            }
        }
    }
    true
}

impl Iterator for ChunkPlan {
    type Item = (u64, u64);

    fn next(&mut self) -> Option<Self::Item> {
        if self.size == 0 || self.completed >= self.total {
            return None;
        }
        let start = self.completed + 1;
        let end = self.completed.saturating_add(self.size).min(self.total);
        self.completed = end;
        Some((start, end))
    }
}

impl PartialEq<Vec<(u64, u64)>> for ChunkPlan {
    fn eq(&self, expected: &Vec<(u64, u64)>) -> bool {
        Iterator::eq(self.clone(), expected.iter().copied())
    }
}

fn copy_line_number(table: Table, line_no: u64, fields: &[String]) -> Result<String, &'static str> {
    if !(1..=i64::MAX as u64).contains(&line_no) {
        return Err(reason::BAD_LINE_NUMBER);
    }
    if table == Table::RecordingMusicVideo && fields[0] == fields[1] {
        return Err(reason::BAD_VIDEO_PAIR);
    }
    Ok(line_no.to_string())
}

fn decode_required(token: &str) -> Result<String, &'static str> {
    if token == "\\N" {
        return Err(reason::NULL_IN_NOT_NULL);
    }
    decode_copy_field(token)
}

fn is_curated_timestamp(timestamp: &str) -> bool {
    timestamp.strip_suffix('Z').is_some_and(|utc| {
        matches!(utc.len(), 19 | 26)
            && utc.bytes().enumerate().all(|(i, b)| match i {
                4 | 7 => b == b'-',
                10 => b == b'T',
                13 | 16 => b == b':',
                17 => matches!(b, b'0'..=b'5'),
                19 => b == b'.',
                _ => b.is_ascii_digit(),
            })
            && !utc.ends_with(".000000")
            && is_timestamp(timestamp)
    })
}

pub mod aliases;
pub mod relationships;
pub mod release_labels;

pub mod release_credits;
pub mod works;

fn hex_digit(bytes: &[u8], i: usize, start: usize) -> Option<u8> {
    if i - start >= 2 {
        return None;
    }
    let digit = (*bytes.get(i)? as char).to_digit(16)?;
    Some(digit as u8)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TS: &str = "2024-05-01T12:00:00Z";
    const MBID: &str = "652b9a5c-ee58-41f5-bb9e-b0d0a5a7c9d1";
    const MBID2: &str = "752b9a5c-ee58-41f5-bb9e-b0d0a5a7c9d2";

    fn artist_line(mbid: &str, ts: &str) -> String {
        format!("{}\tThe Band\tBand, The\tGroup\tUS\t{}", mbid, ts)
    }

    #[test]
    fn credit_and_redirect_rows_reject_bad_fields() {
        let credit = |pos: &str| format!("{}\t{pos}\t{}\t{}", MBID, MBID2, TS);
        let bad = [("-1", reason::NEGATIVE_POSITION), ("x", reason::BAD_INT)];
        for (pos, why) in bad {
            assert_eq!(
                validate_line(Table::RecordingArtist, 1, &credit(pos)),
                Err((why, 1))
            );
        }
        for table in [Table::RecordingRedirect, Table::ArtistRedirect] {
            let uuid = format!("not-a-uuid\t{}\t{}", MBID2, TS);
            assert_eq!(validate_line(table, 1, &uuid), Err((reason::BAD_UUID, 1)));
            for when in ["not-a-time", "2024-12-31T23:59:60.5Z"] {
                let ts = format!("{}\t{}\t{when}", MBID, MBID2);
                assert_eq!(
                    validate_line(table, 1, &ts),
                    Err((reason::BAD_TIMESTAMP, 1))
                );
            }
            let leap = format!("{}\t{}\t2024-12-31T23:59:60Z", MBID, MBID2);
            assert!(validate_line(table, 1, &leap).is_ok());
        }
    }

    #[test]
    fn isrc_canonicalizes_and_bad_codes_are_poison() {
        let raw = format!("{}\tusabc2400001\t{}", MBID, TS);
        let want = format!("{}\tUSABC2400001\t{}\t1", MBID, TS);
        assert_eq!(validate_line(Table::RecordingIsrc, 1, &raw), Ok(want));
        for bad in [
            "USABC240001",
            "USABC24000012",
            "12ABC2400001",
            "USABC240000x",
            "USABC24000",
        ] {
            let raw = format!("{}\t{}\t{}", MBID, bad, TS);
            assert_eq!(
                validate_line(Table::RecordingIsrc, 1, &raw),
                Err((reason::BAD_ISRC, 1)),
                "{bad:?}"
            );
        }
        let raw = format!("{}\t\t{}", MBID, TS);
        assert_eq!(
            validate_line(Table::RecordingIsrc, 1, &raw),
            Err((reason::BAD_ISRC, 1))
        );
        let raw = format!("{}\t\\N\t{}", MBID, TS);
        assert_eq!(
            validate_line(Table::RecordingIsrc, 1, &raw),
            Err((reason::NULL_IN_NOT_NULL, 1))
        );
    }

    #[test]
    fn empty_nullable_fk_becomes_copy_null() {
        let raw = format!("{}\t\tAlbum Title\tAlbum\t\t\t\t{}", MBID2, TS);
        let want = format!(
            "{}\t\\N\tAlbum Title\tAlbum\t\\N\t\\N\t\\N\t{}\t1",
            MBID2, TS
        );
        assert_eq!(validate_line(Table::Release, 1, &raw), Ok(want));
    }

    #[test]
    fn bad_year_is_poison_year_bounds_accepted() {
        let raw = format!("{}\t\\N\tT\tAlbum\t40000\t\\N\t\\N\t{}", MBID2, TS);
        assert_eq!(
            validate_line(Table::Release, 1, &raw),
            Err((reason::BAD_INT, 1))
        );
        let raw = format!("{}\t\\N\tT\tAlbum\t32767\t\\N\t\\N\t{}", MBID2, TS);
        assert!(validate_line(Table::Release, 1, &raw).is_ok());
        let raw = format!("{}\t\\N\tT\tAlbum\t-32768\t\\N\t\\N\t{}", MBID2, TS);
        assert!(validate_line(Table::Release, 1, &raw).is_ok());
        let raw = format!("{}\t\\N\tT\tAlbum\t2024\t\\N\tnot-a-uuid\t{}", MBID2, TS);
        assert_eq!(
            validate_line(Table::Release, 1, &raw),
            Err((reason::BAD_UUID, 1))
        );
    }

    #[test]
    fn bad_track_and_negative_duration_are_poison() {
        let raw = format!("{}\t{}\tT\tx\t180000\t{}", MBID, MBID2, TS);
        assert_eq!(
            validate_line(Table::Recording, 1, &raw),
            Err((reason::BAD_INT, 1))
        );
        let raw = format!("{}\t{}\tT\t1\t-5\t{}", MBID, MBID2, TS);
        assert_eq!(
            validate_line(Table::Recording, 1, &raw),
            Err((reason::NEGATIVE_DURATION, 1))
        );
    }

    #[test]
    fn bad_timestamp_is_poison_sane_shapes_pass() {
        let raw = artist_line(MBID, "not-a-date");
        assert_eq!(
            validate_line(Table::Artist, 1, &raw),
            Err((reason::BAD_TIMESTAMP, 1))
        );
        for ts in [
            "2024-05-01",
            "2024-05-01 12:00:00+00",
            "2024-05-01T12:00:00+0530",
            "2024-05-01T12:00:00+05:30",
            "2024-05-01T12:00:00.123456Z",
            "2024-02-29T00:00:00Z",
        ] {
            assert!(
                validate_line(Table::Artist, 1, &artist_line(MBID, ts)).is_ok(),
                "{ts}"
            );
        }
        for ts in [
            "0000-01-01T00:00:00Z",
            "2023-02-29",
            "2024-13-01",
            "2024-05-01T25:00:00Z",
            "2024-05-01 12:00",
            "2024-05-01T12:00:ABZ",
            "2024-05-01T12:00:00+0560",
            "2024-05-01T12:00:00+05:60",
            "2024-05-01T12:00:00+05::30",
            "2024-05-01T12:00:00+16:00",
        ] {
            assert!(
                validate_line(Table::Artist, 1, &artist_line(MBID, ts)).is_err(),
                "{ts}"
            );
        }
    }

    #[test]
    fn copy_null_marker_rejected_in_not_null_text() {
        let raw = format!("{}\t\\N\t\t\tUS\t{}", MBID, TS);
        assert_eq!(
            validate_line(Table::Artist, 1, &raw),
            Err((reason::NULL_IN_NOT_NULL, 1))
        );
    }

    #[test]
    fn poison_escape_round_trips_copy() {
        let raw = "x\\\ty\r\nz";
        let esc = escape_poison_field(raw);
        assert!(!esc.contains('\t') && !esc.contains('\n') && !esc.contains('\r'));
        let mut back = String::new();
        let mut it = esc.chars();
        while let Some(c) = it.next() {
            if c == '\\' {
                match it.next().unwrap_or('?') {
                    '\\' => back.push('\\'),
                    't' => back.push('\t'),
                    'n' => back.push('\n'),
                    'r' => back.push('\r'),
                    other => {
                        back.push('\\');
                        back.push(other);
                    }
                }
            } else {
                back.push(c);
            }
        }
        assert_eq!(back, raw);
    }

    #[test]
    fn plan_chunks_covers_tail_and_skips_done() {
        assert_eq!(
            plan_chunks(0, 5000, 2000),
            vec![(1, 2000), (2001, 4000), (4001, 5000)]
        );
        assert_eq!(
            plan_chunks(2000, 5000, 2000),
            vec![(2001, 4000), (4001, 5000)]
        );
        assert_eq!(plan_chunks(5000, 5000, 2000), vec![]);
        assert_eq!(plan_chunks(6000, 5000, 2000), vec![]);
        assert_eq!(plan_chunks(0, 0, 2000), vec![]);
        assert_eq!(plan_chunks(0, 10, 2000), vec![(1, 10)]);
    }

    #[test]
    fn copy_field_decoder_vectors() {
        for (token, want) in [
            ("plain", "plain"),
            (r"\141", "a"),
            (r"\x61", "a"),
            (r"\101", "A"),
            (r"\x41", "A"),
            (r"\7", "\x07"),
            (r"\40", " "),
            (r"\x4", "\x04"),
            (r"\t", "\t"),
            (r"\\", "\\"),
            (r"\125S", "US"),
            (r"\303\251", "é"),
            (r"\xc3\xa9", "é"),
        ] {
            assert_eq!(decode_copy_field(token), Ok(want.to_string()), "{token:?}");
        }
        for token in [
            r"\q",
            r"\o",
            r"\x",
            r"\xZZ",
            r"\8",
            r"\9",
            r"\400",
            r"\777",
            r"\0",
            r"\000",
            r"\x0",
            r"\x00",
            r"\377",
            r"\xc3\x28",
            "trailing\\",
            "raw\rcr",
            "raw\0nul",
        ] {
            assert_eq!(
                decode_copy_field(token),
                Err(reason::BAD_ESCAPE),
                "{token:?}"
            );
        }
    }
}
