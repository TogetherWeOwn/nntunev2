use std::collections::VecDeque;

use nntune_piece::{
    max_sealed_body_bytes, Agreement, Epoch, Header, PieceIndex, PieceOpener, PieceSlot, PlayId,
    PublicKey, SharedSecret, TrackId, TransportKey, MAX_ID_BYTES, SEALED_SUBCHUNK_BYTES, TAG_BYTES,
};

use crate::flac::{FlacStream, Step};
use crate::identity::Pending;
use crate::streaminfo::StreamInfo;
use crate::Fault;

const RING_MS: u64 = 2_000;
const RESUME_MS: u64 = 100;
const SEEK_SLACK_MS: u64 = 150;
const EXPIRY_GRACE_S: u64 = 600;
const FADE_MS: f64 = 5.0;
const STREAM_INFO_UNITS: usize = 8;
const MAX_PRIME_UNITS: usize = 128;
const MAX_HEADER_BYTES: usize = 3 + MAX_ID_BYTES + 8 + 4 + 16 + 8;
pub const MIN_RATE: f64 = 0.5;
pub const MAX_RATE: f64 = 2.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Paused,
    Playing,
    Buffering,
    Ended,
    Faulted,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unit {
    Idle,
    NeedBytes,
    Decrypted { bytes: usize },
    Decoded { samples: u32 },
    Discarded,
    Skipped,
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

struct OpenedHeader {
    opener: PieceOpener,
    expected_subchunks: Option<(u32, usize)>,
}

struct Queued {
    index: u32,
    now_s: u64,
    expected_bytes: Option<usize>,
    received_bytes: usize,
    complete: bool,
    opened_subchunks: u32,
    buf: Vec<u8>,
    buf_pos: usize,
    header: Option<OpenedHeader>,
}

impl Queued {
    fn avail(&self) -> usize {
        self.buf.len().saturating_sub(self.buf_pos)
    }

    fn compact(&mut self) {
        if self.buf_pos == self.buf.len() {
            self.buf.clear();
            self.buf_pos = 0;
        } else if self.buf_pos >= 32 * 1024 {
            self.buf.drain(..self.buf_pos);
            self.buf_pos = 0;
        }
    }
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
    started_playback: bool,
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
            started_playback: false,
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

    pub fn starved(&self) -> bool {
        self.stuck
    }

    pub fn seek_ready(&self) -> bool {
        self.seek_ready
    }

    pub fn late_ms(&self) -> Option<f64> {
        self.late_at.map(|s| self.samples_to_ms(s))
    }

    pub fn set_playing(&mut self, playing: bool) {
        self.wants_play = playing;
    }

    pub fn set_rate(&mut self, rate: f64) {
        self.rate = rate.clamp(MIN_RATE, MAX_RATE);
    }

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

    pub fn decoded_until_ms(&self) -> f64 {
        self.samples_to_ms(self.decoded_end)
    }

    pub fn push_piece(&mut self, n: u32, sealed: Vec<u8>, now_s: u64) -> Result<(), Fault> {
        let result = self.accept_full(n, sealed, now_s);
        if let Err(fault) = result {
            self.fault = Some(fault);
        }
        result
    }

    pub fn begin_piece(
        &mut self,
        n: u32,
        expected_bytes: Option<usize>,
        now_s: u64,
    ) -> Result<(), Fault> {
        let result = self.accept_begin(n, expected_bytes, now_s);
        if let Err(fault) = result {
            self.fault = Some(fault);
        }
        result
    }

    pub fn push_piece_chunk(&mut self, n: u32, chunk: &[u8]) -> Result<(), Fault> {
        let result = self.accept_chunk(n, chunk);
        if let Err(fault) = result {
            self.fault = Some(fault);
        }
        result
    }

    pub fn finish_piece(&mut self, n: u32) -> Result<(), Fault> {
        let result = self.accept_finish(n);
        if let Err(fault) = result {
            self.fault = Some(fault);
        }
        result
    }

    pub fn abort_piece(&mut self, n: u32) -> bool {
        let Some(back) = self.queue.back() else {
            return false;
        };
        if back.index != n || back.complete || back.opened_subchunks > 0 {
            return false;
        }
        self.queue.pop_back();
        self.last_pushed = n.checked_sub(1);
        if self.queue.is_empty() && self.last_pushed.is_none() {
            self.fresh = true;
        }
        true
    }

    fn accept_full(&mut self, n: u32, sealed: Vec<u8>, now_s: u64) -> Result<(), Fault> {
        let len = sealed.len();
        self.accept_begin(n, Some(len), now_s)?;
        if let Some(back) = self.queue.back_mut() {
            back.received_bytes = len;
            back.buf = sealed;
        }
        self.try_init_back_header()?;
        self.accept_finish(n)
    }

    fn accept_begin(
        &mut self,
        n: u32,
        expected_bytes: Option<usize>,
        now_s: u64,
    ) -> Result<(), Fault> {
        if self.queue.back().is_some_and(|q| !q.complete) {
            return Err(Fault::Decode);
        }
        if let Some(last) = self.last_pushed {
            if last.checked_add(1) != Some(n) {
                return Err(Fault::Decode);
            }
        }
        let max_total = MAX_HEADER_BYTES + max_sealed_body_bytes();
        if expected_bytes.is_some_and(|len| len == 0 || len > max_total) {
            return Err(Fault::Auth);
        }
        if self.fresh {
            if n == 0 {
                self.flac.restart();
            } else {
                self.flac.resync();
            }
            self.fresh = false;
        }
        self.queue.push_back(Queued {
            index: n,
            now_s,
            expected_bytes,
            received_bytes: 0,
            complete: false,
            opened_subchunks: 0,
            buf: Vec::new(),
            buf_pos: 0,
            header: None,
        });
        self.last_pushed = Some(n);
        self.stuck = false;
        Ok(())
    }

    fn accept_chunk(&mut self, n: u32, chunk: &[u8]) -> Result<(), Fault> {
        let max_total = MAX_HEADER_BYTES + max_sealed_body_bytes();
        let Some(back) = self.queue.back_mut() else {
            return Err(Fault::Decode);
        };
        if back.index != n || back.complete {
            return Err(Fault::Decode);
        }
        let next_received = back
            .received_bytes
            .checked_add(chunk.len())
            .ok_or(Fault::Auth)?;
        if next_received > back.expected_bytes.unwrap_or(max_total) {
            return Err(Fault::Auth);
        }
        back.received_bytes = next_received;
        back.buf.extend_from_slice(chunk);
        self.try_init_back_header()?;
        self.stuck = false;
        Ok(())
    }

    fn accept_finish(&mut self, n: u32) -> Result<(), Fault> {
        let Some(back) = self.queue.back_mut() else {
            return Err(Fault::Decode);
        };
        if back.index != n || back.complete {
            return Err(Fault::Decode);
        }
        if back
            .expected_bytes
            .is_some_and(|expected| expected != back.received_bytes)
        {
            return Err(Fault::Auth);
        }
        back.complete = true;
        self.try_init_back_header()?;
        let Some(back) = self.queue.back() else {
            return Err(Fault::Decode);
        };
        let Some(header) = back.header.as_ref() else {
            return Err(Fault::Auth);
        };
        if header.opener.is_finished() {
            if back.avail() > 0 {
                return Err(Fault::Auth);
            }
            self.queue.pop_back();
        }
        self.stuck = false;
        Ok(())
    }

    fn init_header(&mut self, item_idx: usize) -> Result<bool, Fault> {
        let (
            n,
            now_s,
            expected_bytes,
            header_len,
            header_epoch,
            header_salt,
            header_expires,
            slot_play_id,
            slot_piece,
        ) = {
            let item = &self.queue[item_idx];
            if item.header.is_some() {
                return Ok(true);
            }
            let slice = &item.buf[item.buf_pos..];
            let Some((header, header_len)) =
                Header::parse_prefix(slice).map_err(|_| Fault::Auth)?
            else {
                return Ok(false);
            };
            (
                item.index,
                item.now_s,
                item.expected_bytes,
                header_len,
                header.slot.epoch,
                header.salt,
                header.expires_at,
                header.slot.play_id.as_bytes().to_vec(),
                header.slot.piece,
            )
        };
        if header_expires.saturating_add(EXPIRY_GRACE_S) < now_s {
            return Err(Fault::Auth);
        }
        let expected_subchunks = if let Some(total) = expected_bytes {
            let body_len = total.checked_sub(header_len).ok_or(Fault::Auth)?;
            if body_len == 0 || body_len > max_sealed_body_bytes() {
                return Err(Fault::Auth);
            }
            let count = body_len.div_ceil(SEALED_SUBCHUNK_BYTES);
            let last_len = body_len - (count - 1) * SEALED_SUBCHUNK_BYTES;
            if last_len < TAG_BYTES {
                return Err(Fault::Auth);
            }
            Some((u32::try_from(count).map_err(|_| Fault::Auth)?, last_len))
        } else {
            None
        };
        let play_id = PlayId::new(&self.play_id).map_err(|_| Fault::Auth)?;
        let epoch = match &self.keys {
            Some(Keys::Ready { epoch, .. }) => *epoch,
            _ => {
                let Some(Keys::Pending(shared)) = self.keys.take() else {
                    return Err(Fault::Auth);
                };
                let track_id = TrackId::new(&self.track_id).map_err(|_| Fault::Auth)?;
                let transport = TransportKey::derive(
                    &shared,
                    &Agreement {
                        play_id,
                        epoch: header_epoch,
                        track_id,
                        client_pub: &self.client_pub,
                        server_pub: &self.server_pub,
                    },
                )
                .map_err(|_| Fault::Auth)?;
                self.keys = Some(Keys::Ready {
                    transport,
                    epoch: header_epoch.0,
                });
                header_epoch.0
            }
        };
        let Some(Keys::Ready { transport, .. }) = &self.keys else {
            return Err(Fault::Auth);
        };
        let expected_slot = PieceSlot {
            play_id,
            epoch: Epoch(epoch),
            piece: PieceIndex(n),
        };
        let parsed_header = Header {
            slot: PieceSlot {
                play_id: PlayId::new(&slot_play_id).map_err(|_| Fault::Auth)?,
                epoch: header_epoch,
                piece: slot_piece,
            },
            salt: header_salt,
            expires_at: header_expires,
        };
        let key = parsed_header
            .key_for(transport, &expected_slot)
            .map_err(|_| Fault::Auth)?;
        let item = &mut self.queue[item_idx];
        let header_bytes = &item.buf[item.buf_pos..item.buf_pos + header_len];
        let opener = PieceOpener::new(header_bytes, &key).map_err(|_| Fault::Auth)?;
        item.buf_pos += header_len;
        item.compact();
        item.header = Some(OpenedHeader {
            opener,
            expected_subchunks,
        });
        Ok(true)
    }

    fn try_init_back_header(&mut self) -> Result<(), Fault> {
        if let Some(idx) = self.queue.len().checked_sub(1) {
            self.init_header(idx)?;
        }
        Ok(())
    }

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

    pub fn read_stream_info(&mut self) {
        for _ in 0..STREAM_INFO_UNITS {
            if self.info.is_some() || self.fault.is_some() {
                return;
            }
            self.work_unit();
        }
    }

    pub fn prime_start(&mut self) {
        if self.started_playback || self.fault.is_some() || self.late_at.is_some() {
            return;
        }
        for _ in 0..MAX_PRIME_UNITS {
            if self.fault.is_some() || self.late_at.is_some() {
                return;
            }
            let ready = if self.seek.is_some() {
                false
            } else {
                self.info.is_some() && self.ring.len() >= 2048
            };
            if ready {
                return;
            }
            match self.work_unit() {
                Unit::Idle | Unit::Late | Unit::Failed(_) => return,
                _ => {}
            }
        }
    }

    pub fn step_quantum(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        if self.buffering && self.ring.is_empty() && self.fault.is_none() && self.late_at.is_none()
        {
            self.run_budget(4);
        }
        let written = self.render(left, right);
        if self.fault.is_none() && self.late_at.is_none() {
            let low_buffer = self.info.is_none()
                || self.ring.len() < usize::try_from(self.src_rate()).unwrap_or(usize::MAX);
            self.run_budget(if low_buffer { 4 } else { 2 });
        }
        written
    }

    fn run_budget(&mut self, mut heavy_budget: u8) {
        let mut free_steps = 0u8;
        while heavy_budget > 0 && free_steps < 16 {
            match self.work_unit() {
                Unit::Idle | Unit::Late | Unit::Failed(_) => break,
                Unit::NeedBytes | Unit::Skipped => free_steps += 1,
                Unit::Decrypted { .. } => heavy_budget = heavy_budget.saturating_sub(1),
                Unit::Decoded { .. } | Unit::Discarded => {
                    heavy_budget = heavy_budget.saturating_sub(2);
                }
            }
        }
    }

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
        loop {
            if self.queue.is_empty() {
                self.stuck = true;
                return Unit::Idle;
            }
            if self.queue[0].header.is_none() {
                match self.init_header(0) {
                    Ok(true) => {}
                    Ok(false) => {
                        if self.queue[0].complete {
                            return Unit::Failed(Fault::Auth);
                        }
                        self.stuck = true;
                        return Unit::Idle;
                    }
                    Err(fault) => return Unit::Failed(fault),
                }
            }
            let front = &mut self.queue[0];
            let avail = front.avail();
            let Some(header) = front.header.as_mut() else {
                return Unit::Failed(Fault::Auth);
            };
            if header.opener.is_finished() {
                if avail > 0 {
                    return Unit::Failed(Fault::Auth);
                }
                if front.complete {
                    self.queue.pop_front();
                    continue;
                }
                self.stuck = true;
                return Unit::Idle;
            }

            let (need, is_last) = match header.expected_subchunks {
                Some((count, last_len)) => {
                    let is_last = header.opener.next_index() + 1 == count;
                    let need = if is_last {
                        last_len
                    } else {
                        SEALED_SUBCHUNK_BYTES
                    };
                    if avail < need {
                        if front.complete {
                            return Unit::Failed(Fault::Auth);
                        }
                        self.stuck = true;
                        return Unit::Idle;
                    }
                    (need, is_last)
                }
                None => {
                    if avail > SEALED_SUBCHUNK_BYTES {
                        (SEALED_SUBCHUNK_BYTES, false)
                    } else if front.complete {
                        if avail < TAG_BYTES {
                            return Unit::Failed(Fault::Auth);
                        }
                        (avail, true)
                    } else {
                        self.stuck = true;
                        return Unit::Idle;
                    }
                }
            };

            let pos = front.buf_pos;
            let bytes = match header
                .opener
                .open_next(&front.buf[pos..pos + need], is_last)
            {
                Ok(bytes) => bytes,
                Err(_) => return Unit::Failed(Fault::Auth),
            };
            front.buf_pos += need;
            front.opened_subchunks += 1;
            front.compact();
            if is_last && front.complete {
                if front.avail() > 0 {
                    return Unit::Failed(Fault::Auth);
                }
                self.queue.pop_front();
            }
            self.flac.append(&bytes);
            self.need_bytes = false;
            self.stats.subchunks_opened += 1;
            self.stats.max_subchunk_bytes = self.stats.max_subchunk_bytes.max(bytes.len());
            return Unit::Decrypted { bytes: bytes.len() };
        }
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

    pub fn render(&mut self, left: &mut [f32], right: &mut [f32]) -> usize {
        let frames = left.len().min(right.len());
        let src_rate = self.src_rate();
        if src_rate == 0 || self.fault.is_some() {
            left.fill(0.0);
            right.fill(0.0);
            return 0;
        }
        let resume = if self.started_playback {
            usize::try_from(src_rate * RESUME_MS / 1000).unwrap_or(usize::MAX)
        } else {
            usize::try_from(src_rate * RESUME_MS / 1000)
                .unwrap_or(usize::MAX)
                .min(2048)
        };
        if self.buffering
            && (self.ring.len() >= resume || (self.input_done() && !self.ring.is_empty()))
        {
            self.buffering = false;
            self.started_playback = true;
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
