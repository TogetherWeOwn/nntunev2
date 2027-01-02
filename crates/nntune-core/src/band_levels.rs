//! For audio Chromaprint cannot describe, measure mean channel power in
//! 14 half-octave bands from 62.5 Hz to 8 kHz. Use a 100 ms Hann window
//! with half-window steps. Bands above Nyquist stay at the floor.

use std::array;
use std::f64::consts::{PI, SQRT_2};
use std::ops::Range;

use crate::flac_fingerprint::{AcousticFingerprint, NoFingerprint, FINGERPRINT_SECONDS};
use crate::flac_preamble::StreamInfo;

const BANDS: usize = 14;
/// Level 0 is a band 149 dB or more below a full-scale square wave.
const FLOOR_STEPS: i32 = 100;

pub(crate) struct BandLevels {
    channels: usize,
    hop: usize,
    window: Vec<f64>,
    bins: [Range<usize>; BANDS],
    /// Turns a band's summed squared magnitudes into mean power per channel.
    scale: f64,
    twiddles: Vec<(f64, f64)>,
    re: Vec<f64>,
    im: Vec<f64>,
    /// Interleaved samples scaled to ±1, from the current window's start.
    pending: Vec<f64>,
    frames_left: u64,
    levels: Vec<u8>,
}

impl BandLevels {
    pub(crate) fn start(info: &StreamInfo) -> Result<Box<Self>, NoFingerprint> {
        let rate = f64::from(info.sample_rate);
        let edges: [f64; BANDS + 1] = array::from_fn(|edge| {
            let octave = 62.5 * f64::from(1_u32 << (edge / 2));
            if edge % 2 == 1 {
                octave * SQRT_2
            } else {
                octave
            }
        });
        // The lowest band must lie wholly below Nyquist: 177 Hz or more.
        if rate < 2.0 * edges[1] {
            return Err(NoFingerprint::Unsupported);
        }
        let length = (info.sample_rate / 10) as usize;
        let size = length.next_power_of_two();
        let first = |hz: f64| {
            (1..size / 2)
                .find(|&bin| bin as f64 * rate / size as f64 >= hz)
                .unwrap_or(size / 2)
        };
        let window: Vec<f64> = (0..length)
            .map(|n| 0.5 - 0.5 * (2.0 * PI * n as f64 / length as f64).cos())
            .collect();
        let energy: f64 = window.iter().map(|weight| weight * weight).sum();
        let channels = usize::from(info.channels);
        Ok(Box::new(Self {
            channels,
            hop: length / 2,
            bins: array::from_fn(|band| first(edges[band])..first(edges[band + 1])),
            scale: 1.0 / (size as f64 * energy * channels as f64),
            twiddles: (0..size / 2)
                .map(|k| {
                    let angle = -2.0 * PI * k as f64 / size as f64;
                    (angle.cos(), angle.sin())
                })
                .collect(),
            re: vec![0.0; size],
            im: vec![0.0; size],
            pending: Vec::with_capacity(length * channels),
            frames_left: u64::from(info.sample_rate) * FINGERPRINT_SECONDS,
            levels: Vec::new(),
            window,
        }))
    }

    /// One frame's interleaved samples, in stream order.
    pub(crate) fn frame(&mut self, depth: u8, pcm: &[i32]) {
        let unit = 1.0 / f64::from(1_u32 << (depth - 1));
        let frames = (pcm.len() / self.channels)
            .min(usize::try_from(self.frames_left).unwrap_or(usize::MAX));
        self.frames_left -= frames as u64;
        let full = self.window.len() * self.channels;
        for &sample in &pcm[..frames * self.channels] {
            self.pending.push(f64::from(sample) * unit);
            if self.pending.len() == full {
                self.measure();
                self.pending.drain(..self.hop * self.channels);
            }
        }
    }

    pub(crate) fn finish(self) -> Result<AcousticFingerprint, NoFingerprint> {
        if self.levels.is_empty() {
            return Err(NoFingerprint::TooShort);
        }
        Ok(AcousticFingerprint::band_levels(self.levels))
    }

    /// Two channels share one transform as its real and imaginary parts.
    /// Their summed power at bin `k` is half of `|Z[k]|² + |Z[size - k]|²`.
    fn measure(&mut self) {
        let Self {
            channels,
            window,
            bins,
            twiddles,
            re,
            im,
            pending,
            ..
        } = self;
        let size = re.len();
        let mut power = [0.0; BANDS];
        for pair in (0..*channels).step_by(2) {
            for (n, weight) in window.iter().enumerate() {
                let at = n * *channels + pair;
                re[n] = pending[at] * weight;
                im[n] = if pair + 1 < *channels {
                    pending[at + 1] * weight
                } else {
                    0.0
                };
            }
            re[window.len()..].fill(0.0);
            im[window.len()..].fill(0.0);
            fft(twiddles, re, im);
            for (band, bins) in power.iter_mut().zip(bins.iter()) {
                for bin in bins.clone() {
                    let mirror = size - bin;
                    *band += re[bin] * re[bin]
                        + im[bin] * im[bin]
                        + re[mirror] * re[mirror]
                        + im[mirror] * im[mirror];
                }
            }
        }
        let scale = self.scale;
        self.levels.extend(power.map(|power| level(power * scale)));
    }
}

/// `floor(2 log2 power)`, steps of 1.5 dB, read from the bits so every
/// platform agrees, then raised by [`FLOOR_STEPS`] and clamped to a byte.
fn level(power: f64) -> u8 {
    let bits = power.to_bits();
    let exponent = ((bits >> 52) & 0x7ff) as i32 - 1023;
    let mantissa = f64::from_bits(bits & 0x000f_ffff_ffff_ffff | 0x3ff0_0000_0000_0000);
    let steps = 2 * exponent + i32::from(mantissa >= SQRT_2);
    (steps + FLOOR_STEPS).clamp(0, 255) as u8
}

/// In-place radix-2 decimation-in-time transform of a power-of-two length.
fn fft(twiddles: &[(f64, f64)], re: &mut [f64], im: &mut [f64]) {
    let size = re.len();
    let shift = usize::BITS - size.trailing_zeros();
    for i in 0..size {
        let j = i.reverse_bits() >> shift;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }
    let mut half = 1;
    while half < size {
        let stride = size / (2 * half);
        for start in (0..size).step_by(2 * half) {
            for k in 0..half {
                let (wr, wi) = twiddles[k * stride];
                let (a, b) = (start + k, start + k + half);
                let tr = re[b] * wr - im[b] * wi;
                let ti = re[b] * wi + im[b] * wr;
                re[b] = re[a] - tr;
                im[b] = im[a] - ti;
                re[a] += tr;
                im[a] += ti;
            }
        }
        half *= 2;
    }
}
