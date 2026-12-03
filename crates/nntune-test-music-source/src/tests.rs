use super::*;

const KEY: &str = "test-key";

fn stub() -> MusicSourceStub {
    MusicSourceStub::new(StubConfig::with_default_catalogue(KEY))
}

fn get(s: &MusicSourceStub, url: &str) -> Response {
    let headers = vec![("Authorization".into(), format!("Bearer {KEY}"))];
    let request = Request {
        method: "GET".into(),
        url: url.into(),
        headers,
        body: Vec::new(),
    };
    s.handle(&request, 0)
}

#[test]
fn rejects_missing_or_unknown_key() {
    let s = stub();
    let mut r = Request {
        method: "GET".into(),
        url: "/v1/search?isrc=ZZNNT2600001".into(),
        ..Default::default()
    };
    assert_eq!(s.handle(&r, 0).status, 401);
    r.headers
        .push(("authorization".into(), "Bearer wrong".into()));
    let unknown = s.handle(&r, 0);
    assert_eq!(
        (unknown.status, unknown.json()["error"].as_str()),
        (401, Some("unauthorized"))
    );
    let seen = s.seen();
    assert_eq!(seen.len(), 2, "rejected requests are still logged");
    assert!(seen
        .iter()
        .all(|seen| !seen.authorized && seen.url.contains("isrc=")));
}

#[test]
fn search_by_isrc_upc_and_artist_title() {
    let s = stub();
    let hit = get(&s, "https://source.test/v1/search?isrc=ZZNNT2600002").json();
    assert_eq!(hit["results"].as_array().unwrap().len(), 1);
    let track = &hit["results"][0];
    assert_eq!(
        (
            track["source_id"].as_str(),
            track["album_source_id"].as_str()
        ),
        (Some("trk-2"), Some("alb-1"))
    );
    assert_eq!(track["upc"], DEFAULT_UPC);
    assert_eq!(
        (
            track["disc_number"].as_u64(),
            track["track_number"].as_u64()
        ),
        (Some(1), Some(2))
    );
    assert_eq!(track["duration_ms"], 2043);

    let album = get(&s, &format!("/v1/search?upc={DEFAULT_UPC}")).json();
    assert_eq!(album["results"].as_array().unwrap().len(), 2);

    let by_name = get(&s, "/v1/search?artist=stub+artist&title=Lone%20Single").json();
    assert_eq!(by_name["results"][0]["source_id"], "trk-3");
    assert!(by_name["results"][0]["upc"].is_null());

    assert_eq!(
        get(&s, "/v1/search?isrc=ZZNNT2699999").json()["results"],
        json!([])
    );
    assert_eq!(get(&s, "/v1/search?artist=only").status, 400);
    assert_eq!(get(&s, "/v1/unknown").status, 404);
}

#[test]
fn decode_keeps_invalid_escapes_and_never_panics() {
    assert_eq!(decode("a%2Bb+c%zz%"), "a+b c%zz%");
    assert_eq!(decode("%C3%A9%e"), "é%e");
    assert_eq!(decode("%FF"), "\u{FFFD}");
    assert_eq!(decode("%+F%-1"), "% F%-1", "a sign is not a hex digit");
    // Through the router: a malformed escape is not decoded into a match.
    let s = stub();
    let r = get(&s, "/v1/search?artist=Stub%+Artist&title=Lone+Single");
    assert_eq!(r.json()["results"], json!([]));
}
