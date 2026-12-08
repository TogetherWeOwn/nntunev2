//! A slot-zero play's receipt in one database round trip, for the media relay
//! and for Stream. The verified caller and play key every read, so the driver
//! sends them all before the first reply. The reads share no snapshot, but
//! Postgres runs a pipeline in order, so the lease reread follows every check.
use super::*;
use crate::worker_entry::playback_lease_from_row;
use tokio_postgres::{types::ToSql, Error, Row};

/// Slot zero and its receipt, only while `play` holds it.
const LEASE_RECEIPT: &str = concat!(
    "SELECT session_id, track_id, play_id, epoch, expires_at, ",
    "COALESCE(CASE WHEN continuation_epoch = epoch THEN continuation_deadline END, expires_at) ",
    "AS continuation_deadline, browser_receipt::text AS receipt ",
    "FROM public.playback_leases WHERE user_id = $1 AND play_id = $2"
);

/// The live session named by that receipt. The caller checks that the
/// returned ID matches the pins read above.
const RECEIPT_SESSION: &str = concat!(
    "SELECT id, created_at, expires_at, rotation_counter FROM public.sessions ",
    "WHERE id = (SELECT browser_receipt->>'account_session' FROM public.playback_leases ",
    "WHERE user_id = $1 AND play_id = $2) AND user_id = $1 AND NOT revoked"
);

/// What [`PrivatePlayback::slot_zero_stream_receipt`] settled.
pub(super) enum StreamLoad {
    Answered(Option<PrivateReceipt>),
    /// Outside the slot-zero browser case. `slot_zero` holds the pins already
    /// read, or `None` when only a headless extra slot can hold the play.
    Serial {
        user: String,
        play: String,
        slot_zero: Option<(LeaseRow, ReceiptPins)>,
    },
}

/// One flight's replies, all still unchecked.
struct Flight<C> {
    lease: Result<Option<Row>, Error>,
    caller: C,
    private: Result<bool, StoreError>,
    publication: Result<Option<(ResolvedMusic, Row)>, StoreError>,
    current: Result<Option<LeaseRow>, StoreError>,
}

/// `track` only selects reads. The caller must bind it to the lease it reads.
async fn flight<C>(
    db: &impl PgQuery,
    user: &str,
    track: &str,
    play: &str,
    scope: BrowserScope<'_>,
    caller: impl std::future::Future<Output = C>,
) -> Result<Flight<C>, StoreError> {
    let key = derive_play_idempotency_key(user, track, play).map_err(|_| StoreError)?;
    // Boxed: these query futures inline would grow every caller's stack frame.
    let ((lease, caller, private), (publication, current)) = Box::pin(async {
        futures_util::future::join(
            futures_util::future::join3(
                db.query_typed_opt(LEASE_RECEIPT, &[(&user, Type::TEXT), (&play, Type::TEXT)]),
                caller,
                playback_privacy_mark(db, user, &key),
            ),
            futures_util::future::join(
                // Every join in this read is on a primary key, so the track
                // has at most one row. `pinned` checks it against the receipt.
                lookup_scoped(db, track, scope.publication, None, None),
                query_playback_lease_row(db, user),
            ),
        )
        .await
    })
    .await;
    Ok(Flight {
        lease,
        caller,
        private,
        publication,
        current,
    })
}

fn slot_zero(
    lease: Result<Option<Row>, Error>,
) -> Result<Option<(LeaseRow, ReceiptPins)>, StoreError> {
    let Some(row) = lease.map_err(|_| StoreError)? else {
        return Ok(None);
    };
    let raw: Option<&str> = row.try_get("receipt").map_err(|_| StoreError)?;
    matching_pins(playback_lease_from_row(&row)?, raw)
}

fn pinned(
    publication: Result<Option<(ResolvedMusic, Row)>, StoreError>,
    pins: &ReceiptPins,
) -> Result<Option<(ResolvedMusic, Row)>, StoreError> {
    publication.map(|found| {
        found.filter(|(_, row)| {
            row.try_get::<_, i64>("accepted_seq").ok() == Some(pins.accepted_seq)
                && row.try_get::<_, &str>("s3_version_id").ok() == Some(pins.version.as_str())
        })
    })
}

impl PrivatePlayback<'_> {
    /// The member's receipt for the media `path`, with the lease row read
    /// after every check for the relay's own continuation test.
    pub(crate) async fn load_browser(
        &self,
        db: &impl PgQuery,
        claims: &SessionClaims,
        path: &str,
        scope: BrowserScope<'_>,
        now: impl Fn() -> SystemTime,
    ) -> Result<Option<(PrivateReceipt, Option<LeaseRow>)>, StoreError> {
        let mut parts = path.split('/');
        let (Some(track), Some(_), Some(play), None, Some(policy)) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            self.policy,
        ) else {
            return Ok(None);
        };
        let user = &claims.user_id;
        if !is_browser_play(play) || derive_play_idempotency_key(user, track, play).is_err() {
            return Ok(None);
        }
        let read = flight(db, user, track, play, scope, authorized(db, policy, claims)).await?;
        let Some((lease, pins)) = slot_zero(read.lease)? else {
            return Ok(None);
        };
        // The exact match binds the path's track and tab to the lease.
        if path != format!("{}/{}/{}", lease.track_id, lease.session_id, lease.play_id) {
            return Ok(None);
        }
        let caller = PlaybackCaller::Browser(claims.clone());
        if self
            .receipt_policy(
                &caller,
                user,
                lease.expires_at,
                lease.continuation_deadline,
                &pins,
                seconds(now())?,
            )
            .is_none()
            || !read.caller?
        {
            return Ok(None);
        }
        let publication = pinned(read.publication, &pins);
        let receipt = self.finish_receipt(
            &caller,
            user,
            lease,
            &pins,
            scope,
            read.private,
            publication,
        )?;
        let Some(receipt) = receipt.filter(|receipt| now() < receipt.music.grant_deadline) else {
            return Ok(None);
        };
        Ok(Some((receipt, read.current?)))
    }

    /// Stream's receipt for a slot-zero browser play. Extra slots and Subsonic
    /// or service-key receipts are left to the serial path.
    pub(super) async fn slot_zero_stream_receipt(
        &self,
        db: &impl PgQuery,
        bearer: &str,
        scope: BrowserScope<'_>,
        now: &impl Fn() -> SystemTime,
        headless_enabled: bool,
    ) -> Result<StreamLoad, StoreError> {
        const REFUSED: StreamLoad = StreamLoad::Answered(None);
        let Some((user, track, play)) =
            stream_grant_user(self.grant_secret, bearer, seconds(now())?)
        else {
            return Ok(REFUSED);
        };
        // Without a policy, every caller's receipt is refused.
        let Some(policy) = self.policy else {
            return Ok(REFUSED);
        };
        // The minted grant must match the bearer, which binds the grant's
        // track to the lease's track.
        let session: [(&(dyn ToSql + Sync), Type); 2] = [(&user, Type::TEXT), (&play, Type::TEXT)];
        let access: [(&(dyn ToSql + Sync), Type); 3] = [
            (&user, Type::TEXT),
            (&policy.owner_user_id, Type::TEXT),
            (&policy.invite_ids, Type::INT8_ARRAY),
        ];
        let session_and_access = futures_util::future::join(
            db.query_typed_opt(RECEIPT_SESSION, &session),
            db.query_typed_one(include_str!("private_listening_access.sql"), &access),
        );
        let read = flight(db, &user, &track, &play, scope, session_and_access).await?;
        let (lease, pins) = match slot_zero(read.lease)? {
            Some((lease, pins))
                if pins.service_credential.is_none() && pins.subsonic_credential.is_none() =>
            {
                (lease, pins)
            }
            // An extra slot may still hold a play that slot zero does not.
            None if !headless_enabled => return Ok(REFUSED),
            slot_zero => {
                return Ok(StreamLoad::Serial {
                    user,
                    play,
                    slot_zero,
                })
            }
        };
        let (session, admitted) = read.caller;
        let caller = match session.map_err(|_| StoreError)? {
            Some(row)
                if row.try_get::<_, &str>("id").map_err(|_| StoreError)?
                    == pins.account_session =>
            {
                Self::browser_caller(&row, &user, &pins.account_session)?
            }
            _ => return Ok(REFUSED),
        };
        if self
            .receipt_policy(
                &caller,
                &user,
                lease.expires_at,
                lease.continuation_deadline,
                &pins,
                seconds(now())?,
            )
            .is_none()
        {
            return Ok(REFUSED);
        }
        let admitted: bool = admitted
            .map_err(|_| StoreError)?
            .try_get(0)
            .map_err(|_| StoreError)?;
        if !admitted {
            return Ok(REFUSED);
        }
        let publication = pinned(read.publication, &pins);
        let receipt = self.finish_receipt(
            &caller,
            &user,
            lease,
            &pins,
            scope,
            read.private,
            publication,
        )?;
        let Some(receipt) = receipt.filter(|receipt| {
            bool::from(
                bearer
                    .as_bytes()
                    .ct_eq(receipt.relay.grant.token.as_bytes()),
            )
        }) else {
            return Ok(REFUSED);
        };
        let live = read.current?.as_ref() == Some(&receipt.relay.lease)
            && now() < receipt.music.grant_deadline;
        Ok(StreamLoad::Answered(live.then_some(receipt)))
    }
}
