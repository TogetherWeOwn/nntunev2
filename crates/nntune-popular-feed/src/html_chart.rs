//! Public HTML chart page: one table row per track, the position in the
//! first cell and a cell with an artist link and a title link separated by
//! ` - ` (a plain `Artist - Title` cell is accepted too). Rows carry only
//! artist and title, so they go through the request matcher. The page URL
//! is a runtime setting.
//!
//! A small tokenizer reads the markup: comments are skipped, quoted
//! attribute values may contain `>`, and only the first `<tbody>` is read.
//! Nothing else in the page is interpreted.

use crate::{clean, Entry, FeedError, MAX_CHART};

enum Tok<'a> {
    Text(&'a str),
    Open(&'a str),
    Close(&'a str),
}

/// End of the tag starting at `s[0] == '<'`, skipping quoted values.
fn tag_end(s: &str) -> Option<usize> {
    let mut quote = None;
    for (i, c) in s.char_indices().skip(1) {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => return Some(i),
            _ => {}
        }
    }
    None
}

fn tokens(html: &str) -> Vec<Tok<'_>> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(lt) = rest.find('<') {
        out.push(Tok::Text(&rest[..lt]));
        rest = &rest[lt..];
        if let Some(body) = rest.strip_prefix("<!--") {
            rest = body.find("-->").map_or("", |e| &body[e + 3..]);
            continue;
        }
        let Some(end) = tag_end(rest) else { break };
        let (tag, close) = match rest[1..end].strip_prefix('/') {
            Some(t) => (t, true),
            None => (&rest[1..end], false),
        };
        let name = &tag[..tag
            .find(|c: char| !c.is_ascii_alphanumeric())
            .unwrap_or(tag.len())];
        out.push(if close {
            Tok::Close(name)
        } else {
            Tok::Open(name)
        });
        rest = &rest[end + 1..];
    }
    out.push(Tok::Text(rest));
    out
}

fn decode(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let entity = rest
            .find(';')
            .filter(|&e| e <= 10)
            .map(|e| (&rest[1..e], e));
        let decoded = entity.and_then(|(name, end)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                n => {
                    let num = n.strip_prefix('#')?;
                    let code = match num.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                        None => num.parse().ok()?,
                    };
                    char::from_u32(code)?
                }
            };
            Some((c, end))
        });
        let Some((c, end)) = decoded else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        out.push(c);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// One cell: its text pieces, tagged with the link they came from.
#[derive(Default)]
struct Cell {
    parts: Vec<(Option<u32>, String)>,
}

impl Cell {
    fn text(&self) -> String {
        self.parts.iter().map(|(_, t)| t.as_str()).collect()
    }

    /// Artist and title from two links joined by ` - `, else from the text.
    fn artist_title(&self) -> Option<(String, String)> {
        let links: Vec<usize> = (0..self.parts.len())
            .filter(|&i| self.parts[i].0.is_some())
            .collect();
        let linked = links.windows(2).find_map(|w| {
            let between: String = self.parts[w[0] + 1..w[1]]
                .iter()
                .map(|(_, t)| t.as_str())
                .collect();
            (between.trim() == "-").then(|| (&self.parts[w[0]].1, &self.parts[w[1]].1))
        });
        let (artist, title) = match linked {
            Some((a, t)) => (a.clone(), t.clone()),
            None => {
                let text = self.text();
                let (a, t) = text.split_once(" - ")?;
                (a.to_owned(), t.to_owned())
            }
        };
        Some((clean(&artist)?, clean(&title)?))
    }
}

fn row_entry(cells: &[Cell]) -> Option<Entry> {
    let position = cells
        .first()?
        .text()
        .trim()
        .parse()
        .ok()
        .filter(|p| *p > 0)?;
    let (artist, title) = cells[1..].iter().find_map(Cell::artist_title)?;
    Some(Entry {
        position,
        artist,
        title,
        ..Entry::default()
    })
}

pub fn parse(html: &str) -> Result<Vec<Entry>, FeedError> {
    let is = |name: &str, want: &str| name.eq_ignore_ascii_case(want);
    let (mut in_body, mut seen_body) = (false, false);
    let (mut links, mut link) = (0, None);
    let mut row: Option<Vec<Cell>> = None;
    let mut out = Vec::new();
    for tok in tokens(html) {
        match tok {
            Tok::Open(n) if is(n, "tbody") && !seen_body => (in_body, seen_body) = (true, true),
            Tok::Close(n) if is(n, "tbody") && in_body => break,
            _ if !in_body => {}
            Tok::Open(n) if is(n, "tr") => row = Some(Vec::new()),
            Tok::Close(n) if is(n, "tr") => {
                if let Some(entry) = row.take().as_deref().and_then(row_entry) {
                    out.push(entry);
                }
            }
            Tok::Open(n) if is(n, "td") || is(n, "th") => {
                if let Some(cells) = row.as_mut() {
                    cells.push(Cell::default());
                }
            }
            Tok::Open(n) if is(n, "a") => {
                links += 1;
                link = Some(links);
            }
            Tok::Close(n) if is(n, "a") => link = None,
            Tok::Text(t) => {
                if let Some(cell) = row.as_mut().and_then(|r| r.last_mut()) {
                    match cell.parts.last_mut() {
                        Some((id, text)) if *id == link => text.push_str(&decode(t)),
                        _ => cell.parts.push((link, decode(t))),
                    }
                }
            }
            _ => {}
        }
        if out.len() == MAX_CHART {
            break;
        }
    }
    if !seen_body {
        return Err(FeedError::Malformed);
    }
    Ok(out)
}
