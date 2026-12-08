//! The library sync Symfonium and DSub run: `search3` with the literal query `""`, paged per type.

use nntune_subsonic::{MemStore, SubsonicApp};

const KEY: &str = "apiKey=test-key-1&v=1.16.1&c=symfonium&f=json";

fn search3(query: &str) -> String {
    let app = SubsonicApp::new(MemStore::seeded());
    let res = app.handle("GET", "/rest/search3", &format!("{KEY}&{query}"), "");
    String::from_utf8(res.body).unwrap()
}

#[test]
fn quoted_empty_query_matches_everything_like_an_empty_one() {
    let counts = "artistCount=500&albumCount=500&songCount=500";
    let all = search3(&format!("query=&{counts}"));
    assert!(all.contains("\"so-1\""), "{all}");
    for query in ["%22%22", "%20%22%22%20", "%22"] {
        assert_eq!(search3(&format!("query={query}&{counts}")), all, "{query}");
    }
    assert!(!search3(&format!("query=%22nothing%22&{counts}")).contains("so-1"));
}

#[test]
fn each_result_type_pages_on_its_own_offset() {
    let at = |offsets: &str| {
        search3(&format!(
            "query=%22%22&artistCount=500&albumCount=500&songCount=500&{offsets}"
        ))
    };
    let first = at("songOffset=0");
    assert!(
        first.contains("\"so-1\"") && first.contains("\"artist\":[{"),
        "{first}"
    );
    let past_songs = at("songOffset=1");
    assert!(!past_songs.contains("\"so-1\""), "{past_songs}");
    assert!(past_songs.contains("\"artist\":[{"), "{past_songs}");
    let past_artists = at("artistOffset=1");
    assert!(past_artists.contains("\"artist\":[]"), "{past_artists}");
    assert!(past_artists.contains("\"so-1\""), "{past_artists}");
}

#[test]
fn scan_status_is_a_subsonic_document() {
    let app = SubsonicApp::new(MemStore::seeded());
    let res = app.handle("GET", "/rest/getScanStatus", KEY, "");
    assert_eq!(res.status, 200);
    let text = String::from_utf8(res.body).unwrap();
    assert!(
        text.contains("\"scanStatus\":{\"scanning\":false,\"count\":1}"),
        "{text}"
    );
}
