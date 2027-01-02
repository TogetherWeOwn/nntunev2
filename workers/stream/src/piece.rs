use aes_gcm::{
    aead::{Aead, KeyInit, Payload},
    Aes256Gcm, Nonce,
};
use hkdf::Hkdf;
use sha2::Sha256;
use std::cell::RefCell;
use std::ops::Range;
use std::task::{ready, Context, Poll};

use nntune_core::original_source::SourceError;
use nntune_core::playback_custody::MAX_PLAY_OPEN_BODY_BYTES;
use nntune_piece::{
    Agreement, Epoch, Header, PieceGeometry, PieceIndex, PieceKey, PieceSealer, PieceSlot, PlayId,
    PublicKey, Salt, SharedSecret, TrackId, TransportKey, PROTOCOL_VERSION, SALT_BYTES,
};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use crate::api_error::ApiError;
use crate::clock::{AdmitRequest, Clocks, MAX_SLOTS};
use crate::delivered::{validate_delivered, DeliveredInterval, MAX_DELIVERED_REQUEST_BYTES};
use crate::meter::is_valid_key_field;
use crate::original_play::OriginalWriter;
use crate::probe::{ProbeError, ProbeReply, MAX_USER_ID_LEN};

pub const MAX_OPEN_PLAYS: usize = 8;
pub const MAX_OPEN_SECS: u64 = 24 * 60 * 60;
pub const MAX_PLAY_OPEN_REQUEST_BYTES: usize = MAX_PLAY_OPEN_BODY_BYTES;
pub const MAX_PIECE_REQUEST_BYTES: usize = 2 * MAX_DELIVERED_REQUEST_BYTES;
pub const MAX_PIECE_PLAINTEXT_BYTES: u64 = 8 << 20;
pub const PIECE_ADVISORY_SECS: u64 = 30;
const OPEN_PLAY_VERSION: u8 = 2;

pub fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub fn hex_decode<const N: usize>(text: &str) -> Option<[u8; N]> {
    if text.len() != 2 * N || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    let mut out = [0; N];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

pub struct AtRest(Zeroizing<Vec<u8>>);

const AT_REST_LABEL: &[u8] = b"nntune-open-play-at-rest-v1";
const AT_REST_SALT_BYTES: usize = 16;
const MIN_AT_REST_SECRET_BYTES: usize = 32;

impl AtRest {
    pub fn new(secret: &[u8]) -> Option<Self> {
        (secret.len() >= MIN_AT_REST_SECRET_BYTES).then(|| Self(Zeroizing::new(secret.to_vec())))
    }

    fn cipher(&self, salt: &[u8]) -> Option<Aes256Gcm> {
        let mut key = Zeroizing::new([0u8; 32]);
        Hkdf::<Sha256>::new(Some(salt), &self.0)
            .expand(AT_REST_LABEL, &mut *key)
            .ok()?;
        Aes256Gcm::new_from_slice(&*key).ok()
    }

    fn seal(
        &self,
        bound: &Bound<'_>,
        key: &[u8; 32],
        fill: &mut dyn FnMut(&mut [u8]) -> bool,
    ) -> Option<String> {
        let mut salt = [0; AT_REST_SALT_BYTES];
        if !fill(&mut salt) {
            return None;
        }
        let sealed = self
            .cipher(&salt)?
            .encrypt(
                &Nonce::default(),
                Payload {
                    msg: key,
                    aad: &bound.aad(),
                },
            )
            .ok()?;
        Some(hex_encode(&[&salt[..], &sealed].concat()))
    }

    fn open(&self, bound: &Bound<'_>, sealed: &str) -> Option<Zeroizing<[u8; 32]>> {
        let bytes = decode_hex_vec(sealed)?;
        let (salt, sealed) = bytes.split_at_checked(AT_REST_SALT_BYTES)?;
        let key = Zeroizing::new(
            self.cipher(salt)?
                .decrypt(
                    &Nonce::default(),
                    Payload {
                        msg: sealed,
                        aad: &bound.aad(),
                    },
                )
                .ok()?,
        );
        <[u8; 32]>::try_from(key.as_slice())
            .ok()
            .map(Zeroizing::new)
    }
}

fn decode_hex_vec(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2)
        || !text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    (0..text.len() / 2)
        .map(|i| u8::from_str_radix(&text[2 * i..2 * i + 2], 16).ok())
        .collect()
}

struct Bound<'a> {
    play_id: &'a str,
    epoch: u64,
    track_id: &'a str,
    expires_at: u64,
}

impl Bound<'_> {
    fn aad(&self) -> Vec<u8> {
        let mut aad = Vec::new();
        for field in [self.play_id.as_bytes(), self.track_id.as_bytes()] {
            aad.extend_from_slice(&(field.len() as u32).to_be_bytes());
            aad.extend_from_slice(field);
        }
        aad.extend_from_slice(&self.epoch.to_be_bytes());
        aad.extend_from_slice(&self.expires_at.to_be_bytes());
        aad
    }
}

#[derive(Serialize, Deserialize)]
pub struct OpenPlay {
    #[serde(default = "legacy_protocol")]
    pub protocol: u8,
    pub version: u8,
    pub play_id: String,
    pub epoch: u64,
    pub track_id: String,
    #[serde(default)]
    pub sealed_key: String,
    pub expires_at: u64,
}

impl OpenPlay {
    fn bound(&self) -> Bound<'_> {
        Bound {
            play_id: &self.play_id,
            epoch: self.epoch,
            track_id: &self.track_id,
            expires_at: self.expires_at,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
pub struct OpenPlays(Vec<OpenPlay>);

impl OpenPlays {
    pub fn prune(&mut self, now_unix: u64) -> bool {
        let before = self.0.len();
        self.0
            .retain(|play| play.version == OPEN_PLAY_VERSION && play.expires_at > now_unix);
        self.0.len() != before
    }

    fn insert(&mut self, play: OpenPlay, now_unix: u64) {
        self.prune(now_unix);
        self.0.retain(|open| open.play_id != play.play_id);
        while self.0.len() >= MAX_OPEN_PLAYS {
            self.0.remove(0);
        }
        self.0.push(play);
    }

    pub fn find(&self, play_id: &str, epoch: u64, now_unix: u64) -> Option<&OpenPlay> {
        self.0.iter().find(|play| {
            play.play_id == play_id
                && play.epoch == epoch
                && play.version == OPEN_PLAY_VERSION
                && play.expires_at > now_unix
        })
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

pub struct PlayOpen {
    pub protocol: u8,
    pub user_id: String,
    pub play_id: String,
    pub epoch: u64,
    pub track_id: String,
    pub client_pub: PublicKey,
    pub expires_at: u64,
}

impl PlayOpen {
    pub fn check_owner(&self, pool_user: &str) -> Result<(), ProbeError> {
        if self.user_id == pool_user {
            Ok(())
        } else {
            Err(ProbeError::BadRequest("play is for another user"))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawPlayOpen {
    #[serde(default = "legacy_protocol")]
    protocol: u8,
    user_id: String,
    play_id: String,
    epoch: u64,
    track_id: String,
    client_pub: String,
    expires_at: u64,
}

fn legacy_protocol() -> u8 {
    2
}

pub fn parse_play_open(body: &[u8]) -> Result<PlayOpen, ProbeError> {
    if body.len() > MAX_PLAY_OPEN_REQUEST_BYTES {
        return Err(ProbeError::TooLarge);
    }
    let raw: RawPlayOpen = serde_json::from_slice(body)
        .map_err(|_| ProbeError::BadRequest("body must be a play-open request"))?;
    let client_pub = hex_decode::<65>(&raw.client_pub)
        .and_then(|bytes| PublicKey::parse(&bytes).ok())
        .ok_or(ProbeError::BadRequest("client_pub is not a P-256 point"))?;
    if !is_valid_key_field(&raw.user_id, MAX_USER_ID_LEN)
        || !is_valid_key_field(&raw.play_id, 512)
        || !is_valid_key_field(&raw.track_id, 512)
    {
        return Err(ProbeError::BadRequest("invalid user, play or track id"));
    }
    if !(PROTOCOL_VERSION - 1..=PROTOCOL_VERSION).contains(&raw.protocol) {
        return Err(ProbeError::BadRequest("unsupported player protocol"));
    }
    Ok(PlayOpen {
        protocol: raw.protocol,
        user_id: raw.user_id,
        play_id: raw.play_id,
        epoch: raw.epoch,
        track_id: raw.track_id,
        client_pub,
        expires_at: raw.expires_at,
    })
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlayOpenReply {
    pub server_pub: String,
    pub protocol: u8,
}

impl From<PlayOpenReply> for ProbeReply {
    fn from(reply: PlayOpenReply) -> Self {
        ProbeReply {
            status: 200,
            body: serde_json::to_string(&reply).unwrap_or_default(),
            retry_after_secs: None,
        }
    }
}

pub fn busy() -> ProbeError {
    ProbeError::Busy {
        retry_after_ms: 1000,
    }
}

fn ephemeral_key(
    fill: &mut dyn FnMut(&mut [u8]) -> bool,
) -> Option<(Zeroizing<[u8; 32]>, PublicKey)> {
    for _ in 0..4 {
        let mut secret = Zeroizing::new([0; 32]);
        if !fill(&mut *secret) {
            return None;
        }
        if let Ok(public) = PublicKey::from_secret(&secret) {
            return Some((secret, public));
        }
    }
    None
}

pub fn open_play(
    plays: &mut OpenPlays,
    at_rest: &AtRest,
    request: &PlayOpen,
    now_unix: u64,
    fill: &mut dyn FnMut(&mut [u8]) -> bool,
) -> Result<PlayOpenReply, ProbeError> {
    if request.expires_at <= now_unix || request.expires_at - now_unix > MAX_OPEN_SECS {
        return Err(ProbeError::BadRequest("play expiry is out of range"));
    }
    let invalid = ProbeError::BadRequest("play could not be keyed");
    let (secret, server_pub) = ephemeral_key(fill).ok_or_else(busy)?;
    let shared = SharedSecret::agree(&secret, &request.client_pub).map_err(|_| invalid)?;
    let transport = TransportKey::derive_for(
        request.protocol,
        &shared,
        &Agreement {
            play_id: PlayId::new(request.play_id.as_bytes()).map_err(|_| invalid)?,
            epoch: Epoch(request.epoch),
            track_id: TrackId::new(request.track_id.as_bytes()).map_err(|_| invalid)?,
            client_pub: &request.client_pub,
            server_pub: &server_pub,
        },
    )
    .map_err(|_| invalid)?;
    let bound = Bound {
        play_id: &request.play_id,
        epoch: request.epoch,
        track_id: &request.track_id,
        expires_at: request.expires_at,
    };
    let sealed_key = at_rest
        .seal(&bound, transport.as_bytes(), fill)
        .ok_or_else(busy)?;
    plays.insert(
        OpenPlay {
            protocol: request.protocol,
            version: OPEN_PLAY_VERSION,
            play_id: request.play_id.clone(),
            epoch: request.epoch,
            track_id: request.track_id.clone(),
            sealed_key,
            expires_at: request.expires_at,
        },
        now_unix,
    );
    Ok(PlayOpenReply {
        server_pub: hex_encode(server_pub.as_bytes()),
        protocol: request.protocol,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PieceRequest {
    pub slot: u32,
    pub play_id: String,
    pub epoch: u64,
    pub n: u32,
    pub cost_ms: u64,
    pub delivered: DeliveredInterval,
}

pub fn parse_piece_request(body: &[u8], pool_user: &str) -> Result<PieceRequest, ProbeError> {
    if body.len() > MAX_PIECE_REQUEST_BYTES {
        return Err(ProbeError::TooLarge);
    }
    let request: PieceRequest = serde_json::from_slice(body)
        .map_err(|_| ProbeError::BadRequest("body must be a piece request"))?;
    if request.slot >= MAX_SLOTS
        || !is_valid_key_field(&request.play_id, 512)
        || request.cost_ms == 0
    {
        return Err(ProbeError::BadRequest("invalid slot, play_id or cost"));
    }
    validate_delivered(&request.delivered, pool_user)?;
    if request.delivered.play_id != request.play_id {
        return Err(ProbeError::BadRequest("report is for another play"));
    }
    Ok(request)
}

#[derive(PartialEq, Eq, Serialize, Deserialize)]
pub struct PieceReply {
    #[serde(default = "legacy_protocol")]
    pub protocol: u8,
    pub salt: String,
    pub piece_key: String,
}

impl std::fmt::Debug for PieceReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PieceReply")
            .field("salt", &self.salt)
            .field("piece_key", &"<redacted>")
            .finish()
    }
}

impl PieceReply {
    pub fn decode(&self) -> Option<(Salt, PieceKey)> {
        Some((
            hex_decode::<SALT_BYTES>(&self.salt)?,
            PieceKey::from_bytes(hex_decode::<32>(&self.piece_key)?),
        ))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum PieceOutcome {
    Granted(PieceReply),
    NoPlay,
    Exhausted { retry_after_ms: u64 },
    Failed(ProbeError),
}

impl From<PieceOutcome> for ProbeReply {
    fn from(outcome: PieceOutcome) -> Self {
        match outcome {
            PieceOutcome::Granted(reply) => ProbeReply {
                status: 200,
                body: serde_json::to_string(&reply).unwrap_or_default(),
                retry_after_secs: None,
            },
            PieceOutcome::NoPlay => ProbeReply {
                status: 404,
                body: r#"{"error":"not_found"}"#.to_string(),
                retry_after_secs: None,
            },
            PieceOutcome::Exhausted { retry_after_ms } => ProbeReply {
                status: 429,
                body: serde_json::json!({ "error": crate::clock::EXHAUSTED_CODE }).to_string(),
                retry_after_secs: Some(retry_after_ms.div_ceil(1_000).max(1)),
            },
            PieceOutcome::Failed(error) => ProbeReply {
                status: error.status(),
                body: serde_json::json!({ "error": error.code() }).to_string(),
                retry_after_secs: error.retry_after_secs(),
            },
        }
    }
}

fn piece_key(
    protocol: u8,
    transport: &TransportKey,
    request: &PieceRequest,
    salt: &Salt,
) -> Option<PieceKey> {
    let slot = PieceSlot {
        play_id: PlayId::new(request.play_id.as_bytes()).ok()?,
        epoch: Epoch(request.epoch),
        piece: PieceIndex(request.n),
    };
    PieceKey::derive_for(protocol, transport, &slot, salt).ok()
}

pub async fn admit_piece(
    plays: &OpenPlays,
    at_rest: &AtRest,
    clocks: &RefCell<Clocks>,
    now_ms: u64,
    request: &PieceRequest,
    fill: &mut dyn FnMut(&mut [u8]) -> bool,
    record: impl AsyncFnOnce(&DeliveredInterval) -> Result<(), ProbeError>,
) -> PieceOutcome {
    let Some(play) = plays
        .find(&request.play_id, request.epoch, now_ms / 1000)
        .filter(|play| play.track_id == request.delivered.track_id)
    else {
        return PieceOutcome::NoPlay;
    };
    let Some(transport) = at_rest.open(&play.bound(), &play.sealed_key) else {
        return PieceOutcome::NoPlay;
    };
    let mut salt = [0; SALT_BYTES];
    if !fill(&mut salt) {
        return PieceOutcome::Failed(busy());
    }
    let Some(key) = piece_key(
        play.protocol,
        &TransportKey::from_bytes(*transport),
        request,
        &salt,
    ) else {
        return PieceOutcome::Failed(ProbeError::BadRequest("piece could not be keyed"));
    };
    let admit = AdmitRequest {
        slot: request.slot,
        play_id: request.play_id.clone(),
        cost_ms: request.cost_ms,
        enforce: true,
        delivered: None,
    };
    if !clocks.borrow().would_refuse(now_ms, &admit) {
        if let Err(error) = record(&request.delivered).await {
            return PieceOutcome::Failed(error);
        }
    }
    let reply = clocks.borrow_mut().admit(now_ms, &admit);
    if !reply.granted {
        return PieceOutcome::Exhausted {
            retry_after_ms: reply.retry_after_ms,
        };
    }
    PieceOutcome::Granted(PieceReply {
        protocol: play.protocol,
        salt: hex_encode(&salt),
        piece_key: hex_encode(key.as_bytes()),
    })
}

pub const PASS_SECS: u64 = 300;

pub struct Passes<V> {
    held: std::collections::HashMap<[u8; 32], (V, u64)>,
}

impl<V> Default for Passes<V> {
    fn default() -> Self {
        Self {
            held: Default::default(),
        }
    }
}

impl<V> Passes<V> {
    const MAX: usize = 64;

    pub fn get_mut(&mut self, key: &[u8; 32], now_unix: u64) -> Option<&mut V> {
        self.held
            .get_mut(key)
            .filter(|(_, until)| *until > now_unix)
            .map(|(value, _)| value)
    }

    pub fn insert(&mut self, key: [u8; 32], value: V, until: u64, now_unix: u64) {
        if self.held.len() >= Self::MAX {
            self.held.retain(|_, (_, held)| *held > now_unix);
        }
        if self.held.len() >= Self::MAX {
            self.held.clear();
        }
        self.held.insert(key, (value, until));
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct PiecePlan {
    pub range: Range<u64>,
    pub cost_ms: u64,
}

impl PiecePlan {
    pub fn range_header(&self) -> String {
        format!("bytes={}-{}", self.range.start, self.range.end - 1)
    }
}

/// Only range planning uses the relative index. Keep the route index in the
/// sealed header so a short piece cannot stand in for a ten-second piece.
pub fn route_piece(len: u64, duration_ms: u64, index: u32) -> Result<PiecePlan, ApiError> {
    let (n, geometry) = match index.checked_sub(nntune_piece::SHORT_PIECE_BASE) {
        Some(n) => (n, PieceGeometry::short(len, duration_ms)),
        None => (index, PieceGeometry::new(len, duration_ms)),
    };
    let geometry = geometry.map_err(|_| ApiError::internal_error())?;
    plan_piece(&geometry, n)
}

pub fn plan_piece(geometry: &PieceGeometry, n: u32) -> Result<PiecePlan, ApiError> {
    let range = geometry
        .piece_range(PieceIndex(n))
        .ok_or_else(ApiError::not_found)?;
    let bytes = range.end - range.start;
    if bytes > MAX_PIECE_PLAINTEXT_BYTES {
        return Err(ApiError::corrupt_content());
    }
    Ok(PiecePlan {
        cost_ms: geometry.audio_ms(bytes),
        range,
    })
}

pub fn sealer(
    play_id: &str,
    epoch: u64,
    n: u32,
    reply: &PieceReply,
    expires_at: u64,
    plaintext_len: u64,
) -> Option<PieceSealer> {
    let (salt, key) = reply.decode()?;
    let header = Header {
        slot: PieceSlot {
            play_id: PlayId::new(play_id.as_bytes()).ok()?,
            epoch: Epoch(epoch),
            piece: PieceIndex(n),
        },
        salt,
        expires_at,
    };
    PieceSealer::new_for(
        reply.protocol,
        &header,
        &key,
        usize::try_from(plaintext_len).ok()?,
    )
    .ok()
}

/// Seals the bytes of a piece and sends each sub-chunk on as soon as it is full.
pub struct SealingWriter<W> {
    inner: W,
    sealer: PieceSealer,
    plain: Vec<u8>,
    sealed: Vec<u8>,
    sent: usize,
}

impl<W: OriginalWriter> SealingWriter<W> {
    pub fn new(inner: W, sealer: PieceSealer) -> Self {
        Self {
            inner,
            plain: Vec::new(),
            sealed: sealer.header_bytes().to_vec(),
            sealer,
            sent: 0,
        }
    }

    fn poll_send(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), SourceError>> {
        while self.sent < self.sealed.len() {
            match ready!(self.inner.poll_write(cx, &self.sealed[self.sent..]))? {
                0 => return Poll::Ready(Err(SourceError::Transport)),
                count => self.sent += count,
            }
        }
        self.sealed.clear();
        self.sent = 0;
        Poll::Ready(Ok(()))
    }
}

impl<W: OriginalWriter> OriginalWriter for SealingWriter<W> {
    fn poll_cancel(&mut self, cx: &mut Context<'_>) -> Poll<SourceError> {
        self.inner.poll_cancel(cx)
    }

    fn poll_write(
        &mut self,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<Result<usize, SourceError>> {
        ready!(self.poll_send(cx))?;
        let mut rest = bytes;
        while !rest.is_empty() {
            let len = self.sealer.next_len().ok_or(SourceError::Bounds)?;
            let (part, after) = rest.split_at(rest.len().min(len - self.plain.len()));
            self.plain.extend_from_slice(part);
            rest = after;
            if self.plain.len() == len {
                let sealed = self.sealer.seal_next(&self.plain);
                self.sealed.extend(sealed.map_err(|_| SourceError::Bounds)?);
                self.plain.clear();
            }
        }
        // These bytes are taken. Send them now, and let the next call wait for what is left.
        if let Poll::Ready(Err(error)) = self.poll_send(cx) {
            return Poll::Ready(Err(error));
        }
        Poll::Ready(Ok(bytes.len()))
    }

    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), SourceError>> {
        ready!(self.poll_send(cx))?;
        if self.sealer.next_len().is_some() {
            return Poll::Ready(Err(SourceError::Bounds));
        }
        self.inner.poll_close(cx)
    }

    fn abort(&mut self) {
        self.inner.abort();
    }
}

#[cfg(test)]
mod tests {
    use std::task::Waker;

    use nntune_piece::{open_piece, Error as PieceError, SealedPiece};

    use super::*;
    use crate::clock::{Admit, Bucket, BUCKET_CAP_MS};
    use crate::range::{self, RangeOutcome};

    const USER: &str = "user-1";
    const AT_REST_SECRET: &[u8] = b"test only, not a deployed secret";
    const PIECE_MS: u64 = 10_000;
    const HOUR_MS: u64 = 3_600_000;

    fn at_rest() -> AtRest {
        AtRest::new(AT_REST_SECRET).expect("long enough")
    }

    struct Rng(u64);

    impl Rng {
        fn byte(&mut self) -> u8 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            (z ^ (z >> 31)) as u8
        }

        fn fill(&mut self, buf: &mut [u8]) -> bool {
            buf.iter_mut().for_each(|byte| *byte = self.byte());
            true
        }
    }

    struct Client {
        secret: [u8; 32],
        public: PublicKey,
    }

    impl Client {
        fn new(seed: u8) -> Self {
            let secret = [seed; 32];
            let public = PublicKey::from_secret(&secret).expect("valid scalar");
            Self { secret, public }
        }

        fn open_request(&self, play: &str, epoch: u64, expires_at: u64) -> PlayOpen {
            PlayOpen {
                protocol: PROTOCOL_VERSION,
                user_id: USER.into(),
                play_id: play.into(),
                epoch,
                track_id: "track-1".into(),
                client_pub: self.public,
                expires_at,
            }
        }

        fn open(&self, rig: &mut Rig, play: &str, epoch: u64, now_ms: u64) -> TransportKey {
            let request = self.open_request(play, epoch, now_ms / 1000 + 900);
            let reply = open_play(
                &mut rig.plays,
                &at_rest(),
                &request,
                now_ms / 1000,
                &mut |b| rig.rng.fill(b),
            )
            .expect("play opens");
            assert_eq!(reply.protocol, PROTOCOL_VERSION);
            let server = PublicKey::parse(&hex_decode::<65>(&reply.server_pub).expect("hex"))
                .expect("server key");
            let shared = SharedSecret::agree(&self.secret, &server).expect("agreement");
            TransportKey::derive(
                &shared,
                &Agreement {
                    play_id: PlayId::new(play.as_bytes()).expect("id"),
                    epoch: Epoch(epoch),
                    track_id: TrackId::new(b"track-1").expect("id"),
                    client_pub: &self.public,
                    server_pub: &server,
                },
            )
            .expect("derivation")
        }
    }

    fn decrypt(
        transport: &TransportKey,
        play: &str,
        epoch: u64,
        n: u32,
        sealed: &[u8],
    ) -> Result<Vec<u8>, PieceError> {
        let expected = PieceSlot {
            play_id: PlayId::new(play.as_bytes())?,
            epoch: Epoch(epoch),
            piece: PieceIndex(n),
        };
        let key = SealedPiece::parse(sealed)?.key_for(transport, &expected)?;
        open_piece(sealed, &key)
    }

    struct Track {
        plaintext: Vec<u8>,
        geometry: PieceGeometry,
    }

    impl Track {
        fn new() -> Self {
            let plaintext: Vec<u8> = (0..480_000u32).map(|i| (i * 7 + 3) as u8).collect();
            let geometry = PieceGeometry::new(plaintext.len() as u64, 240_000).expect("geometry");
            Self {
                plaintext,
                geometry,
            }
        }
    }

    struct Rig {
        plays: OpenPlays,
        clocks: RefCell<Clocks>,
        rng: Rng,
        recorded: Vec<(u64, u64)>,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                plays: OpenPlays::default(),
                clocks: RefCell::default(),
                rng: Rng(7),
                recorded: Vec::new(),
            }
        }
    }

    enum Fetch {
        Sealed(Vec<u8>),
        Exhausted(u64),
        NoPlay,
    }

    async fn fetch(
        rig: &mut Rig,
        now_ms: u64,
        track: &Track,
        (play, epoch, slot, n): (&str, u64, u32, u32),
    ) -> (Fetch, u64) {
        let plan = plan_piece(&track.geometry, n).expect("piece exists");
        let request = PieceRequest {
            slot,
            play_id: play.into(),
            epoch,
            n,
            cost_ms: plan.cost_ms,
            delivered: DeliveredInterval {
                user_id: USER.into(),
                play_id: play.into(),
                track_id: "track-1".into(),
                start: plan.range.start,
                end: plan.range.end,
                file_bytes: Some(track.plaintext.len() as u64),
            },
        };
        let recorded = RefCell::new(Vec::new());
        let outcome = admit_piece(
            &rig.plays,
            &at_rest(),
            &rig.clocks,
            now_ms,
            &request,
            &mut |b| rig.rng.fill(b),
            async |interval| {
                recorded.borrow_mut().push((interval.start, interval.end));
                Ok(())
            },
        )
        .await;
        rig.recorded.extend(recorded.take());
        let fetched = match outcome {
            PieceOutcome::Granted(reply) => {
                let bytes = &track.plaintext[plan.range.start as usize..plan.range.end as usize];
                let expires_at = now_ms / 1000 + 30;
                let sealer = sealer(play, epoch, n, &reply, expires_at, bytes.len() as u64);
                Fetch::Sealed(seal(sealer.expect("seals"), bytes, 50_000))
            }
            PieceOutcome::Exhausted { retry_after_ms } => Fetch::Exhausted(retry_after_ms),
            PieceOutcome::NoPlay => Fetch::NoPlay,
            PieceOutcome::Failed(error) => panic!("unexpected {error:?}"),
        };
        (fetched, plan.cost_ms)
    }

    #[tokio::test]
    async fn a_greedy_client_hears_every_track_intact_and_never_outruns_the_clock() {
        let (mut rig, client, track) = (Rig::new(), Client::new(3), Track::new());
        let mut reference = Bucket::full(0);
        let (mut now, mut released, mut tracks, mut refusals) = (0u64, 0u64, 0u32, 0u32);
        while now < HOUR_MS {
            let play = format!("play-{tracks}");
            let transport = client.open(&mut rig, &play, 4, now);
            rig.plays = serde_json::from_str(&serde_json::to_string(&rig.plays).expect("saves"))
                .expect("loads");
            let mut heard = Vec::new();
            for n in 0..track.geometry.piece_count() {
                loop {
                    let (fetched, cost) = fetch(&mut rig, now, &track, (&play, 4, 0, n)).await;
                    let expected = reference.admit(now, cost);
                    match (fetched, expected) {
                        (Fetch::Sealed(sealed), Admit::Granted) => {
                            released += cost;
                            assert!(
                                released <= 2 * now + u64::from(BUCKET_CAP_MS),
                                "released {released} ms by {now} ms"
                            );
                            heard.extend(decrypt(&transport, &play, 4, n, &sealed).expect("opens"));
                            break;
                        }
                        (Fetch::Exhausted(wait), Admit::Exhausted { retry_after_ms }) => {
                            assert_eq!(wait, retry_after_ms);
                            refusals += 1;
                            now += wait;
                        }
                        _ => panic!("server and bucket disagree at {now} ms"),
                    }
                }
            }
            assert!(heard == track.plaintext, "track {tracks} came back intact");
            tracks += 1;
        }
        assert!(
            tracks >= 30 && refusals > 600,
            "{tracks} tracks, {refusals} waits"
        );
        assert!(
            released >= 2 * now,
            "a client that waits as told is not starved"
        );
        let ranges: Vec<_> = rig.recorded.iter().take(24).collect();
        assert!(
            ranges.windows(2).all(|w| w[0].1 == w[1].0),
            "pieces tile the track"
        );
    }

    #[tokio::test]
    async fn skips_spend_the_burst_then_one_per_five_seconds_with_an_exact_retry_hint() {
        let (mut rig, client, track) = (Rig::new(), Client::new(5), Track::new());
        let mut play = 0;
        let mut skip = async |rig: &mut Rig, now: u64| {
            play += 1;
            let id = format!("skip-{play}");
            client.open(rig, &id, 1, now);
            fetch(rig, now, &track, (&id, 1, 0, 0)).await.0
        };
        for _ in 0..6 {
            assert!(matches!(skip(&mut rig, 0).await, Fetch::Sealed(_)));
        }
        assert!(matches!(skip(&mut rig, 0).await, Fetch::Exhausted(5_000)));
        assert!(matches!(skip(&mut rig, 4_999).await, Fetch::Exhausted(1)));
        assert!(matches!(skip(&mut rig, 5_000).await, Fetch::Sealed(_)));
        assert!(matches!(
            skip(&mut rig, 5_000).await,
            Fetch::Exhausted(5_000)
        ));
        assert!(matches!(skip(&mut rig, 10_000).await, Fetch::Sealed(_)));
        assert_eq!(rig.plays.len(), MAX_OPEN_PLAYS, "the store stays bounded");
    }

    #[tokio::test]
    async fn each_device_slot_has_its_own_bucket() {
        let (mut rig, client, track) = (Rig::new(), Client::new(9), Track::new());
        client.open(&mut rig, "play-a", 1, 0);
        client.open(&mut rig, "play-b", 1, 0);
        for n in 0..6 {
            assert!(matches!(
                fetch(&mut rig, 0, &track, ("play-a", 1, 0, n)).await.0,
                Fetch::Sealed(_)
            ));
        }
        assert!(matches!(
            fetch(&mut rig, 0, &track, ("play-a", 1, 0, 6)).await.0,
            Fetch::Exhausted(_)
        ));
        assert!(matches!(
            fetch(&mut rig, 0, &track, ("play-b", 1, 1, 0)).await.0,
            Fetch::Sealed(_)
        ));
    }

    #[tokio::test]
    async fn a_wrong_epoch_an_expired_play_or_a_stranger_gets_no_key_and_no_charge() {
        let (mut rig, client, track) = (Rig::new(), Client::new(11), Track::new());
        client.open(&mut rig, "play-a", 2, 0);
        for (now, play, epoch) in [
            (0, "play-a", 3),
            (0, "play-a", 1),
            (0, "play-x", 2),
            (900_000, "play-a", 2),
            (901_000, "play-a", 2),
        ] {
            let (fetched, _) = fetch(&mut rig, now, &track, (play, epoch, 0, 0)).await;
            assert!(
                matches!(fetched, Fetch::NoPlay),
                "{play} epoch {epoch} at {now}"
            );
        }
        assert!(rig.recorded.is_empty(), "nothing was metered");
        assert!(matches!(
            fetch(&mut rig, 0, &track, ("play-a", 2, 0, 0)).await.0,
            Fetch::Sealed(_)
        ));
        let bucket = rig.clocks.borrow_mut().admit(
            0,
            &AdmitRequest {
                slot: 0,
                play_id: "play-a".into(),
                cost_ms: 1,
                enforce: true,
                delivered: None,
            },
        );
        assert_eq!(bucket.bucket_ms, BUCKET_CAP_MS - PIECE_MS as u32 - 1);
    }

    #[tokio::test]
    async fn an_open_play_written_before_negotiation_still_serves_v2_after_upgrade() {
        let (mut rig, client, track) = (Rig::new(), Client::new(3), Track::new());
        let mut request = client.open_request("old", 4, 900);
        request.protocol = 2;
        let reply = open_play(&mut rig.plays, &at_rest(), &request, 0, &mut |b| {
            rig.rng.fill(b)
        })
        .unwrap();
        assert_eq!(reply.protocol, 2);
        let mut saved = serde_json::to_value(&rig.plays).unwrap();
        saved[0].as_object_mut().unwrap().remove("protocol");
        rig.plays = serde_json::from_value(saved).unwrap();
        client.open(&mut rig, "new", 5, 0);
        for (play, epoch, protocol) in [("old", 4, 2), ("new", 5, 3)] {
            let (Fetch::Sealed(bytes), _) = fetch(&mut rig, 0, &track, (play, epoch, 0, 0)).await
            else {
                panic!("expected a sealed piece");
            };
            assert_eq!(bytes[0], protocol);
        }
    }

    #[tokio::test]
    async fn a_refetch_is_sealed_afresh_and_a_piece_only_opens_for_its_own_play() {
        let (mut rig, client, track) = (Rig::new(), Client::new(13), Track::new());
        let key_a = client.open(&mut rig, "play-a", 1, 0);
        let key_b = Client::new(14).open(&mut rig, "play-b", 1, 0);
        let (Fetch::Sealed(first), _) = fetch(&mut rig, 0, &track, ("play-a", 1, 0, 2)).await
        else {
            panic!("granted");
        };
        let (Fetch::Sealed(again), _) = fetch(&mut rig, 0, &track, ("play-a", 1, 0, 2)).await
        else {
            panic!("granted");
        };
        assert!(first != again, "a fresh salt makes a fresh ciphertext");
        let plain = decrypt(&key_a, "play-a", 1, 2, &first).expect("opens");
        assert!(plain == decrypt(&key_a, "play-a", 1, 2, &again).expect("opens"));
        assert!(plain[..] == track.plaintext[40_000..60_000]);

        assert_eq!(
            decrypt(&key_b, "play-a", 1, 2, &first),
            Err(PieceError::Auth)
        );
        assert_eq!(
            decrypt(&key_a, "play-a", 1, 3, &first),
            Err(PieceError::WrongPiece)
        );
        assert_eq!(
            decrypt(&key_b, "play-b", 1, 2, &first),
            Err(PieceError::WrongPiece)
        );
    }

    #[tokio::test]
    async fn the_store_drops_expired_plays_first_then_the_oldest_and_reopening_replaces() {
        let (mut rig, client) = (Rig::new(), Client::new(15));
        let open = |rig: &mut Rig, play: &str, expires_at: u64, now: u64| {
            let request = client.open_request(play, 1, expires_at);
            open_play(&mut rig.plays, &at_rest(), &request, now, &mut |b| {
                rig.rng.fill(b)
            })
            .expect("opens");
        };
        for i in 0..MAX_OPEN_PLAYS {
            open(&mut rig, &format!("p{i}"), 1_000 + 100 * i as u64, 0);
        }
        assert_eq!(rig.plays.len(), MAX_OPEN_PLAYS);
        open(&mut rig, "new", 5_000, 1_150);
        assert!(
            rig.plays.find("p0", 1, 1_150).is_none() && rig.plays.find("p2", 1, 1_150).is_some()
        );
        assert_eq!(rig.plays.len(), MAX_OPEN_PLAYS - 1);
        open(&mut rig, "newer", 5_000, 1_150);
        open(&mut rig, "newest", 5_000, 1_150);
        assert!(
            rig.plays.find("p2", 1, 1_150).is_none() && rig.plays.find("p3", 1, 1_150).is_some()
        );
        open(&mut rig, "newest", 5_000, 1_150);
        assert_eq!(rig.plays.len(), MAX_OPEN_PLAYS);
        assert!(rig.plays.prune(1_450));
        assert_eq!(rig.plays.len(), 6);
    }

    fn open_body(client_pub: &str) -> serde_json::Value {
        serde_json::json!({
            "user_id": USER, "play_id": "play-1", "epoch": 3, "track_id": "track-1",
            "client_pub": client_pub, "expires_at": 4_000_000_000u64,
        })
    }

    #[test]
    fn play_open_bodies_are_validated_like_the_other_pool_routes() {
        let good = hex_encode(Client::new(2).public.as_bytes());
        let parse = |body: serde_json::Value| parse_play_open(body.to_string().as_bytes());
        assert_eq!(parse(open_body(&good)).unwrap().protocol, 2);
        for version in 1..=4 {
            let mut body = open_body(&good);
            body["protocol"] = version.into();
            assert_eq!(
                parse(body).ok().map(|p| p.protocol),
                match version {
                    2 | 3 => Some(version),
                    _ => None,
                }
            );
        }
        let off_curve = format!("04{}", "11".repeat(64));
        let mut ids = open_body(&good);
        ids["play_id"] = "p:1".into();
        let mut extra = open_body(&good);
        extra["extra"] = 1.into();
        for bad in [
            open_body(&good.to_uppercase()),
            open_body(&good[..128]),
            open_body(&format!("{good}00")),
            open_body(&off_curve),
            open_body(&"zz".repeat(65)),
            ids,
            extra,
        ] {
            assert_eq!(parse(bad).err().map(|e| e.status()), Some(400));
        }
        let long = vec![b'x'; MAX_PLAY_OPEN_REQUEST_BYTES + 1];
        assert_eq!(parse_play_open(&long).err().map(|e| e.status()), Some(413));
        let request = parse(open_body(&good)).expect("parses");
        assert!(request.check_owner(USER).is_ok() && request.check_owner("user-2").is_err());
    }

    #[test]
    fn an_expiry_in_the_past_or_too_far_away_and_a_dead_entropy_source_open_nothing() {
        let (mut rig, client) = (Rig::new(), Client::new(4));
        let mut open = |expires_at: u64, ok: bool| {
            let request = client.open_request("play-1", 1, expires_at);
            open_play(&mut rig.plays, &at_rest(), &request, 1_000, &mut |b| {
                ok && rig.rng.fill(b)
            })
        };
        assert_eq!(open(1_000, true).err().map(|e| e.status()), Some(400));
        assert_eq!(
            open(1_000 + MAX_OPEN_SECS + 1, true)
                .err()
                .map(|e| e.status()),
            Some(400)
        );
        assert_eq!(open(2_000, false).err().map(|e| e.status()), Some(503));
        assert!(rig.plays.is_empty());
    }

    #[tokio::test]
    async fn a_dead_entropy_source_releases_no_key_and_spends_nothing() {
        let (mut rig, client, track) = (Rig::new(), Client::new(6), Track::new());
        client.open(&mut rig, "play-a", 1, 0);
        let plan = plan_piece(&track.geometry, 0).expect("piece");
        let request = PieceRequest {
            slot: 0,
            play_id: "play-a".into(),
            epoch: 1,
            n: 0,
            cost_ms: plan.cost_ms,
            delivered: DeliveredInterval {
                user_id: USER.into(),
                play_id: "play-a".into(),
                track_id: "track-1".into(),
                start: 0,
                end: plan.range.end,
                file_bytes: None,
            },
        };
        let outcome = admit_piece(
            &rig.plays,
            &at_rest(),
            &rig.clocks,
            0,
            &request,
            &mut |_| false,
            async |_| panic!("nothing is recorded"),
        )
        .await;
        assert_eq!(outcome, PieceOutcome::Failed(busy()));
        assert_eq!(ProbeReply::from(outcome).status, 503);
    }

    fn piece_zero(track: &Track, play: &str, track_id: &str) -> PieceRequest {
        let plan = plan_piece(&track.geometry, 0).expect("piece");
        PieceRequest {
            slot: 0,
            play_id: play.into(),
            epoch: 1,
            n: 0,
            cost_ms: plan.cost_ms,
            delivered: DeliveredInterval {
                user_id: USER.into(),
                play_id: play.into(),
                track_id: track_id.into(),
                start: 0,
                end: plan.range.end,
                file_bytes: None,
            },
        }
    }

    async fn ask(rig: &mut Rig, at_rest: &AtRest, request: &PieceRequest) -> PieceOutcome {
        admit_piece(
            &rig.plays,
            at_rest,
            &rig.clocks,
            0,
            request,
            &mut |b| rig.rng.fill(b),
            async |_| Ok(()),
        )
        .await
    }

    #[tokio::test]
    async fn the_stored_key_is_sealed_to_its_play_and_to_this_workers_secret() {
        let (mut rig, client, track) = (Rig::new(), Client::new(8), Track::new());
        let transport = client.open(&mut rig, "play-a", 1, 0);
        client.open(&mut rig, "play-b", 1, 0);
        let stored = serde_json::to_string(&rig.plays).expect("saves");
        assert!(!stored.contains(&hex_encode(transport.as_bytes())));
        assert!(matches!(
            ask(
                &mut rig,
                &at_rest(),
                &piece_zero(&track, "play-a", "track-1")
            )
            .await,
            PieceOutcome::Granted(_)
        ));

        let other = AtRest::new(&[9; 32]).expect("long enough");
        assert_eq!(
            ask(&mut rig, &other, &piece_zero(&track, "play-a", "track-1")).await,
            PieceOutcome::NoPlay
        );
        let moved = rig.plays.0[1].sealed_key.clone();
        rig.plays.0[0].sealed_key = moved;
        assert_eq!(
            ask(
                &mut rig,
                &at_rest(),
                &piece_zero(&track, "play-a", "track-1")
            )
            .await,
            PieceOutcome::NoPlay
        );
        rig.plays.0[1].expires_at += 1;
        assert_eq!(
            ask(
                &mut rig,
                &at_rest(),
                &piece_zero(&track, "play-b", "track-1")
            )
            .await,
            PieceOutcome::NoPlay
        );
        assert!(AtRest::new(&[1; 31]).is_none());
    }

    #[tokio::test]
    async fn a_piece_of_another_track_is_no_play_and_spends_nothing() {
        let (mut rig, client, track) = (Rig::new(), Client::new(10), Track::new());
        client.open(&mut rig, "play-a", 1, 0);
        let other = piece_zero(&track, "play-a", "track-2");
        let outcome = admit_piece(
            &rig.plays,
            &at_rest(),
            &rig.clocks,
            0,
            &other,
            &mut |b| rig.rng.fill(b),
            async |_| panic!("nothing is recorded"),
        )
        .await;
        assert_eq!(outcome, PieceOutcome::NoPlay);
        assert!(matches!(
            ask(
                &mut rig,
                &at_rest(),
                &piece_zero(&track, "play-a", "track-1")
            )
            .await,
            PieceOutcome::Granted(_)
        ));
    }

    #[test]
    fn a_record_from_before_the_seal_loads_and_is_pruned_instead_of_wedging_the_account() {
        let old = r#"[{"version":1,"play_id":"p","epoch":1,"track_id":"t","transport_key":[0,0],"expires_at":9999999999}]"#;
        let mut plays: OpenPlays = serde_json::from_str(old).expect("loads");
        assert!(plays.find("p", 1, 0).is_none());
        assert!(plays.prune(0) && plays.is_empty());
    }

    #[test]
    fn a_pass_is_found_by_its_own_key_until_its_end_and_the_book_stays_small() {
        let mut passes = Passes::<u32>::default();
        passes.insert([1; 32], 7, 100, 0);
        assert_eq!(passes.get_mut(&[1; 32], 99).copied(), Some(7));
        assert!(passes.get_mut(&[1; 32], 100).is_none());
        assert!(passes.get_mut(&[2; 32], 0).is_none());
        for i in 0..200u8 {
            passes.insert([i; 32], 1, 1_000, 500);
        }
        assert!(passes.held.len() <= Passes::<u32>::MAX);
        let mut book = Passes::<u32>::default();
        for i in 0..Passes::<u32>::MAX as u8 {
            book.insert([i; 32], 0, 10, 0);
        }
        book.insert([250; 32], 1, 1_000, 20);
        assert_eq!(book.held.len(), 1);
    }

    #[test]
    fn piece_bodies_are_validated_and_exhaustion_renders_the_documented_429() {
        let delivered = |user: &str, play: &str| {
            serde_json::json!({
                "user_id": user, "play_id": play, "track_id": "track-1", "start": 0, "end": 20_000,
            })
        };
        let body = |slot: u64, cost: u64, delivered: serde_json::Value| {
            serde_json::json!({
                "slot": slot, "play_id": "play-1", "epoch": 1, "n": 0, "cost_ms": cost,
                "delivered": delivered,
            })
            .to_string()
            .into_bytes()
        };
        let ok = |bytes: Vec<u8>| parse_piece_request(&bytes, USER);
        assert!(ok(body(63, 10_000, delivered(USER, "play-1"))).is_ok());
        for bad in [
            body(64, 10_000, delivered(USER, "play-1")),
            body(0, 0, delivered(USER, "play-1")),
            body(0, 10_000, delivered("user-2", "play-1")),
            body(0, 10_000, delivered(USER, "play-2")),
            body(0, 10_000, serde_json::Value::Null),
            br#"{"slot":0,"play_id":"play-1","epoch":1,"n":0,"cost_ms":1,"enforce":false}"#
                .to_vec(),
        ] {
            assert_eq!(ok(bad).err().map(|e| e.status()), Some(400));
        }
        assert_eq!(
            ok(vec![b'x'; MAX_PIECE_REQUEST_BYTES + 1])
                .err()
                .map(|e| e.status()),
            Some(413)
        );
        let reply = ProbeReply::from(PieceOutcome::Exhausted {
            retry_after_ms: 1_500,
        });
        assert_eq!((reply.status, reply.retry_after_secs), (429, Some(2)));
        assert_eq!(reply.body, r#"{"error":"piece_budget_exhausted"}"#);
        assert_eq!(ProbeReply::from(PieceOutcome::NoPlay).status, 404);
    }

    #[test]
    fn short_ranges_charge_only_the_bytes_served_and_keep_the_final_tail() {
        let plan = |n| route_piece(48_003, 24_000, n).expect("short piece");
        assert_eq!(plan(0).range, 0..20_001);
        assert_eq!(plan(500_000).range, 0..4_000);
        assert_eq!(plan(500_001).cost_ms, 2_000);
        assert_eq!(plan(500_011).range, 44_000..48_003);
        assert_eq!(plan(500_011).cost_ms, 2_002);
        assert_eq!(
            route_piece(48_003, 24_000, 500_012),
            Err(ApiError::not_found())
        );
    }

    #[test]
    fn a_piece_is_its_byte_range_priced_by_the_one_audio_conversion() {
        let track = Track::new();
        let plan = plan_piece(&track.geometry, 23).expect("last piece");
        assert_eq!(
            (plan.range.clone(), plan.cost_ms),
            (460_000..480_000, PIECE_MS)
        );
        let RangeOutcome::Partial(slice) = range::parse(Some(&plan.range_header()), 480_000) else {
            panic!("the synthetic range is a partial range");
        };
        assert_eq!(
            (slice.start, slice.end + 1),
            (plan.range.start, plan.range.end)
        );
        assert_eq!(
            plan_piece(&track.geometry, 24).err(),
            Some(ApiError::not_found())
        );

        let huge = PieceGeometry::new(100_000_000, 100_000).expect("geometry");
        assert_eq!(
            plan_piece(&huge, 0).err(),
            Some(ApiError::corrupt_content())
        );
        let edge = PieceGeometry::new(MAX_PIECE_PLAINTEXT_BYTES, PIECE_MS).expect("geometry");
        assert_eq!(plan_piece(&edge, 0).map(|p| p.cost_ms), Ok(PIECE_MS));
    }

    /// Takes at most `step` bytes at a time and is busy before every one of its answers.
    #[derive(Default)]
    struct SlowBody {
        step: usize,
        out: Vec<u8>,
        ready: bool,
        closed: bool,
    }

    impl SlowBody {
        fn busy(&mut self) -> bool {
            self.ready = !self.ready;
            self.ready
        }
    }

    impl OriginalWriter for SlowBody {
        fn poll_cancel(&mut self, _: &mut Context<'_>) -> Poll<SourceError> {
            Poll::Pending
        }

        fn poll_write(
            &mut self,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<Result<usize, SourceError>> {
            if self.busy() {
                return Poll::Pending;
            }
            let count = bytes.len().min(self.step);
            self.out.extend_from_slice(&bytes[..count]);
            Poll::Ready(Ok(count))
        }

        fn poll_close(&mut self, _: &mut Context<'_>) -> Poll<Result<(), SourceError>> {
            if self.busy() {
                return Poll::Pending;
            }
            self.closed = true;
            Poll::Ready(Ok(()))
        }

        fn abort(&mut self) {}
    }

    fn finish<T>(mut poll: impl FnMut(&mut Context<'_>) -> Poll<T>) -> T {
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(value) = poll(&mut cx) {
                return value;
            }
        }
    }

    fn seal(sealer: PieceSealer, bytes: &[u8], step: usize) -> Vec<u8> {
        let body = SlowBody {
            step,
            ..SlowBody::default()
        };
        let mut writer = SealingWriter::new(body, sealer);
        for part in bytes.chunks(65_536) {
            let taken = finish(|cx| writer.poll_write(cx, part));
            assert_eq!(taken, Ok(part.len()));
        }
        assert_eq!(finish(|cx| writer.poll_close(cx)), Ok(()));
        assert!(writer.inner.closed);
        writer.inner.out
    }

    fn sealer_for(len: usize) -> PieceSealer {
        let reply = PieceReply {
            protocol: PROTOCOL_VERSION,
            salt: hex_encode(&[9; SALT_BYTES]),
            piece_key: hex_encode(&[5; 32]),
        };
        sealer("play-1", 42, 0, &reply, 999, len as u64).expect("sealer")
    }

    #[test]
    fn a_piece_is_sent_while_the_rest_of_it_is_still_being_read() {
        let plain = vec![7; 200_000];
        let whole = seal(sealer_for(plain.len()), &plain, usize::MAX);
        assert_eq!(whole.len(), sealer_for(plain.len()).sealed_len());
        // A body this slow still has bytes to send when the piece is closed.
        assert_eq!(seal(sealer_for(plain.len()), &plain, 1_000), whole);

        let body = SlowBody {
            step: usize::MAX,
            ..SlowBody::default()
        };
        let mut writer = SealingWriter::new(body, sealer_for(plain.len()));
        let sent = |writer: &SealingWriter<SlowBody>| writer.inner.out.len();
        for (at, part) in plain.chunks(65_536).enumerate() {
            assert_eq!(finish(|cx| writer.poll_write(cx, part)), Ok(part.len()));
            assert!(sent(&writer) >= at * 65_536, "part {at} waits for the end");
        }
    }

    #[test]
    fn a_piece_that_ends_early_or_runs_over_is_never_closed_as_whole() {
        let body = SlowBody {
            step: usize::MAX,
            ..SlowBody::default()
        };
        let mut writer = SealingWriter::new(body, sealer_for(40_000));
        assert_eq!(finish(|cx| writer.poll_write(cx, &[1; 39_999])), Ok(39_999));
        assert_eq!(finish(|cx| writer.poll_close(cx)), Err(SourceError::Bounds));
        assert!(!writer.inner.closed);
        assert_eq!(
            finish(|cx| writer.poll_write(cx, &[1; 2])),
            Err(SourceError::Bounds)
        );
    }

    #[tokio::test]
    async fn a_busy_record_spends_nothing_so_the_retry_pays_once() {
        let (mut rig, client, track) = (Rig::new(), Client::new(16), Track::new());
        client.open(&mut rig, "play-a", 1, 0);
        let mut request = piece_zero(&track, "play-a", "track-1");
        request.cost_ms = u64::from(BUCKET_CAP_MS);
        let outcome = admit_piece(
            &rig.plays,
            &at_rest(),
            &rig.clocks,
            0,
            &request,
            &mut |b| rig.rng.fill(b),
            async |_| Err(busy()),
        )
        .await;
        assert_eq!(outcome, PieceOutcome::Failed(busy()));
        assert!(matches!(
            ask(&mut rig, &at_rest(), &request).await,
            PieceOutcome::Granted(_)
        ));
    }
}
