//! The verified decode feeds Chromaprint or, if it produces no words, band levels.
//! Fingerprints alone can neither establish identity nor rule out a recording.

use rusty_chromaprint::{Configuration, Fingerprinter};

use crate::band_levels::BandLevels;
use crate::flac_preamble::StreamInfo;

/// Audio fingerprinted from the start, fpcalc's default length.
pub const FINGERPRINT_SECONDS: u64 = 120;
/// Frames converted at a time, so the scratch stays small at any block size.
const PIECE_FRAMES: usize = 4096;
/// Chromaprint's first word needs about 2.72 seconds, so under three the band
/// levels are measured too, in case it makes none.
const SHORT_SECONDS: u64 = 3;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AcousticFingerprint {
    version: &'static str,
    bytes: Vec<u8>,
}

impl AcousticFingerprint {
    /// Bump this version if rusty-chromaprint 0.3.0 `test2`, locked rubato or rustfft,
    /// or the encoding of [`Self::bytes`] changes. The first [`FINGERPRINT_SECONDS`]
    /// keep their native rate and channels, shifted to 16 bits without dither.
    pub const VERSION: &'static str = "rusty-chromaprint-test2/1";

    /// Bump this fallback version for any change to the input span, periodic Hann
    /// window, padding, bands or encoding. For mean channel power `p` relative to
    /// a full-scale square wave, store `floor(2 log2 p) + 100` clamped to 0..255.
    pub const BAND_LEVELS_VERSION: &'static str = "nntune-band-levels/1";

    pub(crate) fn band_levels(bytes: Vec<u8>) -> Self {
        Self {
            version: Self::BAND_LEVELS_VERSION,
            bytes,
        }
    }

    /// [`Self::VERSION`] or [`Self::BAND_LEVELS_VERSION`].
    pub fn version(&self) -> &'static str {
        self.version
    }

    /// Chromaprint's raw 32-bit words in time order, each little-endian: at
    /// most 948 words (3,792 bytes), the number two minutes give. Band levels
    /// are 14 bytes for each whole window in time order, lowest band first:
    /// 2,399 windows for two minutes at common rates, at most 37,562 bytes.
    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }
}

/// Why a verified import has no fingerprint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoFingerprint {
    /// Fewer frames than one band-level window, `sample_rate / 10` rounded down.
    TooShort,
    /// A sample rate under 177 Hz, too low to hold the lowest band.
    Unsupported,
}

#[derive(Default)]
pub(crate) struct FingerprintFeed {
    chromaprint: Chromaprint,
    /// Only for audio Chromaprint may not describe: refused rates and clips
    /// under [`SHORT_SECONDS`].
    fallback: Option<Result<Box<BandLevels>, NoFingerprint>>,
}

impl FingerprintFeed {
    pub(crate) fn start(&mut self, info: &StreamInfo) {
        self.chromaprint = Chromaprint::start(info);
        let short = info.total_samples < SHORT_SECONDS * u64::from(info.sample_rate);
        if short || matches!(self.chromaprint, Chromaprint::Unsupported) {
            self.fallback = Some(BandLevels::start(info));
        }
    }

    /// One frame's interleaved samples, in stream order.
    pub(crate) fn frame(&mut self, depth: u8, pcm: &[i32]) {
        self.chromaprint.frame(depth, pcm);
        if let Some(Ok(bands)) = &mut self.fallback {
            bands.frame(depth, pcm);
        }
    }

    pub(crate) fn finish(self) -> Result<AcousticFingerprint, NoFingerprint> {
        let chromaprint = self.chromaprint.finish();
        match self.fallback {
            Some(fallback) if chromaprint.is_err() => fallback?.finish(),
            _ => chromaprint,
        }
    }
}

#[derive(Default)]
enum Chromaprint {
    #[default]
    Waiting,
    Feeding {
        fingerprinter: Box<Fingerprinter>,
        channels: usize,
        frames_left: u64,
        s16: Vec<i16>,
    },
    Unsupported,
}

impl Chromaprint {
    fn start(info: &StreamInfo) -> Self {
        let mut fingerprinter = Box::new(Fingerprinter::new(&Configuration::preset_test2()));
        match fingerprinter.start(info.sample_rate, u32::from(info.channels)) {
            Ok(()) => Self::Feeding {
                fingerprinter,
                channels: usize::from(info.channels),
                frames_left: u64::from(info.sample_rate) * FINGERPRINT_SECONDS,
                s16: Vec::new(),
            },
            Err(_) => Self::Unsupported,
        }
    }

    fn frame(&mut self, depth: u8, pcm: &[i32]) {
        let Self::Feeding {
            fingerprinter,
            channels,
            frames_left,
            s16,
        } = self
        else {
            return;
        };
        let frames =
            (pcm.len() / *channels).min(usize::try_from(*frames_left).unwrap_or(usize::MAX));
        for piece in pcm[..frames * *channels].chunks(PIECE_FRAMES * *channels) {
            s16.clear();
            s16.extend(piece.iter().map(|&sample| to_s16(sample, depth)));
            fingerprinter.consume(s16);
        }
        *frames_left -= frames as u64;
    }

    fn finish(self) -> Result<AcousticFingerprint, NoFingerprint> {
        let mut fingerprinter = match self {
            Self::Feeding { fingerprinter, .. } => fingerprinter,
            Self::Waiting => return Err(NoFingerprint::TooShort),
            Self::Unsupported => return Err(NoFingerprint::Unsupported),
        };
        fingerprinter.finish();
        let words = fingerprinter.fingerprint();
        if words.is_empty() {
            return Err(NoFingerprint::TooShort);
        }
        Ok(AcousticFingerprint {
            version: AcousticFingerprint::VERSION,
            bytes: words.iter().flat_map(|word| word.to_le_bytes()).collect(),
        })
    }
}

/// FFmpeg's FLAC decode followed by its conversion to 16 bits, which is what
/// fpcalc fingerprints: an arithmetic shift with no dither. Every sample of a
/// `depth`-bit stream fits in 16 bits after it.
fn to_s16(sample: i32, depth: u8) -> i16 {
    if depth >= 16 {
        (sample >> (depth - 16)) as i16
    } else {
        (sample << (16 - depth)) as i16
    }
}
