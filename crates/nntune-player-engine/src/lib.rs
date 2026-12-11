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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Fault {
    /// A key, a header or a sub-chunk failed the piece protocol.
    Auth = 1,
    /// The FLAC stream or the order of pieces is not what the engine accepts.
    Decode = 2,
    /// A valid FLAC stream the engine does not play, such as more than 2 channels.
    Unsupported = 3,
}
