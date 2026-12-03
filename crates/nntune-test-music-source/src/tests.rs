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
    let hit = get(&s, "https://source.test/v1/search?isrc=ZZNNT2600002");
    assert_eq!(hit.status, 200);
    let expected = json!({ "results": [{
        "source_id": "trk-2", "album_source_id": "alb-1", "kind": "track",
        "isrc": "ZZNNT2600002", "upc": DEFAULT_UPC, "artist": "Stub Artist",
        "title": "Second Wind", "album": "Stub Album",
        "disc_number": 1, "track_number": 2, "duration_ms": 2043,
    }]});
    assert_eq!(hit.json(), expected, "the complete wire shape");

    let album = get(&s, &format!("/v1/search?upc={DEFAULT_UPC}")).json();
    let ids: Vec<_> = album["results"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["source_id"].clone())
        .collect();
    assert_eq!(ids, ["trk-1", "trk-2"]);

    let by_name = get(&s, "/v1/search?artist=stub+artist&title=Lone%20Single").json();
    assert_eq!(by_name["results"][0]["source_id"], "trk-3");
    assert!(by_name["results"][0]["upc"].is_null());

    assert_eq!(
        get(&s, "/v1/search?isrc=ZZNNT2699999").json(),
        json!({ "results": [] })
    );
}

#[test]
fn errors_carry_code_and_message() {
    let s = stub();
    for (url, status, code) in [
        ("/v1/search?artist=only", 400, "bad_query"),
        ("/v1/unknown", 404, "not_found"),
    ] {
        let r = get(&s, url);
        assert_eq!(
            (r.status, r.json()["error"].as_str()),
            (status, Some(code)),
            "{url}"
        );
        assert!(
            r.json()["message"].as_str().is_some_and(|m| !m.is_empty()),
            "{url}"
        );
        assert_eq!(header(&r.headers, "content-type"), Some("application/json"));
    }
}

#[test]
fn decode_keeps_invalid_escapes_and_never_panics() {
    assert_eq!(decode("a%2Bb+c%zz%"), "a+b c%zz%");
    assert_eq!(decode("%C3%A9%e"), "é%e");
    assert_eq!(decode("%FF"), "\u{FFFD}");
    assert_eq!(decode("%+F%-1"), "% F%-1", "a sign is not a hex digit");

    // Through the router: "100%+Artist" must decode to "100% Artist" (a
    // sign-accepting decoder would read "%+A" as a newline and miss).
    let mut config = StubConfig::with_default_catalogue(KEY);
    config.catalogue[2].artist = "100% Artist".into();
    let s = MusicSourceStub::new(config);
    let hit = get(&s, "/v1/search?artist=100%+Artist&title=Lone+Single").json();
    assert_eq!(hit["results"][0]["source_id"], "trk-3");
    // Non-UTF-8 input and `://` inside a relative query are served, not lost.
    assert_eq!(
        get(&s, "/v1/search?artist=%FF&title=%C3").json(),
        json!({ "results": [] })
    );
    assert_eq!(
        get(&s, "/v1/search?artist=Stub+Artist&title=Mix://Live").status,
        200
    );
}
