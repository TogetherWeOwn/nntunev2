//! The protected player's engine. It opens sealed pieces and decodes FLAC to
//! PCM, one unit of work per render quantum, so it can run inside an
//! `AudioWorkletProcessor`. All logic is plain Rust and runs natively in tests;
//! `wasm` is the thin browser binding.

#![deny(unsafe_code)]
#![cfg_attr(not(test), deny(clippy::unwrap_used))]

mod flac;
mod identity;
mod session;
mod streaminfo;
#[cfg(target_arch = "wasm32")]
mod wasm;

pub use identity::{Identity, Pending};
pub use session::{Session, State, Stats, Unit, MAX_RATE, MIN_RATE};
pub use streaminfo::StreamInfo;

/// Why a play stopped. The page maps these to its own error codes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// A key, a header or a sub-chunk failed the piece protocol.
    Auth = 1,
    /// The FLAC stream or the order of pieces is not what the engine accepts.
    Decode = 2,
    /// A valid FLAC stream the engine does not play, such as more than 2 channels.
    Unsupported = 3,
}
