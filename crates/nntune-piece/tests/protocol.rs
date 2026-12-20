use nntune_piece::{
    open_piece, seal_piece, Agreement, Epoch, Error, Header, PieceGeometry, PieceIndex, PieceKey,
    PieceOpener, PieceSealer, PieceSlot, PlayId, PublicKey, SealedPiece, SharedSecret, TrackId,
    TransportKey, SUBCHUNK_BYTES, TAG_BYTES,
};
use serde_json::Value;

const SEALED_CHUNK: usize = SUBCHUNK_BYTES + TAG_BYTES;

fn vectors() -> Value {
    serde_json::from_str(include_str!("../vectors.json")).unwrap()
}

fn unhex(v: &Value) -> Vec<u8> {
    hex(v.as_str().unwrap())
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

fn arr<const N: usize>(v: &Value) -> [u8; N] {
    unhex(v).try_into().unwrap()
}

fn num(v: &Value) -> u64 {
    v.as_u64().unwrap()
}

fn pattern(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 7 + 3) as u8).collect()
}

struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn bytes<const N: usize>(&mut self) -> [u8; N] {
        std::array::from_fn(|_| self.next() as u8)
    }
}

fn slot<'a>(play: &'a str, epoch: u64, piece: u32) -> PieceSlot<'a> {
    PieceSlot {
        play_id: PlayId::new(play.as_bytes()).unwrap(),
        epoch: Epoch(epoch),
        piece: PieceIndex(piece),
    }
}

fn vector_slot(v: &Value) -> PieceSlot<'_> {
    slot(
        v["play_id"].as_str().unwrap(),
        num(&v["epoch"]),
        num(&v["piece"]) as u32,
    )
}

fn transport(v: &Value) -> TransportKey {
    let a = &v["agreement"];
    TransportKey::from_bytes(arr(&a["transport"]))
}

fn engine_open(
    transport: &TransportKey,
    expected: &PieceSlot<'_>,
    bytes: &[u8],
) -> Result<Vec<u8>, Error> {
    let piece = SealedPiece::parse(bytes)?;
    open_piece(bytes, &piece.key_for(transport, expected)?)
}

#[test]
fn geometry_matches_vectors_and_tiles_the_track() {
    for case in vectors()["geometry"].as_array().unwrap() {
        let (total, ms) = (num(&case["plaintext_bytes"]), num(&case["duration_ms"]));
        let g = PieceGeometry::new(total, ms).unwrap();
        assert_eq!(u64::from(g.piece_count()), num(&case["piece_count"]));
        for r in case["ranges"].as_array().unwrap() {
            let range = g.piece_range(PieceIndex(num(&r[0]) as u32)).unwrap();
            assert_eq!((range.start, range.end), (num(&r[1]), num(&r[2])));
        }
        assert_eq!(
            g.piece_range(PieceIndex(num(&case["first_out_of_range"]) as u32)),
            None
        );
        assert_eq!(g.piece_range(PieceIndex(u32::MAX)), None);
        for p in case["audio_ms"].as_array().unwrap() {
            assert_eq!(g.audio_ms(num(&p[0])), num(&p[1]));
        }
        let mut next = 0;
        for n in 0..g.piece_count().min(1000) {
            let r = g.piece_range(PieceIndex(n)).unwrap();
            assert_eq!(r.start, next);
            assert!(r.end > r.start);
            next = r.end;
        }
        if g.piece_count() <= 1000 {
            assert_eq!(next, total);
        }
    }
    for pair in vectors()["geometry_invalid"].as_array().unwrap() {
        assert_eq!(
            PieceGeometry::new(num(&pair[0]), num(&pair[1])),
            Err(Error::BadGeometry)
        );
    }
}

#[test]
fn key_agreement_matches_vectors() {
    let v = vectors();
    let a = &v["agreement"];
    let (client_secret, server_secret): ([u8; 32], [u8; 32]) =
        (arr(&a["client_scalar"]), arr(&a["server_scalar"]));
    let client_pub = PublicKey::from_secret(&client_secret).unwrap();
    let server_pub = PublicKey::from_secret(&server_secret).unwrap();
    assert_eq!(client_pub.as_bytes().as_slice(), unhex(&a["client_pub"]));
    assert_eq!(server_pub.as_bytes().as_slice(), unhex(&a["server_pub"]));

    let play = a["play_id"].as_str().unwrap().as_bytes();
    let track = a["track_id"].as_str().unwrap().as_bytes();
    let binding = Agreement {
        play_id: PlayId::new(play).unwrap(),
        epoch: Epoch(num(&a["epoch"])),
        track_id: TrackId::new(track).unwrap(),
        client_pub: &client_pub,
        server_pub: &server_pub,
    };
    let expected: [u8; 32] = arr(&a["transport"]);
    let from_client = SharedSecret::agree(&client_secret, &server_pub).unwrap();
    let from_server = SharedSecret::agree(&server_secret, &client_pub).unwrap();
    let from_bytes = SharedSecret::from_bytes(arr(&a["shared"]));
    for shared in [from_client, from_server, from_bytes] {
        assert_eq!(
            TransportKey::derive(&shared, &binding).unwrap().as_bytes(),
            &expected
        );
    }

    let mut other = binding;
    other.epoch = Epoch(num(&a["epoch"]) + 1);
    let shared = SharedSecret::from_bytes(arr(&a["shared"]));
    assert_ne!(
        TransportKey::derive(&shared, &other).unwrap().as_bytes(),
        &expected
    );
}

#[test]
fn hostile_public_keys_and_secrets_are_refused() {
    let v = vectors();
    let good = unhex(&v["agreement"]["server_pub"]);
    assert!(PublicKey::parse(&good).is_ok());

    let mut off_curve = good.clone();
    off_curve[64] ^= 1;
    let mut wrong_tag = good.clone();
    wrong_tag[0] = 5;
    let cases = [
        off_curve,
        wrong_tag,
        vec![0],
        good[..33].to_vec(),
        good[..64].to_vec(),
        [good.clone(), vec![0]].concat(),
        vec![4; 65],
        vec![],
    ];
    for bad in cases {
        assert_eq!(PublicKey::parse(&bad), Err(Error::BadKey), "{bad:?}");
    }

    let peer = PublicKey::parse(&good).unwrap();
    let order = hex("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
    for bad in [[0; 32], order.try_into().unwrap(), [0xff; 32]] {
        assert!(PublicKey::from_secret(&bad).is_err());
        assert!(SharedSecret::agree(&bad, &peer).is_err());
    }
}

#[test]
fn piece_key_matches_vector() {
    let v = vectors();
    let k = &v["piece_key"];
    let key = PieceKey::derive(&transport(&v), &vector_slot(k), &arr(&k["salt"])).unwrap();
    assert_eq!(key.as_bytes().as_slice(), unhex(&k["derived"]));
    let other = PieceKey::derive(&transport(&v), &slot("x", 3, 2), &arr(&k["salt"])).unwrap();
    assert_ne!(other.as_bytes(), key.as_bytes());
}

fn sealed_header(v: &Value) -> Header<'_> {
    let h = &v["sealed_header"];
    Header {
        slot: vector_slot(h),
        salt: arr(&v["piece_key"]["salt"]),
        expires_at: num(&h["expires_at"]),
    }
}

fn vector_key(v: &Value) -> PieceKey {
    let k = &v["piece_key"];
    PieceKey::derive(&transport(v), &vector_slot(k), &arr(&k["salt"])).unwrap()
}

#[test]
fn sealed_vectors_are_reproduced_and_open_one_subchunk_at_a_time() {
    let v = vectors();
    let key = vector_key(&v);
    for s in v["sealed"].as_array().unwrap() {
        let (len, bytes) = (num(&s["plaintext_len"]) as usize, unhex(&s["sealed"]));
        assert_eq!(
            seal_piece(&sealed_header(&v), &key, &pattern(len)).unwrap(),
            bytes
        );
        assert_eq!(open_piece(&bytes, &key).unwrap(), pattern(len));
        assert_eq!(
            engine_open(&transport(&v), &vector_slot(&v["piece_key"]), &bytes).unwrap(),
            pattern(len)
        );

        let piece = SealedPiece::parse(&bytes).unwrap();
        assert_eq!(*piece.header(), sealed_header(&v));
        assert_eq!(
            piece.subchunk_count() as usize,
            len.div_ceil(SUBCHUNK_BYTES).max(1)
        );
        for i in 0..piece.subchunk_count() {
            let at = i as usize * SUBCHUNK_BYTES;
            let want = &pattern(len)[at..len.min(at + SUBCHUNK_BYTES)];
            assert_eq!(piece.open_subchunk(&key, i).unwrap(), want);
        }
        assert_eq!(
            piece.open_subchunk(&key, piece.subchunk_count()),
            Err(Error::OutOfRange)
        );
    }
}

#[test]
fn negative_vectors_are_all_refused() {
    let v = vectors();
    let expected = vector_slot(&v["piece_key"]);
    let transport = transport(&v);
    let two_full = unhex(
        v["sealed"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["name"] == "two_full")
            .unwrap()
            .get("sealed")
            .unwrap(),
    );
    let head = num(&v["sealed_header"]["header_len"]) as usize;
    assert!(engine_open(&transport, &expected, &two_full).is_ok());

    for case in v["negative"].as_array().unwrap() {
        let name = case["name"].as_str().unwrap();
        let mut bytes = two_full.clone();
        match case["op"].as_str().unwrap() {
            "expect_slot" => {
                let wrong = vector_slot(case);
                assert_eq!(
                    SealedPiece::parse(&bytes)
                        .unwrap()
                        .key_for(&transport, &wrong)
                        .err(),
                    Some(Error::WrongPiece),
                    "{name}"
                );
                let key =
                    PieceKey::derive(&transport, &wrong, &arr(&v["piece_key"]["salt"])).unwrap();
                assert_eq!(open_piece(&bytes, &key), Err(Error::Auth), "{name}");
                continue;
            }
            "flip" => bytes[num(&case["at"]) as usize] ^= 1,
            "truncate" => bytes.truncate(num(&case["len"]) as usize),
            "append" => bytes.extend(unhex(&case["hex"])),
            "swap_chunks" => {
                let (a, b) = bytes[head..].split_at_mut(SEALED_CHUNK);
                a.swap_with_slice(b);
            }
            op => panic!("unknown op {op}"),
        }
        assert!(
            engine_open(&transport, &expected, &bytes).is_err(),
            "{name}"
        );
    }
}

fn fresh(rng: &mut Rng) -> (PieceKey, Header<'static>) {
    let key = PieceKey::derive(
        &TransportKey::from_bytes(rng.bytes()),
        &slot("p", 1, 1),
        &rng.bytes(),
    )
    .unwrap();
    let header = Header {
        slot: slot("p", 1, 1),
        salt: rng.bytes(),
        expires_at: rng.next(),
    };
    (key, header)
}

#[test]
fn round_trips_across_lengths_and_empty_plaintext_seals_one_empty_subchunk() {
    let mut rng = Rng(7);
    let edges = [
        0,
        1,
        15,
        16,
        17,
        SUBCHUNK_BYTES - 1,
        SUBCHUNK_BYTES,
        SUBCHUNK_BYTES + 1,
        2 * SUBCHUNK_BYTES,
        3 * SUBCHUNK_BYTES + 5,
    ];
    let randoms = (0..25)
        .map(|_| (rng.next() % 70_000) as usize)
        .collect::<Vec<_>>();
    for len in edges.into_iter().chain(randoms) {
        let (key, header) = fresh(&mut rng);
        let plain: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        let sealed = seal_piece(&header, &key, &plain).unwrap();
        assert_eq!(open_piece(&sealed, &key).unwrap(), plain, "len {len}");
        let piece = SealedPiece::parse(&sealed).unwrap();
        assert_eq!(
            piece.subchunk_count() as usize,
            len.div_ceil(SUBCHUNK_BYTES).max(1)
        );
        let head = 39 + header.slot.play_id.as_bytes().len();
        assert_eq!(
            sealed.len() - head,
            len + piece.subchunk_count() as usize * TAG_BYTES
        );
    }
}

#[test]
fn every_single_byte_flip_of_a_sealed_piece_fails_to_open() {
    let mut rng = Rng(11);
    let (key, header) = fresh(&mut rng);
    for len in [0, 100, SUBCHUNK_BYTES + 1] {
        let plain = pattern(len);
        let sealed = seal_piece(&header, &key, &plain).unwrap();
        for at in 0..sealed.len() {
            let mut bad = sealed.clone();
            bad[at] ^= 0x80;
            assert!(open_piece(&bad, &key).is_err(), "len {len} byte {at}");
        }
    }
}

#[test]
fn reordered_truncated_and_spliced_subchunks_are_refused() {
    let mut rng = Rng(13);
    let (key, header) = fresh(&mut rng);
    let plain: Vec<u8> = (0..3 * SUBCHUNK_BYTES).map(|_| rng.next() as u8).collect();
    let sealed = seal_piece(&header, &key, &plain).unwrap();
    let head = sealed.len() - 3 * SEALED_CHUNK;

    for (a, b) in [(0, 1), (0, 2), (1, 2)] {
        let mut bad = sealed.clone();
        for i in 0..SEALED_CHUNK {
            bad.swap(head + a * SEALED_CHUNK + i, head + b * SEALED_CHUNK + i);
        }
        assert_eq!(open_piece(&bad, &key), Err(Error::Auth), "swap {a} {b}");
    }
    assert_eq!(
        open_piece(&sealed[..sealed.len() - SEALED_CHUNK], &key),
        Err(Error::Auth)
    );
    assert_eq!(
        open_piece(&sealed[..head + SEALED_CHUNK], &key),
        Err(Error::Auth)
    );

    let later = Header {
        expires_at: header.expires_at.wrapping_add(1),
        ..header
    };
    let other = seal_piece(&later, &key, &plain).unwrap();
    let spliced = [&other[..head], &sealed[head..]].concat();
    assert_eq!(open_piece(&spliced, &key), Err(Error::Auth));
    let spliced = [&sealed[..head], &other[head..]].concat();
    assert_eq!(open_piece(&spliced, &key), Err(Error::Auth));
}

#[test]
fn hostile_input_is_an_error_not_a_panic() {
    let mut rng = Rng(17);
    let (key, header) = fresh(&mut rng);
    let sealed = seal_piece(&header, &key, &pattern(100)).unwrap();
    for len in 0..sealed.len() {
        assert!(open_piece(&sealed[..len], &key).is_err(), "prefix {len}");
    }
    for _ in 0..200 {
        let junk: Vec<u8> = (0..rng.next() % 200).map(|_| rng.next() as u8).collect();
        let mut with_version = vec![nntune_piece::PROTOCOL_VERSION];
        with_version.extend(&junk);
        let _ = (open_piece(&junk, &key), open_piece(&with_version, &key));
    }
    let mut big_id = sealed.clone();
    big_id[1..3].copy_from_slice(&u16::MAX.to_be_bytes());
    assert!(SealedPiece::parse(&big_id).is_err());
    assert!(SealedPiece::parse(&[2; 80]).is_err());
    assert_eq!(
        seal_piece(&header, &key, &vec![0; (64 << 20) + 1]),
        Err(Error::TooLarge)
    );
    assert_eq!(PlayId::new(&[]), Err(Error::BadId));
    assert_eq!(PlayId::new(&[b'a'; 513]), Err(Error::BadId));
}

#[test]
fn streaming_sealer_and_opener_match_batch_and_reject_truncation() {
    let mut rng = Rng(0x5eed_cafe);
    let key = PieceKey::from_bytes(rng.bytes());
    let header = Header {
        slot: slot("play-stream", 9, 0),
        salt: rng.bytes(),
        expires_at: 1_700_000_000,
    };
    for len in [
        0usize,
        1,
        SUBCHUNK_BYTES - 1,
        SUBCHUNK_BYTES,
        SUBCHUNK_BYTES + 1,
        SUBCHUNK_BYTES * 3 + 77,
    ] {
        let plain = pattern(len);
        let batch = seal_piece(&header, &key, &plain).unwrap();
        let mut sealer = PieceSealer::new(&header, &key, len as u64).unwrap();
        assert_eq!(sealer.sealed_len() as usize, batch.len());
        let mut streamed = Vec::new();
        for chunk in plain.chunks(5_003) {
            sealer.push(chunk, &mut streamed).unwrap();
        }
        sealer.finish(&mut streamed).unwrap();
        assert_eq!(streamed, batch, "len={len}");

        let (parsed, header_len) = Header::parse_prefix(&streamed).unwrap().unwrap();
        assert_eq!(parsed, header);
        let body = &streamed[header_len..];
        let count = body.len().div_ceil(SEALED_CHUNK);
        let mut opener = PieceOpener::new(&streamed[..header_len], &key).unwrap();
        let mut out = Vec::new();
        for i in 0..count {
            let chunk = &body[i * SEALED_CHUNK..body.len().min((i + 1) * SEALED_CHUNK)];
            out.extend_from_slice(&opener.open_next(chunk, i + 1 == count).unwrap());
        }
        assert!(opener.is_finished());
        assert_eq!(out, plain, "len={len}");
        assert_eq!(
            opener.open_next(&[0; TAG_BYTES], true),
            Err(Error::OutOfRange)
        );
    }

    let plain = pattern(SUBCHUNK_BYTES + 100);
    let mut sealer = PieceSealer::new(&header, &key, plain.len() as u64).unwrap();
    let mut out = Vec::new();
    sealer.push(&plain[..100], &mut out).unwrap();
    assert_eq!(sealer.finish(&mut out), Err(Error::Malformed));
}
