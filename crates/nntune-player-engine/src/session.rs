use std::collections::VecDeque;

use nntune_piece::{
    Agreement, Epoch, PieceIndex, PieceKey, PieceSlot, PlayId, PublicKey, SealedPiece,
    SharedSecret, TrackId, TransportKey,
};

use crate::flac::{FlacStream, Step};
use crate::identity::Pending;
use crate::streaminfo::StreamInfo;
use crate::Fault;

/// How much decoded audio the ring holds ahead of the read position.
const RING_MS: u64 = 2_000;
/// Audio the ring needs before playback restarts after an underrun.
const RESUME_MS: u64 = 100;
/// A seek that lands this much after its target asks the page for the earlier piece.
const SEEK_SLACK_MS: u64 = 150;
/// The header's `expires_at` is advisory and the page's clock can be wrong.
const EXPIRY_GRACE_S: u64 = 600;
const FADE_MS: f64 = 5.0;
/// Enough to decrypt the first sub-chunk and read the stream info that opens it.
const STREAM_INFO_UNITS: usize = 8;
pub const MIN_RATE: f64 = 0.5;
pub const MAX_RATE: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Paused,
    Playing,
    /// Wants to play, but the ring has not enough audio.
    Buffering,
    Ended,
    Faulted,
}

/// What one call to [`Session::work_unit`] spent its time on. Each variant is at
/// most one sub-chunk decrypt or one frame decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Idle,
    /// The decoder has run out of plaintext; the next unit decrypts more.
    NeedBytes,
    Decrypted {
        bytes: usize,
    },
    Decoded {
        samples: u32,
    },
    /// A frame before the seek target, decoded and dropped.
    Discarded,
    /// A false sync was dropped.
    Skipped,
    /// The seek landed after its target; the page must fetch an earlier piece.
    Late,
    Failed(Fault),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub subchunks_opened: u64,
    pub max_subchunk_bytes: usize,
    pub frames_decoded: u64,
    pub frames_discarded: u64,
    pub false_syncs: u64,
}

enum Keys {
    Pending(SharedSecret),
    Ready { transport: TransportKey, epoch: u64 },
}

struct Queued {
    sealed: Vec<u8>,
    key: PieceKey,
    next: u32,
    count: u32,
}

#[derive(Clone, Copy)]
struct SeekTarget {
    sample: u64,
    allow_late: bool,
}

pub struct Session {
    play_id: Vec<u8>,
    track_id: Vec<u8>,
    client_pub: PublicKey,
    server_pub: PublicKey,
    keys: Option<Keys>,
    out_rate: u32,
    duration_ms: u64,

    queue: VecDeque<Queued>,
    last_pushed: Option<u32>,
    fresh: bool,
    need_bytes: bool,
    stuck: bool,
    finished: bool,
    flac: FlacStream,
    info: Option<StreamInfo>,

    ring: VecDeque<[f32; 2]>,
    read_sample: u64,
    frac: f64,
    decoded_end: u64,
    seek: Option<SeekTarget>,
    late_at: Option<u64>,
    seek_ready: bool,

    wants_play: bool,
    buffering: bool,
    ended: bool,
    gain: f32,
    rate: f64,
    fault: Option<Fault>,
    stats: Stats,
}

impl Session {
    pub fn open(
        pending: &Pending,
        play_id: &[u8],
        track_id: &[u8],
        server_pub: &[u8],
        duration_ms: u64,
        out_rate: u32,
    ) -> Result<Self, Fault> {
        PlayId::new(play_id).map_err(|_| Fault::Auth)?;
        TrackId::new(track_id).map_err(|_| Fault::Auth)?;
        let server_pub = PublicKey::parse(server_pub).map_err(|_| Fault::Auth)?;
        let shared = SharedSecret::agree(&pending.secret, &server_pub).map_err(|_| Fault::Auth)?;
        if out_rate == 0 || duration_ms == 0 {
            return Err(Fault::Decode);
        }
        Ok(Self {
            play_id: play_id.to_vec(),
            track_id: track_id.to_vec(),
            client_pub: pending.public,
            server_pub,
            keys: Some(Keys::Pending(shared)),
            out_rate,
            duration_ms,
            queue: VecDeque::new(),
            last_pushed: None,
            fresh: true,
            need_bytes: true,
            stuck: false,
            finished: false,
            flac: FlacStream::new(),
            info: None,
            ring: VecDeque::new(),
            read_sample: 0,
            frac: 0.0,
            decoded_end: 0,
            seek: None,
            late_at: None,
            seek_ready: false,
            wants_play: false,
            buffering: true,
            ended: false,
            gain: 0.0,
            rate: 1.0,
            fault: None,
            stats: Stats::default(),
        })
    }

    pub fn has_stream_info(&self) -> bool {
        self.info.is_some()
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    pub fn fault(&self) -> Option<Fault> {
        self.fault
    }

    pub fn queued_pieces(&self) -> usize {
        self.queue.len()
    }

    /// Whether the decoder is waiting on a piece the page has not pushed yet.
    pub fn starved(&self) -> bool {
        self.stuck
    }

    pub fn seek_ready(&self) -> bool {
        self.seek_ready
    }

    /// Where a seek landed after its target, in ms, when it needs an earlier piece.
    pub fn late_ms(&self) -> Option<f64> {
        self.late_at.map(|s| self.samples_to_ms(s))
    }

    pub fn set_playing(&mut self, playing: bool) {
        self.wants_play = playing;
    }

    pub fn set_rate(&mut self, rate: f64) {
        self.rate = rate.clamp(MIN_RATE, MAX_RATE);
    }

    /// No more pieces will come after the ones already pushed.
    pub fn finish_input(&mut self) {
        self.finished = true;
    }

    pub fn state(&self) -> State {
        if self.fault.is_some() {
            State::Faulted
        } else if self.ended {
            State::Ended
        } else if !self.wants_play {
            State::Paused
        } else if self.buffering {
            State::Buffering
        } else {
            State::Playing
        }
    }

    fn src_rate(&self) -> u64 {
        self.info.map_or(0, |i| u64::from(i.sample_rate))
    }

    fn samples_to_ms(&self, samples: u64) -> f64 {
        match self.src_rate() {
            0 => 0.0,
            rate => samples as f64 * 1000.0 / rate as f64,
        }
    }

    fn total_samples(&self) -> u64 {
        match self.info {
            Some(info) if info.total_samples > 0 => info.total_samples,
            Some(info) => self.duration_ms * u64::from(info.sample_rate) / 1000,
            None => 0,
        }
    }

    pub fn position_ms(&self) -> f64 {
        if self.ended {
            return self.samples_to_ms(self.total_samples());
        }
        self.samples_to_ms(self.read_sample) + self.frac * 1000.0 / self.src_rate().max(1) as f64
    }

    /// End of decoded audio ahead of the read position.
    pub fn decoded_until_ms(&self) -> f64 {
        self.samples_to_ms(self.decoded_end)
    }

    pub fn push_piece(&mut self, n: u32, sealed: Vec<u8>, now_s: u64) -> Result<(), Fault> {
        let result = self.accept(n, sealed, now_s);
        if let Err(fault) = result {
            self.fault = Some(fault);
        }
        result
    }

    fn accept(&mut self, n: u32, sealed: Vec<u8>, now_s: u64) -> Result<(), Fault> {
        if let Some(last) = self.last_pushed {
            if last.checked_add(1) != Some(n) {
                return Err(Fault::Decode);
            }
        }
        let piece = SealedPiece::parse(&sealed).map_err(|_| Fault::Auth)?;
        let header = *piece.header();
        if header.expires_at.saturating_add(EXPIRY_GRACE_S) < now_s {
            return Err(Fault::Auth);
        }
        let play_id = PlayId::new(&self.play_id).map_err(|_| Fault::Auth)?;
        let epoch = match &self.keys {
            Some(Keys::Ready { epoch, .. }) => *epoch,
            _ => {
                let Some(Keys::Pending(shared)) = self.keys.take() else {
                    return Err(Fault::Auth);
                };
                let epoch = header.slot.epoch;
                let track_id = TrackId::new(&self.track_id).map_err(|_| Fault::Auth)?;
                let transport = TransportKey::derive(
                    &shared,
                    &Agreement {
                        play_id,
                        epoch,
                        track_id,
                        client_pub: &self.client_pub,
                        server_pub: &self.server_pub,
                    },
                )
                .map_err(|_| Fault::Auth)?;
                self.keys = Some(Keys::Ready {
                    transport,
                    epoch: epoch.0,
                });
                epoch.0
            }
        };
        let Some(Keys::Ready { transport, .. }) = &self.keys else {
            return Err(Fault::Auth);
        };
        let slot = PieceSlot {
            play_id,
            epoch: Epoch(epoch),
            piece: PieceIndex(n),
        };
        let key = piece.key_for(transport, &slot).map_err(|_| Fault::Auth)?;
        let count = piece.subchunk_count();
        if self.fresh {
            if n == 0 {
                self.flac.restart();
            } else {
                self.flac.resync();
            }
            self.fresh = false;
        }
        self.queue.push_back(Queued {
            sealed,
            key,
            next: 0,
            count,
        });
        self.last_pushed = Some(n);
        self.stuck = false;
        Ok(())
    }

    /// Drop everything queued and decoded and aim at `ms`. The page then pushes
    /// the piece that holds `ms`, which can start at any number.
    pub fn seek(&mut self, ms: f64, allow_late: bool) -> Result<(), Fault> {
        let Some(info) = self.info else {
            return Err(Fault::Decode);
        };
        let target = (ms.max(0.0) * f64::from(info.sample_rate) / 1000.0) as u64;
        self.queue.clear();
        self.last_pushed = None;
        self.fresh = true;
        self.need_bytes = true;
        self.stuck = false;
        self.finished = false;
        self.flac.resync();
        self.ring.clear();
        self.frac = 0.0;
        self.read_sample = target;
        self.decoded_end = target;
        self.ended = false;
        self.late_at = None;
        self.seek_ready = false;
        self.buffering = true;
        self.seek = Some(SeekTarget {
            sample: target.min(self.total_samples().saturating_sub(1)),
            allow_late,
        });
        Ok(())
    }

    fn input_done(&self) -> bool {
        let total = self.total_samples();
        (total > 0 && self.decoded_end >= total) || (self.finished && self.stuck)
    }

    fn ring_target(&self) -> usize {
        usize::try_from(self.src_rate() * RING_MS / 1000).unwrap_or(usize::MAX)
    }

    /// Read the stream info from the pieces pushed so far, so a stream this engine cannot
    /// play is refused before the audio thread runs.
    pub fn read_stream_info(&mut self) {
        for _ in 0..STREAM_INFO_UNITS {
            if self.info.is_some() || self.fault.is_some() {
                return;
            }
            self.work_unit();
        }
    }

    /// At most one sub-chunk decrypt or one FLAC frame decode.
    pub fn work_unit(&mut self) -> Unit {
        if self.fault.is_some() || self.late_at.is_some() {
            return Unit::Idle;
        }
        if self.info.is_some() && self.ring.len() >= self.ring_target() {
            return Unit::Idle;
        }
        let unit = if self.need_bytes {
            self.open_subchunk()
        } else {
            self.decode()
        };
        if let Unit::Failed(fault) = unit {
            self.fault = Some(fault);
        }
        unit
    }

    fn open_subchunk(&mut self) -> Unit {
        let Some(front) = self.queue.front_mut() else {
            self.stuck = true;
            return Unit::Idle;
        };
        let opened = SealedPiece::parse(&front.sealed)
            .and_then(|piece| piece.open_subchunk(&front.key, front.next));
        let bytes = match opened {
            Ok(bytes) => bytes,
            Err(_) => return Unit::Failed(Fault::Auth),
        };
        front.next += 1;
        if front.next >= front.count {
            self.queue.pop_front();
        }
        self.flac.append(&bytes);
        self.need_bytes = false;
        self.stats.subchunks_opened += 1;
        self.stats.max_subchunk_bytes = self.stats.max_subchunk_bytes.max(bytes.len());
        Unit::Decrypted { bytes: bytes.len() }
    }

    fn decode(&mut self) -> Unit {
        let step = match self.flac.step() {
            Ok(step) => step,
            Err(fault) => return Unit::Failed(fault),
        };
        self.stats.false_syncs = self.flac.false_syncs;
        match step {
            Step::NeedBytes => {
                self.need_bytes = true;
                Unit::NeedBytes
            }
            Step::Skipped => Unit::Skipped,
            Step::Info(info) => {
                if !(1..=2).contains(&info.channels) {
                    return Unit::Failed(Fault::Unsupported);
                }
                if info.sample_rate == 0 || info.bits == 0 {
                    return Unit::Failed(Fault::Decode);
                }
                self.info = Some(info);
                Unit::Skipped
            }
            Step::Frame(block) => {
                let unit = self.take_frame(&block);
                self.flac.recycle(block);
                unit
            }
        }
    }

    fn take_frame(&mut self, block: &claxon::Block) -> Unit {
        let Some(info) = self.info else {
            return Unit::Failed(Fault::Decode);
        };
        if block.channels() != u32::from(info.channels) {
            return Unit::Failed(Fault::Decode);
        }
        let duration = u64::from(block.duration());
        let mut start = block.time();
        let total = self.total_samples();
        // Fixed-size blocks number frames, so a short last frame reports a wrong time.
        if info.min_block > 0 && duration < u64::from(info.min_block) && total >= duration {
            start = total - duration;
        }

        let mut skip = 0u64;
        if let Some(seek) = self.seek {
            if start + duration <= seek.sample {
                self.stats.frames_discarded += 1;
                return Unit::Discarded;
            }
            let slack = SEEK_SLACK_MS * u64::from(info.sample_rate) / 1000;
            if start > seek.sample + slack && !seek.allow_late {
                self.late_at = Some(start);
                return Unit::Late;
            }
            skip = seek.sample.saturating_sub(start);
            self.read_sample = start + skip;
            self.decoded_end = start + skip;
            self.seek = None;
            self.seek_ready = true;
        }

        let scale = 1.0 / (1u64 << (info.bits - 1)) as f32;
        let left = block.channel(0);
        let right = if info.channels == 2 {
            block.channel(1)
        } else {
            left
        };
        let from = usize::try_from(skip).unwrap_or(usize::MAX).min(left.len());
        for (l, r) in left[from..].iter().zip(&right[from..]) {
            self.ring.push_back([*l as f32 * scale, *r as f32 * scale]);
        }
        let added = (left.len() - from) as u64;
        self.decoded_end += added;
        self.stats.frames_decoded += 1;
        Unit::Decoded {
            samples: added as u32,
        }
    }

    /// Fill `left` and `right` with up to their length of output frames, and
    /// silence for the rest. Returns the frames of audio written.
    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        let src_rate = self.src_rate();
        if src_rate == 0 || self.fault.is_some() {
            left.fill(0.0);
            right.fill(0.0);
            return 0;
        }
        let resume = usize::try_from(src_rate * RESUME_MS / 1000).unwrap_or(usize::MAX);
        if self.buffering
            && (self.ring.len() >= resume || (self.input_done() && !self.ring.is_empty()))
        {
            self.buffering = false;
        }
        let step = self.rate * src_rate as f64 / f64::from(self.out_rate);
        let fade = (1000.0 / (FADE_MS * f64::from(self.out_rate))) as f32;
        let mut written = 0;
        for i in 0..frames {
            let live = self.wants_play && !self.buffering && !self.ended;
            let target = if live { 1.0 } else { 0.0 };
            self.gain += (target - self.gain).clamp(-fade, fade);
            if !live && self.gain == 0.0 {
                left[i] = 0.0;
                right[i] = 0.0;
                continue;
            }
            let [al, ar] = match (self.ring.front(), self.ring.get(1)) {
                (Some(&a), Some(&b)) => {
                    let t = self.frac as f32;
                    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t]
                }
                (Some(&a), None) if self.input_done() => a,
                _ => {
                    // The ring ran dry: wait for it to refill, or finish.
                    if self.input_done() && self.ring.is_empty() {
                        self.ended = true;
                    } else {
                        self.buffering = true;
                    }
                    left[i] = 0.0;
                    right[i] = 0.0;
                    self.gain = 0.0;
                    continue;
                }
            };
            left[i] = al * self.gain;
            right[i] = ar * self.gain;
            written += 1;
            self.frac += step;
            while self.frac >= 1.0 {
                if self.ring.pop_front().is_none() {
                    self.frac = 0.0;
                    break;
                }
                self.frac -= 1.0;
                self.read_sample += 1;
            }
        }
        if !self.ended && self.input_done() && self.ring.is_empty() {
            self.ended = true;
        }
        written
    }
}
