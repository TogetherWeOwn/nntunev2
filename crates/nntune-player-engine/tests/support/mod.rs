//! Test rig: a FLAC writer, a server that seals pieces the way the stream
//! Worker does, and a loop that drives a session the way the worklet does.

#![allow(dead_code)]

use nntune_piece::{
    seal_piece, Agreement, Epoch, Header, PieceIndex, PieceKey, PieceSlot, PlayId, PublicKey,
    SharedSecret, TrackId, TransportKey,
};
use nntune_player_engine::{Identity, Pending, Session, State, Unit};

pub const PLAY: &str = "play-1";
pub const TRACK: &str = "track-1";
pub const EPOCH: u64 = 5;
pub const NOW: u64 = 1_800_000_000;

fn crc8(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0u8, |mut crc, &b| {
        crc ^= b;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x07
            } else {
                crc << 1
            };
        }
        crc
    })
}

fn crc16(bytes: &[u8]) -> u16 {
    bytes.iter().fold(0u16, |mut crc, &b| {
        crc ^= u16::from(b) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x8005
            } else {
                crc << 1
            };
        }
        crc
    })
}

fn utf8_number(n: u64) -> Vec<u8> {
    if n < 0x80 {
        return vec![n as u8];
    }
    let extra = if n < 0x800 {
        1
    } else if n < 0x1_0000 {
        2
    } else if n < 0x20_0000 {
        3
    } else if n < 0x400_0000 {
        4
    } else if n < 0x8000_0000 {
        5
    } else {
        6
    };
    let lead = (0xffu16 << (7 - extra)) as u8;
    let mut out = vec![lead | (n >> (6 * extra)) as u8];
    for i in (0..extra).rev() {
        out.push(0x80 | ((n >> (6 * i)) & 0x3f) as u8);
    }
    out
}

pub struct Spec {
    pub rate: u32,
    pub channels: u8,
    pub bits: u8,
    pub seconds: f64,
    /// Block sizes cycled through; more than one size makes a variable-size stream.
    pub blocks: Vec<u16>,
    /// Bytes of a PADDING metadata block between STREAMINFO and the audio.
    pub padding: usize,
    pub known_total: bool,
}

impl Spec {
    pub fn stereo16() -> Self {
        Self {
            rate: 44_100,
            channels: 2,
            bits: 16,
            seconds: 3.0,
            blocks: vec![4096],
            padding: 0,
            known_total: true,
        }
    }

    pub fn total(&self) -> u64 {
        (f64::from(self.rate) * self.seconds) as u64
    }
}

/// The sample a channel holds at index `i`: two sines, a different pitch per channel.
pub fn sample(spec: &Spec, ch: u8, i: u64) -> i32 {
    let hz = 440.0 + 220.0 * f64::from(ch);
    let amp = f64::from((1u32 << (spec.bits - 1)) - 1) * 0.5;
    ((i as f64 * hz * std::f64::consts::TAU / f64::from(spec.rate)).sin() * amp) as i32
}

pub fn flac(spec: &Spec) -> Vec<u8> {
    let total = spec.total();
    let variable = spec.blocks.len() > 1;
    let mut out = b"fLaC".to_vec();
    let mut info = Vec::new();
    info.extend_from_slice(
        &spec
            .blocks
            .iter()
            .min()
            .copied()
            .unwrap_or(4096)
            .to_be_bytes(),
    );
    info.extend_from_slice(
        &spec
            .blocks
            .iter()
            .max()
            .copied()
            .unwrap_or(4096)
            .to_be_bytes(),
    );
    info.extend_from_slice(&[0; 6]);
    let packed = (u64::from(spec.rate) << 44)
        | (u64::from(spec.channels - 1) << 41)
        | (u64::from(spec.bits - 1) << 36)
        | if spec.known_total { total } else { 0 };
    info.extend_from_slice(&packed.to_be_bytes());
    info.extend_from_slice(&[0; 16]);
    let last_info = spec.padding == 0;
    out.push(if last_info { 0x80 } else { 0 });
    out.extend_from_slice(&[0, 0, 34]);
    out.extend_from_slice(&info);
    if spec.padding > 0 {
        out.push(0x80 | 1);
        out.extend_from_slice(&(spec.padding as u32).to_be_bytes()[1..]);
        out.extend(std::iter::repeat_n(0, spec.padding));
    }

    let bps_code = match spec.bits {
        8 => 0b001,
        16 => 0b100,
        24 => 0b110,
        _ => panic!("unsupported test depth"),
    };
    let width = usize::from(spec.bits / 8);
    let (mut at, mut frame_no, mut k) = (0u64, 0u64, 0usize);
    while at < total {
        let size = u64::from(spec.blocks[k % spec.blocks.len()]).min(total - at);
        let mut head = vec![0xff, if variable { 0xf9 } else { 0xf8 }];
        head.push(0x70);
        head.push(((spec.channels - 1) << 4) | (bps_code << 1));
        head.extend(utf8_number(if variable { at } else { frame_no }));
        head.extend_from_slice(&((size - 1) as u16).to_be_bytes());
        head.push(crc8(&head));
        let mut frame = head;
        for ch in 0..spec.channels {
            frame.push(0b0000_0010);
            for i in 0..size {
                let v = sample(spec, ch, at + i);
                frame.extend_from_slice(&v.to_be_bytes()[4 - width..]);
            }
        }
        let crc = crc16(&frame);
        frame.extend_from_slice(&crc.to_be_bytes());
        out.extend(frame);
        at += size;
        frame_no += 1;
        k += 1;
    }
    out
}

/// What claxon itself decodes from the whole file, as the f32 the engine should emit.
pub fn reference(bytes: &[u8]) -> Vec<[f32; 2]> {
    let mut reader = claxon::FlacReader::new(std::io::Cursor::new(bytes)).unwrap();
    let info = reader.streaminfo();
    let scale = 1.0 / (1u64 << (info.bits_per_sample - 1)) as f32;
    let mut samples = reader.samples().map(|s| s.unwrap() as f32 * scale);
    let mut out = Vec::new();
    if info.channels == 1 {
        for l in samples {
            out.push([l, l]);
        }
    } else {
        while let (Some(l), Some(r)) = (samples.next(), samples.next()) {
            out.push([l, r]);
        }
    }
    out
}

pub struct Server {
    pub client: Pending,
    pub server_pub: PublicKey,
    transport: TransportKey,
    pub play: String,
    pub epoch: u64,
}

pub fn identity_pending(seed: u8) -> Pending {
    Identity::default().begin(&[seed; 32]).unwrap()
}

impl Server {
    pub fn new() -> Self {
        Self::with(PLAY, EPOCH)
    }

    pub fn with(play: &str, epoch: u64) -> Self {
        let client = identity_pending(9);
        let secret = [0x11u8; 32];
        let server_pub = PublicKey::from_secret(&secret).unwrap();
        let shared = SharedSecret::agree(&secret, client.public()).unwrap();
        let transport = TransportKey::derive(
            &shared,
            &Agreement {
                play_id: PlayId::new(play.as_bytes()).unwrap(),
                epoch: Epoch(epoch),
                track_id: TrackId::new(TRACK.as_bytes()).unwrap(),
                client_pub: client.public(),
                server_pub: &server_pub,
            },
        )
        .unwrap();
        Self {
            client,
            server_pub,
            transport,
            play: play.to_owned(),
            epoch,
        }
    }

    pub fn open(&self, duration_ms: u64, out_rate: u32) -> Session {
        Session::open(
            &self.client,
            PLAY.as_bytes(),
            TRACK.as_bytes(),
            self.server_pub.as_bytes(),
            duration_ms,
            out_rate,
        )
        .unwrap()
    }

    pub fn seal(&self, n: u32, plain: &[u8]) -> Vec<u8> {
        self.seal_at(n, plain, NOW + 30)
    }

    pub fn seal_at(&self, n: u32, plain: &[u8], expires_at: u64) -> Vec<u8> {
        let slot = PieceSlot {
            play_id: PlayId::new(self.play.as_bytes()).unwrap(),
            epoch: Epoch(self.epoch),
            piece: PieceIndex(n),
        };
        let salt = [n as u8 ^ 0x5a; 16];
        let key = PieceKey::derive(&self.transport, &slot, &salt).unwrap();
        seal_piece(
            &Header {
                slot,
                salt,
                expires_at,
            },
            &key,
            plain,
        )
        .unwrap()
    }

    /// Cut at fixed byte offsets, like the real route, so frames straddle pieces.
    pub fn pieces(&self, flac: &[u8], piece_bytes: usize) -> Vec<Vec<u8>> {
        flac.chunks(piece_bytes)
            .enumerate()
            .map(|(n, chunk)| self.seal(n as u32, chunk))
            .collect()
    }
}

pub struct Run {
    pub out: Vec<[f32; 2]>,
    pub max_decoded_samples: u32,
    pub units: u64,
    pub quanta: u64,
}

/// Plays like the worklet: each quantum renders 128 frames, then does one unit.
/// Pieces are pushed, in order from `first`, whenever the decoder is starved.
pub fn play(session: &mut Session, pieces: &[Vec<u8>], first: usize, max_quanta: u64) -> Run {
    let mut next = first;
    let mut run = Run {
        out: Vec::new(),
        max_decoded_samples: 0,
        units: 0,
        quanta: 0,
    };
    session.set_playing(true);
    let (mut l, mut r) = ([0f32; 128], [0f32; 128]);
    while run.quanta < max_quanta && session.state() != State::Ended {
        if session.starved() || session.queued_pieces() == 0 {
            if next < pieces.len() {
                session
                    .push_piece(next as u32, pieces[next].clone(), NOW)
                    .unwrap();
                next += 1;
            } else {
                session.finish_input();
            }
        }
        let n = session.render(&mut l, &mut r);
        run.out.extend((0..n).map(|i| [l[i], r[i]]));
        match session.work_unit() {
            Unit::Idle | Unit::NeedBytes => {}
            Unit::Decoded { samples } => {
                run.max_decoded_samples = run.max_decoded_samples.max(samples);
                run.units += 1;
            }
            Unit::Failed(f) => panic!("unit failed: {f:?}"),
            _ => run.units += 1,
        }
        run.quanta += 1;
    }
    run
}
