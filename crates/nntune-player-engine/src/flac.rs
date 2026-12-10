//! One continuous FLAC byte stream. Pieces are cut by byte offset, so a frame
//! can straddle a piece boundary and this never sees where one ended.

use std::io::{Cursor, ErrorKind};

use claxon::{frame::FrameReader, Block, Error as ClaxonError};

use crate::streaminfo::{StreamInfo, STREAMINFO_BYTES};
use crate::Fault;

#[derive(Debug, Clone, Copy)]
enum Phase {
    Marker,
    BlockHeader,
    Skip { left: usize, last: bool },
    Frames { synced: bool },
}

pub(crate) enum Step {
    NeedBytes,
    Info(StreamInfo),
    /// A false sync was dropped; one frame's worth of work was spent.
    Skipped,
    Frame(Block),
}

pub(crate) struct FlacStream {
    buf: Vec<u8>,
    pos: usize,
    phase: Phase,
    scratch: Vec<i32>,
    pub(crate) false_syncs: u64,
}

impl FlacStream {
    pub(crate) fn new() -> Self {
        Self {
            buf: Vec::new(),
            pos: 0,
            phase: Phase::Marker,
            scratch: Vec::new(),
            false_syncs: 0,
        }
    }

    /// The next bytes are the start of a track: `fLaC` and its metadata.
    pub(crate) fn restart(&mut self) {
        self.clear();
        self.phase = Phase::Marker;
    }

    /// The next bytes are mid-track, so find the next frame by its sync code.
    pub(crate) fn resync(&mut self) {
        self.clear();
        self.phase = Phase::Frames { synced: false };
    }

    fn clear(&mut self) {
        self.buf.clear();
        self.pos = 0;
    }

    pub(crate) fn append(&mut self, bytes: &[u8]) {
        if self.pos > 0 {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        self.buf.extend_from_slice(bytes);
    }

    pub(crate) fn recycle(&mut self, block: Block) {
        self.scratch = block.into_buffer();
    }

    fn avail(&self) -> &[u8] {
        &self.buf[self.pos..]
    }

    /// Runs the cheap header steps itself and stops at the first thing that
    /// costs real work: one frame decode attempt, or a lack of bytes.
    pub(crate) fn step(&mut self) -> Result<Step, Fault> {
        loop {
            match self.phase {
                Phase::Marker => {
                    let Some(head) = self.avail().get(..4) else {
                        return Ok(Step::NeedBytes);
                    };
                    if head != b"fLaC" {
                        return Err(Fault::Decode);
                    }
                    self.pos += 4;
                    self.phase = Phase::BlockHeader;
                }
                Phase::BlockHeader => {
                    let Some(&[head, a, b, c]) = self.avail().first_chunk::<4>() else {
                        return Ok(Step::NeedBytes);
                    };
                    let last = head & 0x80 != 0;
                    let kind = head & 0x7f;
                    let len = (usize::from(a) << 16) | (usize::from(b) << 8) | usize::from(c);
                    if kind == 0x7f {
                        return Err(Fault::Decode);
                    }
                    if kind == 0 {
                        if len != STREAMINFO_BYTES {
                            return Err(Fault::Decode);
                        }
                        let Some(body) = self.avail().get(4..4 + len) else {
                            return Ok(Step::NeedBytes);
                        };
                        let body: &[u8; STREAMINFO_BYTES] =
                            body.try_into().map_err(|_| Fault::Decode)?;
                        let info = StreamInfo::parse(body);
                        self.pos += 4 + len;
                        self.after_block(last);
                        return Ok(Step::Info(info));
                    }
                    self.pos += 4;
                    self.phase = Phase::Skip { left: len, last };
                }
                Phase::Skip { left, last } => {
                    let take = left.min(self.avail().len());
                    self.pos += take;
                    if take < left {
                        self.phase = Phase::Skip {
                            left: left - take,
                            last,
                        };
                        return Ok(Step::NeedBytes);
                    }
                    self.after_block(last);
                }
                Phase::Frames { synced } => return self.frame(synced),
            }
        }
    }

    fn after_block(&mut self, last: bool) {
        self.phase = if last {
            Phase::Frames { synced: true }
        } else {
            Phase::BlockHeader
        };
    }

    fn frame(&mut self, synced: bool) -> Result<Step, Fault> {
        if !synced {
            let avail = self.avail();
            let found = avail
                .windows(2)
                .position(|w| w[0] == 0xff && w[1] & 0xfe == 0xf8);
            match found {
                Some(at) => self.pos += at,
                None => {
                    // Keep a trailing 0xff: its partner may be the next byte.
                    let keep = usize::from(avail.last() == Some(&0xff));
                    self.pos = self.buf.len() - keep;
                    return Ok(Step::NeedBytes);
                }
            }
            self.phase = Phase::Frames { synced: true };
        }

        let mut reader = FrameReader::new(Cursor::new(&self.buf[self.pos..]));
        let result = reader.read_next_or_eof(std::mem::take(&mut self.scratch));
        let used = usize::try_from(reader.into_inner().position()).unwrap_or(usize::MAX);
        match result {
            Ok(Some(block)) => {
                self.pos += used;
                Ok(Step::Frame(block))
            }
            Ok(None) => Ok(Step::NeedBytes),
            Err(ClaxonError::IoError(e)) if e.kind() == ErrorKind::UnexpectedEof => {
                Ok(Step::NeedBytes)
            }
            Err(_) => {
                self.false_syncs += 1;
                self.pos += 1;
                self.phase = Phase::Frames { synced: false };
                Ok(Step::Skipped)
            }
        }
    }
}
