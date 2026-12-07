//! Shared unpadded-base64url over the `base64` crate (F-HARD-01).
//!
//! The vault, auth and session modules previously each hand-rolled this
//! encoding; the copies are deleted in favor of this single helper. Pure
//! Rust, `wasm32`-compatible like the existing `aes-gcm`/`hmac`/`sha2`
//! dependencies. Everything decoded through here is GCM-authenticated or
//! HMAC-verified by the caller — decoding never authenticates.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};

/// Encode bytes as unpadded base64url.
pub fn encode(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decode unpadded base64url. Rejects non-alphabet bytes, padding (`=`)
/// and malformed trailing quanta; callers map the error to their own
/// generic error type (never echo input or crypto details).
pub fn decode(s: &str) -> Result<Vec<u8>, base64::DecodeError> {
    URL_SAFE_NO_PAD.decode(s)
}
