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
        url: "/v1/match?isrc=ZZNNT2600001".into(),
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
    let hit = get(&s, "https://source.test/v1/match?isrc=ZZNNT2600002");
    assert_eq!(hit.status, 200);
    let expected = json!({ "items": [{
        "track_id": "trk-2", "isrc": "ZZNNT2600002", "upc": DEFAULT_UPC,
        "title": "Second Wind", "version": null, "artists": [{ "name": "Stub Artist" }],
        "album": { "id": "alb-1", "title": "Stub Album" },
        "disc_number": 1, "track_number": 2, "duration": 2,
    }]});
    assert_eq!(hit.json(), expected, "the complete wire shape");

    let mut config = StubConfig::with_default_catalogue(KEY);
    config.catalogue[1].duration_ms = u32::MAX;
    let long = get(&MusicSourceStub::new(config), "/v1/match?isrc=ZZNNT2600002");
    assert_eq!(
        long.json()["items"][0]["duration"],
        4_294_967,
        "rounds without overflow"
    );

    let mut config = StubConfig::with_default_catalogue(KEY);
    let template = config.catalogue[0].clone();
    config.catalogue = (0..11).map(|_| template.clone()).collect();
    let many = get(
        &MusicSourceStub::new(config),
        &format!("/v1/match?upc={DEFAULT_UPC}"),
    );
    assert_eq!(
        many.json()["items"].as_array().unwrap().len(),
        10,
        "default limit"
    );

    let album = get(&s, &format!("/v1/match?upc={DEFAULT_UPC}")).json();
    let ids: Vec<_> = album["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["track_id"].clone())
        .collect();
    assert_eq!(ids, ["trk-1", "trk-2"]);
    let one = get(&s, &format!("/v1/match?upc={DEFAULT_UPC}&limit=1")).json();
    assert_eq!(one["items"].as_array().unwrap().len(), 1);
    let max = get(&s, &format!("/v1/match?upc={DEFAULT_UPC}&limit=50"));
    assert_eq!(
        (max.status, max.json()["items"].as_array().unwrap().len()),
        (200, 2)
    );

    let by_name = get(&s, "/v1/match?artist=stub+artist&title=Lone%20Single").json();
    assert_eq!(by_name["items"][0]["track_id"], "trk-3");
    assert!(by_name["items"][0]["upc"].is_null());

    assert_eq!(
        get(&s, "/v1/match?isrc=ZZNNT2699999").json(),
        json!({ "items": [] })
    );
}

#[test]
fn errors_carry_code_and_message() {
    let s = stub();
    for (url, status, code) in [
        ("/v1/match?artist=only", 400, "invalid_match_query"),
        (
            "/v1/match?isrc=ZZNNT2600001&limit=51",
            400,
            "invalid_pagination",
        ),
        (
            "/v1/match?isrc=ZZNNT2600001&limit=",
            400,
            "invalid_pagination",
        ),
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
    let hit = get(&s, "/v1/match?artist=100%+Artist&title=Lone+Single").json();
    assert_eq!(hit["items"][0]["track_id"], "trk-3");
    // Non-UTF-8 input and `://` inside a relative query are served, not lost.
    assert_eq!(
        get(&s, "/v1/match?artist=%FF&title=%C3").json(),
        json!({ "items": [] })
    );
    assert_eq!(
        get(&s, "/v1/match?artist=Stub+Artist&title=Mix://Live").status,
        200
    );
}

#[test]
fn crcs_match_the_published_check_values() {
    // CRC-8 (poly 0x07) and CRC-16/UMTS (poly 0x8005), both over "123456789".
    assert_eq!(flac::crc8(b"123456789"), 0xF4);
    assert_eq!(flac::crc16(b"123456789"), 0xFEE8);
}

/// Walks the whole stream: STREAMINFO then the last-block Vorbis comment,
/// and exactly 22 frames with fixed header and subframe bytes, frame
/// numbers, CRC-8 and CRC-16, so a stream without audio cannot pass.
#[test]
fn synthetic_flac_parses_end_to_end() {
    let s = stub();
    let flac = &s.config.catalogue[1].flac;
    assert_eq!(&flac[..4], b"fLaC");
    let be = |b: &[u8]| b.iter().fold(0u64, |n, x| n << 8 | u64::from(*x));
    let le = |b: &[u8]| u32::from_le_bytes(b.try_into().unwrap()) as usize;
    let (mut at, mut total, mut tags, mut kinds) = (4, 0, Vec::new(), Vec::new());
    loop {
        let (last, kind, len) = (
            flac[at] & 0x80 != 0,
            flac[at] & 0x7F,
            be(&flac[at + 1..at + 4]) as usize,
        );
        let block = &flac[at + 4..at + 4 + len];
        kinds.push((kind, last));
        if kind == 0 {
            assert_eq!(len, 34);
            assert_eq!(
                (be(&block[..2]), be(&block[2..4])),
                (4096, 4096),
                "block sizes"
            );
            total = be(&block[10..18]) & 0xF_FFFF_FFFF;
            // 20-bit rate, 3-bit channels-1 (mono = 0), 5-bit bps-1 (16-bit = 15).
            assert_eq!(be(&block[10..13]) >> 4, 44_100);
            assert_eq!((be(&block[10..13]) & 0xF) >> 1, 0, "channels - 1");
            assert_eq!(
                ((be(&block[12..14]) >> 4) & 0x1F),
                15,
                "bits per sample - 1"
            );
        } else if kind == 4 {
            let mut p = 4 + le(&block[..4]);
            for _ in 0..le(&block[p..p + 4]) {
                let n = le(&block[p + 4..p + 8]);
                tags.push(String::from_utf8(block[p + 8..p + 8 + n].to_vec()).unwrap());
                p += 4 + n;
            }
            assert_eq!(p + 4, len, "comment block is fully consumed");
        }
        at += 4 + len;
        if last {
            break;
        }
    }
    assert_eq!(
        kinds,
        [(0, false), (4, true)],
        "STREAMINFO, then the last-block comment"
    );
    let frame = 6 + 1 + 4096 * 2 + 2;
    assert_eq!(flac.len() - at, 22 * frame, "exactly 22 full frames");
    assert_eq!(total, 22 * 4096, "STREAMINFO sample count");
    for (n, f) in flac[at..].chunks(frame).enumerate() {
        // Sync + fixed blocking, block 4096 / 44.1 kHz, mono / 16-bit / reserved 0.
        assert_eq!(&f[..4], &[0xFF, 0xF8, 0xC9, 0x08]);
        assert_eq!(
            (f[4] as usize, f[6]),
            (n, 0x02),
            "frame number, VERBATIM subframe"
        );
        assert_eq!(f[5], flac::crc8(&f[..5]));
        assert_eq!(be(&f[frame - 2..]) as u16, flac::crc16(&f[..frame - 2]));
    }
    let expected = [
        "ISRC=ZZNNT2600002",
        "TITLE=Second Wind",
        "ARTIST=Stub Artist",
        "ALBUM=Stub Album",
    ];
    assert!(
        expected.iter().all(|e| tags.contains(&e.to_string())),
        "{tags:?}"
    );
    assert!(["DISCNUMBER=1", "TRACKNUMBER=2", "BARCODE=000000026123"]
        .iter()
        .all(|e| tags.contains(&e.to_string())));
}
