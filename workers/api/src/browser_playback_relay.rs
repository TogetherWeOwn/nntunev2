//! Private media relay. The trusted issuer supplies the committed receipt.

use super::{
    internal, json_response, not_found, private_listening_required, require_active_account,
    session_and_listening, session_binding, unavailable,
};
use super::{AsyncDns, Ctx, Dialer, Mailer, Request, Response, SingleUseStore, Store};
use crate::play_grant::{self, IssuedGrant};
use crate::playback::LeaseRow;
use sha2::{Digest, Sha256};
use std::{cell::RefCell, collections::HashMap, num::NonZeroU64};

pub(crate) struct BrowserGrant<'a> {
    pub(super) user_id: &'a str,
    pub(super) session_binding: &'a str,
    pub(super) lease: &'a LeaseRow,
    pub(super) artifact_sha256: &'a str,
    pub(super) duration_ms: NonZeroU64,
    pub(super) grant: &'a IssuedGrant,
}

/// A committed receipt for the member's authorized catalogue track and lease.
#[derive(Clone)]
pub struct BrowserReceipt {
    pub user_id: String,
    pub session_binding: String,
    pub lease: LeaseRow,
    pub recording_mbid: Option<String>,
    pub artifact_sha256: String,
    pub duration_ms: NonZeroU64,
    pub grant: IssuedGrant,
}

impl BrowserReceipt {
    pub(crate) fn public_track_id(&self) -> &str {
        self.recording_mbid
            .as_deref()
            .unwrap_or(&self.lease.track_id)
    }

    fn as_grant(&self) -> BrowserGrant<'_> {
        BrowserGrant {
            user_id: &self.user_id,
            session_binding: &self.session_binding,
            lease: &self.lease,
            artifact_sha256: &self.artifact_sha256,
            duration_ms: self.duration_ms,
            grant: &self.grant,
        }
    }

    pub(crate) fn valid_private_grant(&self, secret: &[u8], now: u64) -> bool {
        super::is_private_play_id(&self.lease.play_id)
            && valid_grant(
                Some(secret),
                &self.as_grant(),
                self.public_track_id(),
                now,
                "v4",
            )
    }
}

pub(crate) const MEDIA_PREFIX: &str = "/v1/plays/media/";
/// The protected piece route: the media route's path, then the piece number.
pub(crate) const PIECE_PREFIX: &str = "/v1/plays/pieces/";

/// What the first piece of a play proved, kept for the rest of its pieces.
/// A piece passes the whole media check once, then rides this until its
/// grant or [`PIECE_PASS_SECS`] ends: a replaced lease, a demoted role or a
/// signed-out session stops new passes at once and a pass already held at its
/// end. Per isolate and best effort: another isolate just runs the full check.
struct PiecePass {
    track_id: String,
    authorization: String,
    until: u64,
}

const MAX_PIECE_PASSES: usize = 512;
/// A pass outlasts most tracks and no longer than this, which bounds how long
/// a demoted role or a signed-out session keeps its pieces.
const PIECE_PASS_SECS: u64 = 300;

thread_local! {
    /// By the session cookie's digest and `{track}/{tab}/{play}`: a cookie that
    /// was never checked, or a path it was not checked for, finds nothing.
    static PIECE_PASSES: RefCell<HashMap<([u8; 32], String), PiecePass>> = RefCell::default();
}

fn pass_key(cookie: &str, trio: &str) -> ([u8; 32], String) {
    (Sha256::digest(cookie.as_bytes()).into(), trio.to_owned())
}

fn piece_pass(cookie: &str, trio: &str, now: u64) -> Option<(String, String)> {
    PIECE_PASSES.with_borrow(|passes| {
        let pass = passes.get(&pass_key(cookie, trio))?;
        (pass.until > now).then(|| (pass.track_id.clone(), pass.authorization.clone()))
    })
}

fn remember_piece_pass(cookie: &str, trio: &str, pass: PiecePass, now: u64) {
    PIECE_PASSES.with_borrow_mut(|passes| {
        if passes.len() >= MAX_PIECE_PASSES {
            passes.retain(|_, held| held.until > now);
        }
        if passes.len() >= MAX_PIECE_PASSES {
            passes.clear();
        }
        passes.insert(pass_key(cookie, trio), pass);
    });
}

#[cfg(test)]
pub(crate) fn forget_piece_passes() {
    PIECE_PASSES.with_borrow_mut(HashMap::clear);
}

/// The lease no longer holds this play: the player must start again.
fn superseded() -> Response {
    let error =
        crate::api_error::ApiError::by_code("superseded", "playback lease no longer active");
    json_response(error.status, serde_json::json!(error))
}

/// Use the configured Stream service with redirects disabled. Stream the
/// receiver's body with inbound cancellation so it can account for delivery.
pub(crate) struct StreamGet<'a> {
    pub(crate) path: String,
    pub(crate) authorization: String,
    pub(crate) range: Option<&'a str>,
}

impl StreamGet<'_> {
    pub(crate) fn headers(&self) -> impl Iterator<Item = (&str, &str)> {
        [
            Some(("authorization", self.authorization.as_str())),
            self.range.map(|value| ("range", value)),
        ]
        .into_iter()
        .flatten()
    }
}

pub(crate) async fn relay<S, M, D, N, T>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    committed: Option<&BrowserGrant<'_>>,
    fetch_site: Option<&str>,
    range: Option<&str>,
    asn: Option<u32>,
    stream_get: impl AsyncFnOnce(StreamGet<'_>) -> T,
) -> Result<T, Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let valid_range = |value: &str| {
        value.len() <= 128 && value.bytes().all(|b| b == b' ' || b.is_ascii_graphic())
    };
    if req.method != "GET"
        || fetch_site != Some("same-origin")
        || !range.is_none_or(valid_range)
        || (committed.is_none() && ctx.cfg.private_listening.is_none())
        || req.authorization.is_some()
    {
        return Err(not_found());
    }
    // `{track}/{tab}/{play}/{n}`: the number is checked against the path the
    // receipt rebuilds, which also refuses any non-canonical spelling.
    let piece = match req.path.strip_prefix(PIECE_PREFIX) {
        None => None,
        Some(rest) => Some(
            rest.rsplit_once('/')
                .filter(|(_, n)| n.len() <= 6)
                .and_then(|(trio, n)| Some((trio, n.parse::<u32>().ok()?)))
                .ok_or_else(not_found)?,
        ),
    };
    if let (Some((trio, n)), Some(cookie), None) = (piece, req.cookie.as_deref(), committed) {
        // The full check also refuses a non-canonical spelling of `n`.
        let canonical = req.path == format!("{PIECE_PREFIX}{trio}/{n}");
        if let Some((track_id, authorization)) =
            piece_pass(cookie, trio, ctx.now).filter(|_| canonical)
        {
            return Ok(stream_get(StreamGet {
                path: format!("/piece/{track_id}/{n}"),
                authorization,
                range: None,
            })
            .await);
        }
    }
    let policy = ctx.cfg.private_listening.as_ref();
    let open_policy = policy.filter(|policy| ctx.now < policy.expires_at);
    let (claims, admitted) = match open_policy {
        Some(policy) => {
            let (claims, admitted) = session_and_listening(ctx, req, policy).await?;
            (claims, Some(admitted))
        }
        None => (ctx.authenticate(req, false).await?.0, None),
    };
    // Admission requires an account that is not being deleted, so only a
    // member it did not admit needs the probe for that refusal.
    if !matches!(admitted, Some(Ok(true))) {
        require_active_account(ctx.store, &claims.user_id).await?;
    }
    if piece.is_some()
        && !ctx
            .cfg
            .protected_player
            .allows(ctx.store, &claims.user_id)
            .await
    {
        return Err(not_found());
    }
    let receipt;
    let (grant, version, policy_end, reread) = match committed {
        #[cfg(test)]
        Some(grant) => (BrowserGrant { ..*grant }, "v3", None, None),
        _ => {
            let path = piece
                .map(|(trio, _)| trio)
                .or_else(|| req.path.strip_prefix(MEDIA_PREFIX))
                .filter(|path| path.len() <= 512 + 128 + 30 + 2)
                .ok_or_else(not_found)?;
            let deadline = match (policy, admitted) {
                (None, _) => return Err(not_found()),
                (Some(policy), Some(admitted)) => {
                    if !admitted.map_err(|_| internal())? {
                        return Err(private_listening_required());
                    }
                    policy.expires_at
                }
                (Some(_), None) => return Err(private_listening_required()),
            };
            let (found, lease) = ctx
                .store
                .browser_playback_receipt(&claims, path, ctx.cfg)
                .await
                .map_err(|_| unavailable())?
                .ok_or_else(not_found)?;
            receipt = found;
            if !super::is_private_play_id(&receipt.lease.play_id) {
                return Err(not_found());
            }
            (receipt.as_grant(), "v4", Some(deadline), Some(lease))
        }
    };
    let LeaseRow {
        session_id,
        track_id,
        play_id,
        epoch,
        ..
    } = grant.lease;
    let secret = ctx.cfg.play_grant_secret.as_deref();
    if claims.user_id != grant.user_id
        || session_binding(&claims) != grant.session_binding
        || !valid_grant(secret, &grant, track_id, ctx.now, version)
        || req.path
            != match piece {
                Some((_, n)) => format!("{PIECE_PREFIX}{track_id}/{session_id}/{play_id}/{n}"),
                None => format!("{MEDIA_PREFIX}{track_id}/{session_id}/{play_id}"),
            }
    {
        return Err(not_found());
    }

    // The browser receipt store already checks canonical publication duration.
    if !crate::private_playback::browser::is_browser_play(play_id) {
        let meta = ctx
            .store
            .track_meta(grant.user_id, track_id, true)
            .await
            .map_err(|_| unavailable())?;
        if meta.track_duration_ms != Some(grant.duration_ms.get()) {
            return Err(not_found());
        }
    }
    let lease = match reread {
        Some(lease) => lease,
        None => ctx
            .store
            .playback_lease(grant.user_id)
            .await
            .map_err(|_| unavailable())?,
    };
    if !lease.is_some_and(|lease| {
        let cutoff = lease
            .continuation_deadline
            .min(policy_end.map_or(u64::MAX, |end| {
                lease.expires_at.min(end).min(claims.expires_at)
            }));
        lease.is_continuation(session_id, play_id, track_id, ctx.now)
            && lease.epoch == *epoch
            && grant.grant.exp_unix <= cutoff
    }) {
        return Err(if piece.is_some() {
            superseded()
        } else {
            not_found()
        });
    }

    // Stream paces a piece itself, so a client's Range never reaches it.
    let authorization = play_grant::bearer(&grant.grant.token);
    let (path, range) = match piece {
        Some((trio, n)) => {
            if let (Some(cookie), Some(_)) = (req.cookie.as_deref(), policy_end) {
                let pass = PiecePass {
                    track_id: track_id.clone(),
                    authorization: authorization.clone(),
                    until: grant.grant.exp_unix.min(ctx.now + PIECE_PASS_SECS),
                };
                remember_piece_pass(cookie, trio, pass, ctx.now);
            }
            (format!("/piece/{track_id}/{n}"), None)
        }
        None => (format!("/play/{track_id}"), range),
    };
    let stream = stream_get(StreamGet {
        path,
        authorization,
        range,
    });
    if piece.is_some() {
        return Ok(stream.await);
    }
    // The detector's signal rides beside the Stream fetch and its result is
    // dropped: a failed write never fails playback, and a slow one holds the
    // first byte back only up to the signal's own short bound.
    let signal = crate::ripping::Signal {
        user_id: grant.user_id,
        track_id,
        play_id,
        now_ms: crate::worker_entry::now_millis(),
        range_start: crate::ripping::range_start(range),
        asn,
    };
    let (_, response) =
        futures_util::future::join(ctx.store.record_play_signal(&signal), stream).await;
    Ok(response)
}

fn valid_grant(
    secret: Option<&[u8]>,
    grant: &BrowserGrant<'_>,
    public_track_id: &str,
    now: u64,
    version: &str,
) -> bool {
    let exp = grant.grant.exp_unix;
    let LeaseRow {
        session_id,
        track_id,
        play_id,
        epoch,
        expires_at,
        continuation_deadline,
    } = grant.lease;
    if exp <= now
        || exp - now > play_grant::MAX_GRANT_TTL
        || (version == "v4" && exp > (*expires_at).min(*continuation_deadline))
        || crate::ledger::derive_play_idempotency_key(grant.user_id, track_id, play_id).is_err()
        || !crate::ledger::is_valid_key_field(session_id, 128)
        || !nntune_core::transcode::canonical_sha256_hex(grant.artifact_sha256)
            .is_ok_and(|canonical| canonical == grant.artifact_sha256)
    {
        return false;
    }
    let Some(secret) = secret else {
        return false;
    };
    // Authenticate the exact receipt against the receiver's canonical signed wire format.
    let payload = format!(
        "{}|{public_track_id}|{play_id}|{epoch}|{exp}|{}",
        grant.user_id, grant.artifact_sha256
    );
    let expected = format!("{version}.{}", crate::b64::encode(payload.as_bytes()));
    let Some((signed, signature)) = grant.grant.token.rsplit_once('.') else {
        return false;
    };
    signed == expected && crate::private_playback::verify_grant_signature(secret, signed, signature)
}
