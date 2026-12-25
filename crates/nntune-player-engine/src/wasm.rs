//! The browser binding: numbers and byte arrays only, so the generated glue
//! needs no string decoding inside an `AudioWorkletGlobalScope`.

#![allow(
    unsafe_code,
    reason = "wasm-bindgen's generated glue; nothing hand-written here is unsafe"
)]

use wasm_bindgen::prelude::*;

use crate::{Identity, Pending, Session, State};

const NONE: u32 = 0;

#[wasm_bindgen]
pub struct Engine {
    identity: Identity,
    pending: Option<Pending>,
    session: Option<Session>,
    out_rate: u32,
}

fn code<T>(result: Result<T, crate::Fault>) -> u32 {
    result.map_or_else(|fault| fault as u32, |_| NONE)
}

#[wasm_bindgen]
impl Engine {
    #[wasm_bindgen(constructor)]
    pub fn new(out_rate: u32) -> Engine {
        Engine {
            identity: Identity::default(),
            pending: None,
            session: None,
            out_rate,
        }
    }

    /// The piece protocol version this engine speaks.
    pub fn protocol() -> u32 {
        u32::from(nntune_piece::PROTOCOL_VERSION)
    }

    /// A fresh key pair from 32 random bytes. Returns the 65-byte public key,
    /// or nothing when the seed is not 32 bytes.
    pub fn begin(&mut self, seed: &[u8]) -> Vec<u8> {
        let Ok(seed) = <[u8; 32]>::try_from(seed) else {
            return Vec::new();
        };
        match self.identity.begin(&seed) {
            Ok(pending) => {
                let public = pending.public().as_bytes().to_vec();
                self.pending = Some(pending);
                public
            }
            Err(_) => Vec::new(),
        }
    }

    pub fn open(
        &mut self,
        play_id: &[u8],
        track_id: &[u8],
        server_pub: &[u8],
        duration_ms: f64,
    ) -> u32 {
        self.session = None;
        let Some(pending) = self.pending.take() else {
            return crate::Fault::Auth as u32;
        };
        let opened = Session::open(
            &pending,
            play_id,
            track_id,
            server_pub,
            duration_ms as u64,
            self.out_rate,
        );
        match opened {
            Ok(session) => {
                self.session = Some(session);
                NONE
            }
            Err(fault) => fault as u32,
        }
    }

    #[wasm_bindgen(skip_jsdoc)]
    pub fn push_part(
        &mut self,
        n: u32,
        bytes: Vec<u8>,
        now_s: f64,
        first: bool,
        last: bool,
    ) -> u32 {
        self.session
            .as_mut()
            .map_or(crate::Fault::Decode as u32, |s| {
                code(s.push_part(n, bytes, now_s as u64, first, last))
            })
    }

    pub fn read_stream_info(&mut self) {
        if let Some(s) = &mut self.session {
            s.read_stream_info();
        }
    }

    pub fn seek(&mut self, ms: f64, allow_late: bool) -> u32 {
        self.session
            .as_mut()
            .map_or(crate::Fault::Decode as u32, |s| {
                code(s.seek(ms, allow_late))
            })
    }

    pub fn finish_input(&mut self) {
        if let Some(s) = &mut self.session {
            s.finish_input();
        }
    }

    pub fn set_playing(&mut self, playing: bool) {
        if let Some(s) = &mut self.session {
            s.set_playing(playing);
        }
    }

    pub fn set_rate(&mut self, rate: f64) {
        if let Some(s) = &mut self.session {
            s.set_rate(rate);
        }
    }

    /// Render into `left` and `right`, then do one unit of decrypt or decode.
    pub fn process(&mut self, left: &mut [f32], right: &mut [f32]) -> u32 {
        let Some(s) = &mut self.session else {
            left.fill(0.0);
            right.fill(0.0);
            return 0;
        };
        let written = s.render(left, right);
        s.work_unit();
        written as u32
    }

    /// 0 paused, 1 playing, 2 buffering, 3 ended, 4 faulted, 5 no session.
    pub fn state(&self) -> u32 {
        self.session.as_ref().map_or(5, |s| match s.state() {
            State::Paused => 0,
            State::Playing => 1,
            State::Buffering => 2,
            State::Ended => 3,
            State::Faulted => 4,
        })
    }

    /// 0 none, else 1 auth, 2 decode, 3 unsupported.
    pub fn fault(&self) -> u32 {
        self.session
            .as_ref()
            .and_then(Session::fault)
            .map_or(NONE, |f| f as u32)
    }

    pub fn position_ms(&self) -> f64 {
        self.session.as_ref().map_or(0.0, Session::position_ms)
    }

    pub fn decoded_until_ms(&self) -> f64 {
        self.session.as_ref().map_or(0.0, Session::decoded_until_ms)
    }

    pub fn has_stream_info(&self) -> bool {
        self.session.as_ref().is_some_and(Session::has_stream_info)
    }

    pub fn starved(&self) -> bool {
        self.session.as_ref().is_some_and(Session::starved)
    }

    pub fn queued_pieces(&self) -> u32 {
        self.session
            .as_ref()
            .map_or(0, |s| s.queued_pieces() as u32)
    }

    pub fn seek_ready(&self) -> bool {
        self.session.as_ref().is_some_and(Session::seek_ready)
    }

    /// Where the last seek landed after its target, or -1.
    pub fn late_ms(&self) -> f64 {
        self.session
            .as_ref()
            .and_then(Session::late_ms)
            .unwrap_or(-1.0)
    }

    /// Drop the play and its keys. A key pair made by `begin` for the next play stays.
    pub fn close(&mut self) {
        self.session = None;
    }
}
