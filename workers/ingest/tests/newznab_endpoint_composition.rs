use nntune_ingest::newznab::{
    build_search_url, SearchParams, MAX_CATEGORIES, MAX_LIMIT, MAX_OFFSET,
};

const QUERY: &str = "?t=music&o=json&q=dark%20side%20moon&limit=25&offset=50&cat=3000,3040";

fn params<'a>(
    base_url: &'a str,
    query: &'a str,
    categories: &'a [u32],
    limit: u32,
    offset: u32,
) -> SearchParams<'a> {
    SearchParams {
        base_url,
        query,
        categories,
        limit,
        offset,
    }
}

fn built(base_url: &str) -> String {
    build_search_url(&params(base_url, "dark side moon", &[3000, 3040], 25, 50))
        .unwrap_or_else(|e| panic!("base {base_url:?} must build, got error: {e}"))
}

#[test]
fn bare_origin_and_trailing_slash_origin_produce_one_api_endpoint() {
    for base in [
        "https://news.example.com",
        "https://news.example.com/",
        "https://news.example.com:8443",
        "https://news.example.com:8443/",
    ] {
        let url = built(base);
        let origin = base.trim_end_matches('/');
        assert_eq!(url, format!("{origin}/api{QUERY}"), "base {base:?}");
        assert!(!url.contains("/api/api"), "base {base:?}: {url}");
    }
}

#[test]
fn saved_api_endpoint_is_preserved_without_doubling() {
    for (base, endpoint) in [
        (
            "https://news.example.com/api",
            "https://news.example.com/api",
        ),
        (
            "https://news.example.com/api/",
            "https://news.example.com/api",
        ),
        (
            "https://news.example.com/api//",
            "https://news.example.com/api",
        ),
        (
            "https://news.example.com:8443/api",
            "https://news.example.com:8443/api",
        ),
        (
            "https://news.example.com:8443/api/",
            "https://news.example.com:8443/api",
        ),
        (
            "https://news.example.com/api/api",
            "https://news.example.com/api/api",
        ),
        (
            "https://news.example.com/api/api//",
            "https://news.example.com/api/api",
        ),
        (
            "https://news.example.com/api/apiary",
            "https://news.example.com/api/apiary/api",
        ),
    ] {
        assert_eq!(built(base), format!("{endpoint}{QUERY}"), "base {base:?}");
    }
}

#[test]
fn deployment_prefix_composes_and_existing_prefixed_api_is_preserved() {
    for base in [
        "https://news.example.com/newznab",
        "https://news.example.com/newznab/",
        "https://news.example.com/newznab-v2",
        "https://news.example.com/a/b/c",
        "https://news.example.com/a/b/c/",
    ] {
        let url = built(base);
        let prefix = base.trim_end_matches('/');
        assert_eq!(url, format!("{prefix}/api{QUERY}"), "base {base:?}");
    }
    for base in [
        "https://news.example.com/newznab/api",
        "https://news.example.com/newznab/api/",
        "https://news.example.com/a/b/api",
        "https://news.example.com/a/b/api/",
    ] {
        let url = built(base);
        let endpoint = base.trim_end_matches('/');
        assert_eq!(url, format!("{endpoint}{QUERY}"), "base {base:?}");
        assert!(!url.contains("/api/api"), "base {base:?}: {url}");
    }
}

#[test]
fn only_an_exact_final_lowercase_api_segment_is_preserved() {
    for base in [
        "https://news.example.com/capi",
        "https://news.example.com/apiary",
        "https://news.example.com/apis",
        "https://news.example.com/API",
        "https://news.example.com/newznab/API",
        "https://news.example.com/api/newznab",
        "https://api.news.example.com",
        "https://api.news.example.com/",
    ] {
        let url = built(base);
        let prefix = base.trim_end_matches('/');
        assert_eq!(url, format!("{prefix}/api{QUERY}"), "base {base:?}");
    }
}

#[test]
fn preserved_endpoint_keeps_the_full_key_free_query_shape() {
    let url = built("https://news.example.com/newznab/api/");
    assert_eq!(
        url,
        "https://news.example.com/newznab/api\
         ?t=music&o=json&q=dark%20side%20moon&limit=25&offset=50&cat=3000,3040"
    );
    assert!(!url.to_ascii_lowercase().contains("apikey"), "{url}");
    assert!(!url.contains("/api/api"), "{url}");
}

#[test]
fn unsafe_bases_still_reject_even_when_they_end_in_api() {
    for base in [
        "http://news.example.com/api",
        "http://news.example.com/newznab/api",
        "https://user:pass@news.example.com/api",
        "https://user@news.example.com/newznab/api",
        "https://news.example.com/api?apikey=secret",
        "https://news.example.com/api?t=music",
        "https://news.example.com/newznab/api#frag",
        "https://news.example.com/api#frag",
        "https://news.example.com/new znab/api",
        "https:///api",
        "https://",
    ] {
        assert!(
            build_search_url(&params(base, "x", &[], 25, 0)).is_err(),
            "base {base:?} must reject"
        );
    }
}

#[test]
fn query_pagination_and_category_caps_still_apply_to_saved_endpoints() {
    for base in [
        "https://news.example.com/api",
        "https://news.example.com/newznab/api/",
    ] {
        assert_eq!(
            build_search_url(&params(base, "", &[], 25, 0)).err(),
            Some("query must be 1..=200 chars"),
            "base {base:?}"
        );
        assert_eq!(
            build_search_url(&params(base, &"x".repeat(201), &[], 25, 0)).err(),
            Some("query must be 1..=200 chars"),
            "base {base:?}"
        );
        for limit in [0, MAX_LIMIT + 1] {
            assert_eq!(
                build_search_url(&params(base, "x", &[], limit, 0)).err(),
                Some("limit must be 1..=100"),
                "base {base:?} limit {limit}"
            );
        }
        assert_eq!(
            build_search_url(&params(base, "x", &[], 25, MAX_OFFSET + 1)).err(),
            Some("offset exceeds the paged search window"),
            "base {base:?}"
        );
        let too_many: Vec<u32> = (0..(MAX_CATEGORIES as u32 + 1)).collect();
        assert_eq!(
            build_search_url(&params(base, "x", &too_many, 25, 0)).err(),
            Some("too many categories (max 16)"),
            "base {base:?}"
        );
    }
}

#[test]
fn cap_boundaries_still_build_on_saved_endpoints() {
    let sixteen: Vec<u32> = (0..MAX_CATEGORIES as u32).collect();
    let url = build_search_url(&params(
        "https://news.example.com/api/",
        &"x".repeat(200),
        &sixteen,
        MAX_LIMIT,
        MAX_OFFSET,
    ))
    .expect("at-cap inputs on a saved endpoint must build");
    assert!(
        url.starts_with("https://news.example.com/api?t=music&o=json&q="),
        "{url}"
    );
    assert!(url.contains("&limit=100&offset=10000"), "{url}");
    assert!(!url.contains("/api/api"), "{url}");
    assert_eq!(
        url.split('&')
            .filter_map(|param| param.strip_prefix("cat="))
            .collect::<Vec<_>>(),
        ["0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15"],
        "{url}"
    );
}
