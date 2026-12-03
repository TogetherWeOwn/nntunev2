//! Public HTML chart page (URL set at runtime): one table row per track,
//! the position in the first cell, then an artist link and a title link
//! joined by ` - `, or plain `Artist - Title` text in a cell without links.
//! A small tokenizer skips comments, script and style; quoted attributes
//! may contain `>`. Only the first `<tbody>` is read. Rows carry only
//! artist and title, so they go through the request matcher.

use crate::{clean, Entry, FeedError, MAX_BODY, MAX_CHART};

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

/// Feeds tokens to `f` until it returns `false`, so parsing stops at the
/// first `</tbody>` or the cap. Script and style contents are skipped.
fn tokens<'a>(html: &'a str, mut f: impl FnMut(Tok<'a>) -> bool) {
    // ASCII lowercasing keeps byte offsets, so `lower` indexes `html`.
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(lt) = html[at..].find('<').map(|i| at + i) {
        if !f(Tok::Text(&html[at..lt])) {
            return;
        }
        if html[lt..].starts_with("<!--") {
            at = html[lt + 4..]
                .find("-->")
                .map_or(html.len(), |e| lt + e + 7);
            continue;
        }
        let Some(end) = tag_end(&html[lt..]).map(|e| lt + e) else {
            return;
        };
        let tag = &html[lt + 1..end];
        let (tag, close) = tag.strip_prefix('/').map_or((tag, false), |t| (t, true));
        let name = &tag[..tag
            .find(|c: char| c.is_ascii_whitespace() || c == '/')
            .unwrap_or(tag.len())];
        if !f(if close {
            Tok::Close(name)
        } else {
            Tok::Open(name)
        }) {
            return;
        }
        at = end + 1;
        if !close && (name.eq_ignore_ascii_case("script") || name.eq_ignore_ascii_case("style")) {
            let c = format!("</{}", name.to_ascii_lowercase());
            let ends = |i: usize| lower[i + c.len()..].starts_with([' ', '\t', '\n', '/', '>']);
            let mut found = lower[at..].match_indices(&c).map(|(i, _)| at + i);
            at = found.find(|&i| ends(i)).unwrap_or(html.len());
        }
    }
    f(Tok::Text(&html[at..]));
}

fn decode(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // Search for ';' only as far as the longest entity, keeping it linear.
        let window = &rest.as_bytes()[..rest.len().min(11)];
        let entity = (window.iter().position(|&b| b == b';')).map(|e| (&rest[1..e], e));
        let decoded = entity.and_then(|(name, end)| {
            let c = match name {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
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

    /// Artist and title from two links joined by ` - `, else from the text
    /// of a cell without links.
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
            None if !links.is_empty() => return None,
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
    if html.len() > MAX_BODY {
        return Err(FeedError::Malformed);
    }
    let is = |name: &str, want: &str| name.eq_ignore_ascii_case(want);
    let (mut in_body, mut seen_body, mut nested) = (false, false, 0);
    let (mut links, mut link) = (0, None);
    let mut row: Option<Vec<Cell>> = None;
    let mut out = Vec::new();
    tokens(html, |tok| {
        match tok {
            Tok::Open(n) if is(n, "tbody") && !seen_body => (in_body, seen_body) = (true, true),
            _ if !in_body => {}
            // A table inside a cell is skipped; `</table>` ends the chart.
            Tok::Open(n) if is(n, "table") => nested += 1,
            Tok::Close(n) if is(n, "table") && nested > 0 => nested -= 1,
            _ if nested > 0 => {}
            Tok::Open(n) | Tok::Close(n) if is(n, "tr") || is(n, "tbody") || is(n, "table") => {
                out.extend(row.take().as_deref().and_then(row_entry));
                if matches!(tok, Tok::Close(_)) && !is(n, "tr") {
                    return false;
                }
                row = (matches!(tok, Tok::Open(_)) && is(n, "tr")).then(Vec::new);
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
        out.len() < MAX_CHART
    });
    if !seen_body {
        return Err(FeedError::Malformed);
    }
    Ok(out)
}
