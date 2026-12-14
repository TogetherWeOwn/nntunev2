//! Decodes a whole FLAC stream and confirms its STREAMINFO audio checksum
//! without keeping any of it.

use crate::flac_stream::FlacStream;

#[derive(Default)]
pub struct FlacCheck(FlacStream);

impl FlacCheck {
    pub fn push(&mut self, input: &[u8]) -> bool {
        self.0.push(input).is_ok()
    }

    pub fn finish(self) -> bool {
        self.0.finish_with_index().is_ok()
    }
}
