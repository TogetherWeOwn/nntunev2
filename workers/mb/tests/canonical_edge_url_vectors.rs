use nntune_mb::canonical_edge_url;

fn assert_canonical(raw: &str, expected: &str) {
    assert_eq!(canonical_edge_url(raw), expected, "raw url {raw:?}");
}

fn assert_group(raw_spellings: &[&str], canonical: &str) {
    for raw in raw_spellings {
        assert_canonical(raw, canonical);
    }
    assert_canonical(canonical, canonical);
}

#[test]
fn q_case_and_whitespace_spellings_share_one_edge_key() {
    assert_group(
        &[
            "https://mb.test/v1/mb/search?q=Blue+Monday&type=release",
            "https://mb.test/v1/mb/search?q=BLUE+MONDAY&type=release",
            "https://mb.test/v1/mb/search?q=blue+monday&type=release",
            "https://mb.test/v1/mb/search?q=++Blue+++Monday++&type=release",
            "https://mb.test/v1/mb/search?q=%20Blue%20%20%20Monday%09&type=release",
            "https://mb.test/v1/mb/search?q=%62lue%20monday&type=release",
            "https://mb.test/v1/mb/search?q=Blue%E2%80%8AMonday&type=release",
        ],
        "https://mb.test/v1/mb/search?q=blue+monday&type=release&limit=25&offset=0",
    );
    assert_canonical(
        "https://mb.test/v1/mb/search?q=Blue%E2%80%8BMonday&type=release",
        "https://mb.test/v1/mb/search?q=blue%E2%80%8Bmonday&type=release&limit=25&offset=0",
    );
    assert_group(
        &[
            "https://mb.test/v1/mb/search?q=CAF%C3%89+M%C3%BCnchen&type=release",
            "https://mb.test/v1/mb/search?q=Caf%C3%A9%20M%C3%BCnchen&type=release",
        ],
        "https://mb.test/v1/mb/search?q=caf%C3%A9+m%C3%BCnchen&type=release&limit=25&offset=0",
    );
}

#[test]
fn parameter_order_and_unknown_params_share_one_edge_key() {
    assert_group(
        &[
            "https://mb.test/v1/mb/search?type=artist&offset=20&limit=10&q=blue+monday",
            "https://mb.test/v1/mb/search?offset=20&q=Blue+Monday&limit=10&type=artist",
            "https://mb.test/v1/mb/search?q=blue+monday&type=artist&limit=10&offset=20&utm=x&debug=1",
            "https://mb.test/v1/mb/search?foo=bar&q=blue+monday&type=artist&limit=10&offset=20",
        ],
        "https://mb.test/v1/mb/search?q=blue+monday&type=artist&limit=10&offset=20",
    );
}

#[test]
fn limit_forms_share_the_effective_limit_edge_key() {
    assert_group(
        &[
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=abc",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=-5",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=25",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=26",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=1000",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=4294967295",
        ],
        "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=25&offset=0",
    );
    assert_group(
        &[
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=10",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=010",
            "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=00010",
        ],
        "https://mb.test/v1/mb/search?q=blue+monday&type=recording&limit=10&offset=0",
    );
}

#[test]
fn host_and_scheme_carry_over_to_the_canonical_key() {
    assert_canonical(
        "https://mb-staging.test/v1/mb/search?q=Blue+Monday&type=artist",
        "https://mb-staging.test/v1/mb/search?q=blue+monday&type=artist&limit=25&offset=0",
    );
    assert_canonical(
        "http://localhost:8787/v1/mb/search?q=Blue+Monday&type=artist&limit=010",
        "http://localhost:8787/v1/mb/search?q=blue+monday&type=artist&limit=10&offset=0",
    );
}

#[test]
fn encoding_hostiles_in_q_never_merge_distinct_searches() {
    assert_group(
        &["https://mb.test/v1/mb/search?q=a%2Bb&type=artist"],
        "https://mb.test/v1/mb/search?q=a%2Bb&type=artist&limit=25&offset=0",
    );
    assert_group(
        &["https://mb.test/v1/mb/search?q=a+b&type=artist"],
        "https://mb.test/v1/mb/search?q=a+b&type=artist&limit=25&offset=0",
    );
    assert_ne!(
        canonical_edge_url("https://mb.test/v1/mb/search?q=a%2Bb&type=artist"),
        canonical_edge_url("https://mb.test/v1/mb/search?q=a+b&type=artist"),
        "\"a+b\" and \"a b\" are different searches and must key apart"
    );
    assert_canonical(
        "https://mb.test/v1/mb/search?q=ac%2Fdc%3F&type=artist",
        "https://mb.test/v1/mb/search?q=ac%2Fdc%3F&type=artist&limit=25&offset=0",
    );
    assert_canonical(
        "https://mb.test/v1/mb/search?q=a%26limit%3D1&type=artist&limit=10",
        "https://mb.test/v1/mb/search?q=a%26limit%3D1&type=artist&limit=10&offset=0",
    );
}

#[test]
fn unserved_requests_are_returned_unchanged() {
    let long_q = "a".repeat(101);
    let unchanged: Vec<String> = vec![
        "https://mb.test/healthz".to_string(),
        "https://mb.test/v1/mb/artist/123E4567-E89B-12D3-A456-426614174000".to_string(),
        "https://mb.test/v1/mb/release/123e4567-e89b-12d3-a456-426614174000/recordings".to_string(),
        "https://mb.test/v1/mb/search/?q=blue+monday&type=artist".to_string(),
        "https://mb.test/v1/mb/searchx?q=blue+monday&type=artist".to_string(),
        "not a url".to_string(),
        String::new(),
        "https://mb.test/v1/mb/search?q=%FF%FE&type=artist".to_string(),
        "https://mb.test/v1/mb/search?type=artist".to_string(),
        "https://mb.test/v1/mb/search?q=&type=artist".to_string(),
        "https://mb.test/v1/mb/search?q=++&type=artist".to_string(),
        "https://mb.test/v1/mb/search?q=x&type=artist".to_string(),
        "https://mb.test/v1/mb/search?q=+x+&type=artist".to_string(),
        format!("https://mb.test/v1/mb/search?q={long_q}&type=artist"),
        "https://mb.test/v1/mb/search?q=ok%07query&type=artist".to_string(),
        "https://mb.test/v1/mb/search?q=blue+monday".to_string(),
        "https://mb.test/v1/mb/search?q=blue+monday&type=track".to_string(),
        "https://mb.test/v1/mb/search?q=blue+monday&type=ARTIST".to_string(),
        "https://mb.test/v1/mb/search?q=blue+monday&type=artist&limit=0".to_string(),
        "https://mb.test/v1/mb/search?q=blue+monday&type=artist&limit=00".to_string(),
        "https://mb.test/v1/mb/search?q=blue+monday&type=artist&offset=1001".to_string(),
        "https://mb.test/v1/mb/search?q=blue+monday&type=artist&offset=4294967295".to_string(),
        "https://mb.test/v1/mb/search?q=ab&type=artist&q=zzzz".to_string(),
        "https://mb.test/v1/mb/search?q=ab&%71=zz&type=artist".to_string(),
        "https://mb.test/v1/mb/search?q=ab&type=artist&offset=0&offset=1001".to_string(),
        "https://mb.test/v1/mb/search?q=ab&type=artist&limit=10&limit=0".to_string(),
        "https://mb.test/v1/mb/search?q=ab&type=artist&type=release".to_string(),
    ];
    for raw in &unchanged {
        let expected = raw.clone();
        assert_canonical(raw, &expected);
    }
}

#[test]
fn boundary_spellings_just_inside_the_served_set_do_canonicalize() {
    assert_canonical(
        "https://mb.test/v1/mb/search?q=AB&type=artist",
        "https://mb.test/v1/mb/search?q=ab&type=artist&limit=25&offset=0",
    );
    let q100 = "A".repeat(100);
    assert_canonical(
        &format!("https://mb.test/v1/mb/search?q={q100}&type=artist"),
        &format!(
            "https://mb.test/v1/mb/search?q={}&type=artist&limit=25&offset=0",
            "a".repeat(100)
        ),
    );
    assert_canonical(
        &format!("https://mb.test/v1/mb/search?q=+{q100}+&type=artist"),
        &format!(
            "https://mb.test/v1/mb/search?q={}&type=artist&limit=25&offset=0",
            "a".repeat(100)
        ),
    );
    assert_canonical(
        "https://mb.test/v1/mb/search?q=ab&type=artist&limit=1",
        "https://mb.test/v1/mb/search?q=ab&type=artist&limit=1&offset=0",
    );
}

#[test]
fn distinct_searches_stay_distinct() {
    let base = canonical_edge_url(
        "https://mb.test/v1/mb/search?q=blue+monday&type=artist&limit=10&offset=20",
    );
    for other in [
        "https://mb.test/v1/mb/search?q=blue+tuesday&type=artist&limit=10&offset=20",
        "https://mb.test/v1/mb/search?q=blue+monday&type=release&limit=10&offset=20",
        "https://mb.test/v1/mb/search?q=blue+monday&type=artist&limit=11&offset=20",
        "https://mb.test/v1/mb/search?q=blue+monday&type=artist&limit=10&offset=21",
        "https://other.test/v1/mb/search?q=blue+monday&type=artist&limit=10&offset=20",
    ] {
        assert_ne!(canonical_edge_url(other), base, "{other:?} must key apart");
    }
}
