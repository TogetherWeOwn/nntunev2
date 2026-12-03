//! Public HTML chart page: one table row per track, a numeric position in
//! the first cell and an `Artist - Title` cell. Rows carry only artist and
//! title, so they go through the request matcher. The page URL is a
//! runtime setting. Parsing is plain string scanning: no scripts run and
//! no other markup is interpreted.

use crate::{clean, Entry, FeedError, MAX_CHART};

/// The text between `open` and `close` tags, in order.
fn sections<'a>(html: &'a str, open: &'a str, close: &'a str) -> impl Iterator<Item = &'a str> {
    html.split(open).skip(1).filter_map(move |s| {
        let inner = &s[s.find('>')? + 1..];
        Some(inner.find(close).map_or(inner, |end| &inner[..end]))
    })
}

/// Tag-free text with the common entities decoded.
fn text(cell: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in cell.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    decode(&out)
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
                "apos" | "#39" => '\'',
                n if n.starts_with("#x") => char::from_u32(u32::from_str_radix(&n[2..], 16).ok()?)?,
                n if n.starts_with('#') => char::from_u32(n[1..].parse().ok()?)?,
                _ => return None,
            };
            Some((c, end))
        });
        match decoded {
            Some((c, end)) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Splits `Artist - Title (w/ Guests)`; the guest list is dropped.
fn artist_title(cell: &str) -> Option<(String, String)> {
    let (artist, title) = cell.split_once(" - ")?;
    let title = match title.rfind(" (w/ ") {
        Some(i) if title.ends_with(')') => &title[..i],
        _ => title,
    };
    Some((clean(artist)?, clean(title)?))
}

pub fn parse(html: &str) -> Result<Vec<Entry>, FeedError> {
    let body = sections(html, "<tbody", "</tbody>")
        .next()
        .ok_or(FeedError::Malformed)?;
    let rows = sections(body, "<tr", "</tr>").filter_map(|row| {
        let cells: Vec<String> = sections(row, "<td", "</td>").map(text).collect();
        let position = cells.first()?.trim().parse().ok().filter(|p| *p > 0)?;
        let (artist, title) = cells.iter().find_map(|c| artist_title(c))?;
        Some(Entry {
            position,
            artist,
            title,
            ..Entry::default()
        })
    });
    Ok(rows.take(MAX_CHART).collect())
}
