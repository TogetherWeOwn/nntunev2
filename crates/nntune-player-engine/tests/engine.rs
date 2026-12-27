mod support;

use nntune_piece::SUBCHUNK_BYTES;
use nntune_player_engine::{Fault, Identity, Session, State, Unit};
use support::*;

const TONE: &[u8] = include_bytes!("../../../fixtures/cc0/player-engine-tone/tone.flac");
const AFTER_FADE: usize = 600;

fn assert_audio_eq(got: &[[f32; 2]], want: &[[f32; 2]], what: &str) {
    assert!(
        got.len() >= want.len().saturating_sub(AFTER_FADE),
        "{what}: got {} of {}",
        got.len(),
        want.len()
    );
    for i in AFTER_FADE..want.len().min(got.len()) {
        assert_eq!(got[i], want[i], "{what}: frame {i}");
    }
}

fn duration_ms(frames: usize, rate: u32) -> u64 {
    (frames as u64 * 1000) / u64::from(rate)
}

#[test]
fn real_flac_in_straddling_pieces_decodes_like_claxon() {
    let want = reference(TONE);
    let server = Server::new();
    for piece_bytes in [3000, 10_000, 16 * 1024, 40_000] {
        let pieces = server.pieces(TONE, piece_bytes);
        let mut s = server.open(duration_ms(want.len(), 44_100), 44_100);
        let run = play(&mut s, &pieces, 0, 10_000);
        assert_eq!(s.state(), State::Ended, "piece size {piece_bytes}");
        assert_eq!(run.out.len(), want.len(), "piece size {piece_bytes}");
        assert_audio_eq(&run.out, &want, "tone");
        assert!(s.stats().false_syncs == 0);
    }
}

#[test]
fn work_units_stay_within_one_subchunk_or_one_frame() {
    let want = reference(TONE);
    let server = Server::new();
    let pieces = server.pieces(TONE, 30_000);
    let mut s = server.open(duration_ms(want.len(), 44_100), 44_100);
    let run = play(&mut s, &pieces, 0, 10_000);
    let stats = s.stats();
    assert!(stats.max_subchunk_bytes <= SUBCHUNK_BYTES);
    assert!(run.max_decoded_samples <= 4608);
    let want_subchunks: u64 = pieces
        .iter()
        .map(|p| (p.len() as u64).div_ceil(16 * 1024 + 16))
        .sum();
    assert_eq!(stats.subchunks_opened, want_subchunks);
    assert_eq!(stats.frames_decoded, 79_380u64.div_ceil(4608));
}

#[test]
fn formats_and_metadata_decode_exactly() {
    let cases = [
        (
            "mono 8-bit",
            Spec {
                channels: 1,
                bits: 8,
                ..Spec::stereo16()
            },
        ),
        (
            "24-bit 96k",
            Spec {
                rate: 96_000,
                bits: 24,
                seconds: 1.5,
                ..Spec::stereo16()
            },
        ),
        (
            "variable blocks",
            Spec {
                blocks: vec![1152, 4096, 576, 2048],
                ..Spec::stereo16()
            },
        ),
        (
            "padding longer than a sub-chunk",
            Spec {
                padding: 40_000,
                ..Spec::stereo16()
            },
        ),
        (
            "unknown total",
            Spec {
                known_total: false,
                ..Spec::stereo16()
            },
        ),
    ];
    for (name, spec) in cases {
        let bytes = flac(&spec);
        let want = reference(&bytes);
        assert_eq!(want.len() as u64, spec.total(), "{name}");
        let server = Server::new();
        let pieces = server.pieces(&bytes, 50_000);
        let mut s = server.open(duration_ms(want.len(), spec.rate), spec.rate);
        let run = play(&mut s, &pieces, 0, 40_000);
        assert_eq!(s.state(), State::Ended, "{name}");
        assert_eq!(run.out.len(), want.len(), "{name}");
        assert_audio_eq(&run.out, &want, name);
    }
}

#[test]
fn seek_discards_to_the_exact_sample_and_reports_the_position() {
    let spec = Spec {
        seconds: 6.0,
        ..Spec::stereo16()
    };
    let bytes = flac(&spec);
    let want = reference(&bytes);
    let server = Server::new();
    let pieces = server.pieces(&bytes, 100_000);
    let mut s = server.open(6000, 44_100);
    s.push_piece(0, pieces[0].clone(), NOW).unwrap();
    s.set_playing(true);
    for _ in 0..40 {
        s.work_unit();
    }
    assert!(s.has_stream_info());

    let target_ms = 3_333.0;
    let target = (target_ms * 44.1) as usize;
    s.seek(target_ms, true).unwrap();
    assert!(!s.seek_ready());
    let run = play(&mut s, &pieces, (target * 4) / 100_000, 20_000);
    assert!(s.seek_ready());
    assert_eq!(run.out.len(), want.len() - target);
    assert_audio_eq(&run.out, &want[target..], "after seek");
}

#[test]
fn a_seek_that_lands_late_asks_for_the_earlier_piece_and_then_lands_exactly() {
    let spec = Spec {
        seconds: 6.0,
        ..Spec::stereo16()
    };
    let bytes = flac(&spec);
    let want = reference(&bytes);
    let server = Server::new();
    let pieces = server.pieces(&bytes, 100_000);
    let mut s = server.open(6000, 44_100);
    s.push_piece(0, pieces[0].clone(), NOW).unwrap();
    for _ in 0..40 {
        s.work_unit();
    }

    s.seek(1_000.0, false).unwrap();
    s.push_piece(2, pieces[2].clone(), NOW).unwrap();
    let mut late = None;
    for _ in 0..200 {
        if s.work_unit() == Unit::Late {
            late = s.late_ms();
            break;
        }
    }
    let late = late.expect("the seek must report landing late");
    assert!(late > 1_150.0);
    assert_eq!(s.work_unit(), Unit::Idle);

    s.seek(1_000.0, false).unwrap();
    let run = play(&mut s, &pieces, 1, 20_000);
    let target = 44_100;
    assert_eq!(run.out.len(), want.len() - target);
    assert_audio_eq(&run.out, &want[target..], "after stepping back");
}

#[test]
fn seek_before_the_stream_info_is_known_is_refused() {
    let server = Server::new();
    let mut s = server.open(3000, 44_100);
    assert_eq!(s.seek(500.0, true), Err(Fault::Decode));
}

#[test]
fn pieces_for_another_play_epoch_or_slot_are_refused() {
    let server = Server::new();
    let plain = &TONE[..20_000];
    let open = || server.open(1800, 44_100);

    let mut s = open();
    assert_eq!(
        s.push_piece(0, server.seal(1, plain), NOW),
        Err(Fault::Auth),
        "piece 1 sealed, 0 asked"
    );

    let other_play = Server::with("play-2", EPOCH);
    let mut s = open();
    assert_eq!(
        s.push_piece(0, other_play.seal(0, plain), NOW),
        Err(Fault::Auth),
        "other play"
    );

    let mut s = open();
    s.push_piece(0, server.seal(0, plain), NOW).unwrap();
    let other_epoch = Server::with(PLAY, EPOCH + 1);
    assert_eq!(
        s.push_piece(1, other_epoch.seal(1, plain), NOW),
        Err(Fault::Auth),
        "epoch changed mid-play"
    );

    let mut s = open();
    s.push_piece(0, server.seal(0, plain), NOW).unwrap();
    assert_eq!(
        s.push_piece(2, server.seal(2, plain), NOW),
        Err(Fault::Decode),
        "skipped a piece"
    );
    assert_eq!(s.state(), State::Faulted);
}

#[test]
fn an_edited_piece_fails_when_its_subchunk_is_opened() {
    let server = Server::new();
    let mut sealed = server.seal(0, &TONE[..40_000]);
    let at = sealed.len() / 2;
    sealed[at] ^= 1;
    let mut s = server.open(1800, 44_100);
    s.push_piece(0, sealed, NOW).unwrap();
    let outcome: Vec<Unit> = (0..10).map(|_| s.work_unit()).collect();
    assert!(outcome.contains(&Unit::Failed(Fault::Auth)), "{outcome:?}");
    assert_eq!(s.state(), State::Faulted);
    let (mut l, mut r) = ([1f32; 128], [1f32; 128]);
    assert_eq!(s.render(&mut l, &mut r), 0);
    assert!(l.iter().all(|v| *v == 0.0));
}

#[test]
fn an_expired_piece_is_refused_but_a_slow_clock_is_tolerated() {
    let server = Server::new();
    let mut s = server.open(1800, 44_100);
    let sealed = server.seal_at(0, &TONE[..5000], 1_000);
    assert_eq!(
        s.push_piece(0, sealed.clone(), 1_000 + 601),
        Err(Fault::Auth)
    );
    let mut s = server.open(1800, 44_100);
    assert!(s.push_piece(0, sealed, 1_000 + 500).is_ok());
}

#[test]
fn more_than_two_channels_is_unsupported() {
    let spec = Spec {
        channels: 3,
        seconds: 0.5,
        ..Spec::stereo16()
    };
    let bytes = flac(&spec);
    let server = Server::new();
    let mut s = server.open(500, 44_100);
    s.push_piece(0, server.seal(0, &bytes), NOW).unwrap();
    let mut failed = None;
    for _ in 0..20 {
        if let Unit::Failed(f) = s.work_unit() {
            failed = Some(f);
            break;
        }
    }
    assert_eq!(failed, Some(Fault::Unsupported));
}

#[test]
fn the_stream_info_is_read_without_rendering() {
    let server = Server::new();
    let mut s = server.open(1000, 44_100);
    s.push_piece(0, server.seal(0, &flac(&Spec::stereo16())), NOW)
        .unwrap();
    assert!(!s.has_stream_info());
    s.read_stream_info();
    assert!(s.has_stream_info());
    assert_eq!(s.fault(), None);

    let spec = Spec {
        channels: 3,
        seconds: 0.5,
        ..Spec::stereo16()
    };
    let mut s = server.open(500, 44_100);
    s.push_piece(0, server.seal(0, &flac(&spec)), NOW).unwrap();
    s.read_stream_info();
    assert_eq!(s.fault(), Some(Fault::Unsupported));
}

fn freq(out: &[[f32; 2]], rate: u32) -> f64 {
    let crossings = out
        .windows(2)
        .filter(|w| w[0][0] < 0.0 && w[1][0] >= 0.0)
        .count();
    crossings as f64 * f64::from(rate) / out.len() as f64
}

#[test]
fn resampling_keeps_pitch_and_rate_changes_the_length() {
    let want = reference(TONE);
    let server = Server::new();
    let pieces = server.pieces(TONE, 20_000);

    let mut s = server.open(1800, 48_000);
    let run = play(&mut s, &pieces, 0, 20_000);
    let expect = want.len() * 48_000 / 44_100;
    assert!(
        run.out.len().abs_diff(expect) < 8,
        "{} vs {expect}",
        run.out.len()
    );
    assert!((freq(&run.out[600..], 48_000) - 440.0).abs() < 8.0);

    let mut s = server.open(1800, 44_100);
    s.set_rate(2.0);
    let run = play(&mut s, &pieces, 0, 20_000);
    assert!(run.out.len().abs_diff(want.len() / 2) < 8);
    assert!((freq(&run.out[600..], 44_100) - 880.0).abs() < 16.0);

    let mut s = server.open(1800, 44_100);
    s.set_rate(9.0);
    s.set_rate(0.1);
    s.set_rate(0.5);
    let run = play(&mut s, &pieces, 0, 40_000);
    assert!(run.out.len().abs_diff(want.len() * 2) < 8);
}

#[test]
fn pause_fades_out_and_resume_keeps_the_place() {
    let server = Server::new();
    let pieces = server.pieces(TONE, 20_000);
    let mut s = server.open(1800, 44_100);
    s.push_piece(0, pieces[0].clone(), NOW).unwrap();
    s.set_playing(true);
    let (mut l, mut r) = ([0f32; 128], [0f32; 128]);
    for _ in 0..60 {
        s.render(&mut l, &mut r);
        s.work_unit();
    }
    let before = s.position_ms();
    assert!(before > 0.0);
    s.set_playing(false);
    for _ in 0..8 {
        s.render(&mut l, &mut r);
    }
    let paused_at = s.position_ms();
    for _ in 0..30 {
        assert_eq!(s.render(&mut l, &mut r), 0);
        assert!(l.iter().chain(r.iter()).all(|v| *v == 0.0));
    }
    assert_eq!(s.position_ms(), paused_at);
    assert_eq!(s.state(), State::Paused);
    s.set_playing(true);
    s.render(&mut l, &mut r);
    assert!(s.position_ms() > paused_at);
}

#[test]
fn an_underrun_buffers_then_resumes_when_the_next_piece_lands() {
    let want = reference(TONE);
    let server = Server::new();
    let pieces = server.pieces(TONE, 20_000);
    let mut s = server.open(1800, 44_100);
    s.set_playing(true);
    s.push_piece(0, pieces[0].clone(), NOW).unwrap();
    let (mut l, mut r) = ([0f32; 128], [0f32; 128]);
    let mut heard = Vec::new();
    let mut saw_buffering = false;
    for _ in 0..4_000 {
        let n = s.render(&mut l, &mut r);
        heard.extend((0..n).map(|i| [l[i], r[i]]));
        s.work_unit();
        saw_buffering |= s.state() == State::Buffering && heard.len() > 1000;
        if saw_buffering {
            break;
        }
    }
    assert!(saw_buffering, "one 20 KB piece cannot cover the track");
    let stalled_at = heard.len();
    let run = play(&mut s, &pieces, 1, 20_000);
    heard.extend(run.out);
    assert_eq!(s.state(), State::Ended);
    assert_eq!(heard.len(), want.len());
    for i in AFTER_FADE..want.len() {
        if !(stalled_at..stalled_at + 300).contains(&i) {
            assert_eq!(heard[i], want[i], "frame {i}");
        }
    }
}

/// Plays until the bytes that have arrived run out.
fn play_what_arrived(s: &mut Session) -> Vec<[f32; 2]> {
    let (mut l, mut r) = ([0f32; 128], [0f32; 128]);
    let mut heard = Vec::new();
    while !s.starved() {
        assert!(!matches!(s.work_unit(), Unit::Failed(_)));
        let n = s.render(&mut l, &mut r);
        heard.extend((0..n).map(|i| [l[i], r[i]]));
    }
    heard
}

#[test]
fn a_piece_plays_while_the_rest_of_it_is_still_arriving() {
    let bytes = flac(&Spec::stereo16());
    let want = reference(&bytes);
    let server = Server::new();
    let sealed = server.seal(0, &bytes);
    let mut s = server.open(3000, 44_100);
    s.set_playing(true);
    s.push_part(0, sealed[..50_000].to_vec(), NOW, true, false)
        .unwrap();
    let early = play_what_arrived(&mut s);
    assert!(early.is_empty(), "0.3 s is too little to start on");
    s.push_part(0, sealed[50_000..120_000].to_vec(), NOW, false, false)
        .unwrap();
    let mut heard = play_what_arrived(&mut s);
    assert!(!heard.is_empty(), "0.6 s is enough to start on");
    assert_eq!(s.queued_pieces(), 1);

    s.push_part(0, sealed[120_000..].to_vec(), NOW, false, true)
        .unwrap();
    heard.extend(play(&mut s, &[], 0, 10_000).out);
    assert_eq!(s.state(), State::Ended);
    assert_eq!(heard.len(), want.len());
    assert_audio_eq(&heard, &want, "piece in two parts");
}

#[test]
fn a_jump_out_of_playing_audio_needs_no_more_than_a_first_play() {
    let server = Server::new();
    let sealed = server.seal(0, &flac(&Spec::stereo16()));
    let mut s = server.open(3000, 44_100);
    s.set_playing(true);
    s.push_piece(0, sealed.clone(), NOW).unwrap();
    assert!(!play_what_arrived(&mut s).is_empty());

    s.seek(0.0, true).unwrap();
    let (mut l, mut r) = ([0f32; 128], [0f32; 128]);
    for _ in 0..8 {
        s.render(&mut l, &mut r);
    }
    s.push_part(0, sealed[..120_000].to_vec(), NOW, true, false)
        .unwrap();
    assert!(
        !play_what_arrived(&mut s).is_empty(),
        "0.6 s is enough to start on"
    );
}

#[test]
fn a_piece_that_breaks_off_goes_on_from_its_repeat_without_losing_or_repeating_audio() {
    let bytes = flac(&Spec::stereo16());
    let want = reference(&bytes);
    let server = Server::new();
    let sealed = server.seal(0, &bytes);
    let again = server.seal_at(0, &bytes, NOW + 60);
    let sub = SUBCHUNK_BYTES + 16;
    for (cut, opened) in [
        (1, 0),
        (40, 0),
        (600, 0),
        (sub, 0),
        (3 * sub + 200, 3),
        (200_000, 12),
        (sealed.len() - 1, 32),
    ] {
        let mut s = server.open(3000, 44_100);
        s.set_playing(true);
        s.push_part(0, sealed[..cut].to_vec(), NOW, true, false)
            .unwrap();
        let mut heard = play_what_arrived(&mut s);
        assert_eq!(s.stats().subchunks_opened, opened, "cut at {cut}");

        s.push_part(0, again[..cut / 2].to_vec(), NOW, true, false)
            .unwrap();
        heard.extend(play_what_arrived(&mut s));
        s.push_part(0, again[cut / 2..].to_vec(), NOW, false, true)
            .unwrap();
        heard.extend(play(&mut s, &[], 0, 10_000).out);
        assert_eq!(s.state(), State::Ended, "cut at {cut}");
        assert_eq!(heard.len(), want.len(), "cut at {cut}");
        assert_audio_eq(&heard, &want, &format!("cut at {cut}"));
        assert_eq!(s.stats().subchunks_opened, 33, "cut at {cut}");
    }
}

#[test]
fn a_piece_cannot_start_inside_another_or_go_on_after_its_end() {
    let server = Server::new();
    let sealed = server.seal(0, &TONE[..20_000]);
    let mut s = server.open(1800, 44_100);
    s.push_part(0, sealed[..1000].to_vec(), NOW, true, false)
        .unwrap();
    assert_eq!(
        s.push_piece(1, server.seal(1, TONE), NOW),
        Err(Fault::Decode)
    );

    let mut s = server.open(1800, 44_100);
    s.push_piece(0, sealed.clone(), NOW).unwrap();
    assert_eq!(s.push_part(0, sealed, NOW, false, true), Err(Fault::Decode));
}

#[test]
fn a_link_slower_than_the_audio_pauses_seldom_instead_of_stuttering() {
    let spec = Spec {
        seconds: 12.0,
        ..Spec::stereo16()
    };
    let bytes = flac(&spec);
    let server = Server::new();
    let sealed = server.seal(0, &bytes);
    let bytes_per_quantum = 128 * 4 * 7 / 10;
    let mut parts = sealed.chunks(bytes_per_quantum).enumerate().peekable();
    let mut s = server.open(12_000, 44_100);
    s.set_playing(true);
    let (mut l, mut r) = ([0f32; 128], [0f32; 128]);
    let (mut heard, mut pauses, mut sounding) = (0, 0, false);
    for _ in 0..10_000 {
        if let Some((at, part)) = parts.next() {
            let last = parts.peek().is_none();
            s.push_part(0, part.to_vec(), NOW, at == 0, last).unwrap();
        } else {
            s.finish_input();
        }
        let n = s.render(&mut l, &mut r);
        heard += n;
        pauses += usize::from(sounding && n == 0 && s.state() != State::Ended);
        sounding = n > 0;
        s.work_unit();
    }
    assert_eq!(s.state(), State::Ended);
    assert_eq!(heard, reference(&bytes).len());
    assert!(pauses <= 3, "paused {pauses} times in 12 seconds");
}

#[test]
fn keys_differ_per_call_even_for_a_repeated_seed() {
    let mut id = Identity::default();
    let a = id.begin(&[3; 32]).unwrap();
    let b = id.begin(&[3; 32]).unwrap();
    let c = Identity::default().begin(&[4; 32]).unwrap();
    assert_ne!(a.public().as_bytes(), b.public().as_bytes());
    assert_ne!(a.public().as_bytes(), c.public().as_bytes());
    assert_eq!(a.public().as_bytes()[0], 4);
    let again = Identity::default().begin(&[3; 32]).unwrap();
    assert_eq!(again.public().as_bytes(), a.public().as_bytes());
}

#[test]
fn a_session_needs_a_valid_server_key() {
    let server = Server::new();
    let bad = [0u8; 65];
    let result = Session::open(
        &server.client,
        PLAY.as_bytes(),
        TRACK.as_bytes(),
        &bad,
        1800,
        44_100,
    );
    assert!(matches!(result, Err(Fault::Auth)));
}

#[test]
fn a_piece_from_another_protocol_version_is_refused() {
    let server = Server::new();
    for version in [
        nntune_piece::PROTOCOL_VERSION - 1,
        nntune_piece::PROTOCOL_VERSION + 1,
    ] {
        let mut sealed = server.seal(0, &TONE[..5000]);
        sealed[0] = version;
        let mut s = server.open(1800, 44_100);
        assert_eq!(s.push_piece(0, sealed, NOW), Err(Fault::Auth));
    }
    assert_eq!(nntune_piece::PROTOCOL_VERSION, 2);
}

fn unhex(text: &str) -> Vec<u8> {
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).expect("hex digits"))
        .collect()
}

#[test]
fn opens_the_shared_protocol_vectors() {
    let v: serde_json::Value =
        serde_json::from_str(include_str!("../../nntune-piece/vectors.json")).unwrap();
    let a = &v["agreement"];
    let hex = |x: &serde_json::Value| unhex(x.as_str().unwrap());
    let secret: [u8; 32] = hex(&a["client_scalar"]).try_into().unwrap();
    let pending = nntune_player_engine::Pending::from_secret(secret).unwrap();
    assert_eq!(
        pending.public().as_bytes().as_slice(),
        hex(&a["client_pub"]).as_slice()
    );

    let header = &v["sealed_header"];
    let play = header["play_id"].as_str().unwrap();
    let case = v["sealed"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["plaintext_len"].as_u64() > Some(16_384))
        .unwrap();
    let mut session = Session::open(
        &pending,
        play.as_bytes(),
        a["track_id"].as_str().unwrap().as_bytes(),
        &hex(&a["server_pub"]),
        60_000,
        44_100,
    )
    .unwrap();
    let expires = header["expires_at"].as_u64().unwrap();
    session
        .push_piece(2, hex(&case["sealed"]), expires)
        .unwrap();
    assert!(matches!(
        session.work_unit(),
        Unit::Decrypted { bytes: 16_384 }
    ));
}
