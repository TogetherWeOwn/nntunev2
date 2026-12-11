pub const INDEXER_AUTH_EXPIRED_CODE: &str = "indexer_auth_expired";

/// Only 401 maps here: 403 from an indexer is routinely a rate limit, WAF,
/// or blocked account rather than a bad key, so it must not be read as a
/// stale key.
pub fn is_indexer_auth_failure(http_status: u16) -> bool {
    http_status == 401
}

pub const MAX_LIMIT: u32 = 100;
pub const SEARCH_TYPE: &str = "music";
pub const MAX_CATEGORIES: usize = 16;
pub const MAX_PAGE: u32 = 100;
pub const MAX_OFFSET: u32 = MAX_PAGE * MAX_LIMIT;

pub struct SearchParams<'a> {
    pub base_url: &'a str,
    pub query: &'a str,
    pub categories: &'a [u32],
    pub limit: u32,
    pub offset: u32,
}

pub fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn check_base_url(base_url: &str) -> Result<&str, &'static str> {
    if !base_url.starts_with("https://") {
        return Err("indexer base url must be https");
    }
    let rest = &base_url["https://".len()..];
    if rest.is_empty() || rest.starts_with('/') {
        return Err("indexer base url must include a host");
    }
    if rest.contains('@') {
        return Err("indexer base url must not embed credentials");
    }
    if rest.contains('?') || rest.contains('#') {
        return Err("indexer base url must not contain '?' or '#'");
    }
    if rest.contains('\\') || rest.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("indexer base url contains invalid characters");
    }
    let authority = rest.split('/').next().unwrap_or_default();
    if authority.contains('%') || worker::Url::parse(base_url).is_err() {
        return Err("indexer base url has an invalid authority");
    }
    Ok(base_url.trim_end_matches('/'))
}

fn endpoint_for_base(base: &str) -> String {
    let after_scheme = &base["https://".len()..];
    match after_scheme.find('/') {
        None => format!("{base}/api"),
        Some(i) => {
            let path = &after_scheme[i..];
            if path.rsplit('/').next() == Some("api") {
                base.to_string()
            } else {
                format!("{base}/api")
            }
        }
    }
}

pub fn build_search_url(params: &SearchParams<'_>) -> Result<String, &'static str> {
    let base = check_base_url(params.base_url)?;
    let q = params.query.trim();
    if q.is_empty() || q.chars().count() > 200 {
        return Err("query must be 1..=200 chars");
    }
    if params.limit == 0 || params.limit > MAX_LIMIT {
        return Err("limit must be 1..=100");
    }
    if params.offset > MAX_OFFSET {
        return Err("offset exceeds the paged search window");
    }
    if params.categories.len() > MAX_CATEGORIES {
        return Err("too many categories (max 16)");
    }
    let endpoint = endpoint_for_base(base);
    let mut url = format!(
        "{endpoint}?t={SEARCH_TYPE}&o=json&q={}&limit={}&offset={}",
        percent_encode(q),
        params.limit,
        params.offset
    );
    if !params.categories.is_empty() {
        // Newznab MUSIC-SEARCH takes `cat` as one comma-delimited list;
        // repeated `&cat=` params let scalar parsers keep only one value,
        // dropping the rest of the requested union.
        let joined = params
            .categories
            .iter()
            .map(u32::to_string)
            .collect::<Vec<_>>()
            .join(",");
        url.push_str(&format!("&cat={joined}"));
    }
    Ok(url)
}

pub fn inject_api_key(url_without_key: &str, api_key: &str) -> Result<String, &'static str> {
    if api_key.is_empty() || api_key.len() > 1024 {
        return Err("api key must be 1..=1024 bytes");
    }
    check_keyless_search_url(url_without_key)?;
    Ok(format!(
        "{url_without_key}&apikey={}",
        percent_encode(api_key)
    ))
}

pub fn redact_api_key(url_with_key: &str) -> String {
    let lower = url_with_key.to_ascii_lowercase();
    if !lower.contains("apikey=") {
        return url_with_key.to_string();
    }
    let mut out = String::with_capacity(url_with_key.len());
    let mut last = 0;
    let mut from = 0;
    while let Some(rel) = lower[from..].find("apikey=") {
        let name_at = from + rel;
        let value_at = name_at + "apikey=".len();
        out.push_str(&url_with_key[last..value_at]);
        out.push_str("***");
        let value_end = url_with_key[value_at..]
            .find('&')
            .map(|e| value_at + e)
            .unwrap_or(url_with_key.len());
        last = value_end;
        from = value_end;
    }
    out.push_str(&url_with_key[last..]);
    out
}

fn check_keyless_search_url(raw: &str) -> Result<(), &'static str> {
    let (base, query) = raw
        .split_once('?')
        .ok_or("indexer search url must include a query")?;
    check_base_url(base)?;
    if query.is_empty()
        || query.contains('#')
        || query.chars().any(|c| c.is_whitespace() || c.is_control())
    {
        return Err("indexer search url has an invalid query");
    }
    let url = worker::Url::parse(raw).map_err(|_| "invalid indexer search url")?;
    if url
        .query_pairs()
        .any(|(name, _)| name.eq_ignore_ascii_case("apikey"))
    {
        return Err("indexer search url already contains an api key");
    }
    Ok(())
}

pub fn page_offset(page: u32, limit: u32) -> u32 {
    page.saturating_mul(limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params<'a>(base: &'a str, q: &'a str) -> SearchParams<'a> {
        SearchParams {
            base_url: base,
            query: q,
            categories: &[],
            limit: 25,
            offset: 0,
        }
    }

    #[test]
    fn search_url_counts_query_scalars_not_utf8_bytes_and_percent_encodes() {
        let exact = "\u{e9}".repeat(200);
        let over = "\u{e9}".repeat(201);
        assert_eq!(exact.chars().count(), 200);
        assert_eq!(exact.len(), 400);
        assert_eq!(over.chars().count(), 201);
        let url = build_search_url(&params("https://indexer.example", &exact))
            .expect("200 scalars must be accepted");
        assert!(
            url.contains(&format!("q={}&limit=25&offset=0", "%C3%A9".repeat(200))),
            "unexpected url: {url}"
        );
        assert!(!url.contains('\u{e9}'));
        assert_eq!(
            build_search_url(&params("https://indexer.example", &over)).err(),
            Some("query must be 1..=200 chars")
        );
        let ascii = build_search_url(&params("https://indexer.example", &"x".repeat(200)))
            .expect("200 ASCII chars must be accepted");
        assert!(ascii.contains(&format!("q={}&limit=25", "x".repeat(200))));
        assert_eq!(
            build_search_url(&params("https://indexer.example", &"x".repeat(201))).err(),
            Some("query must be 1..=200 chars")
        );
        let padded = build_search_url(&params("https://indexer.example", &format!("  {exact}  ")))
            .expect("padding must not count toward the limit");
        assert_eq!(padded, url);
        assert_eq!(
            build_search_url(&params("https://indexer.example", &format!("  {over}  "))).err(),
            Some("query must be 1..=200 chars")
        );
    }

    #[test]
    fn base_url_rejects_query_fragment_and_whitespace() {
        assert!(build_search_url(&params("https://indexer.example?apikey=x", "x")).is_err());
        assert!(build_search_url(&params("https://indexer.example/api?t=music", "x")).is_err());
        assert!(build_search_url(&params("https://indexer.example#frag", "x")).is_err());
        assert!(build_search_url(&params("https://indexer.example/a b", "x")).is_err());
        assert!(build_search_url(&params("https://indexer.example/path/", "x")).is_ok());
    }

    #[test]
    fn search_caps_categories_and_offset() {
        let cats: Vec<u32> = (0..(MAX_CATEGORIES as u32 + 1)).collect();
        let mut p = SearchParams {
            base_url: "https://indexer.example",
            query: "x",
            categories: &cats,
            limit: 10,
            offset: 0,
        };
        assert!(build_search_url(&p).is_err());
        p.categories = &cats[..MAX_CATEGORIES];
        assert!(build_search_url(&p).is_ok());
        p.offset = MAX_OFFSET + 1;
        assert!(build_search_url(&p).is_err());
        p.offset = MAX_OFFSET;
        assert!(build_search_url(&p).is_ok());
    }
}
