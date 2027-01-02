//! A play's receipt in one database round trip, for the media relay and for
//! Stream. The verified caller and play key every read, so the driver sends
//! them all before the first reply. The reads share no snapshot, but Postgres
//! runs a pipeline in order, so the lease reread follows every check.
use super::*;
use tokio_postgres::{types::ToSql, Row};

/// The slot that holds the play `$2`. A play that moved to another slot leaves
/// an ended row behind.
macro_rules! held_play_sql {
    ($columns:literal) => {
        concat!(
            "SELECT ",
            $columns,
            " FROM (SELECT 0 AS slot, session_id, track_id, play_id, epoch, expires_at, ",
            "COALESCE(CASE WHEN continuation_epoch = epoch THEN continuation_deadline END, expires_at) ",
            "AS continuation_deadline, browser_receipt FROM public.playback_leases ",
            "WHERE user_id = $1 AND play_id = $2 UNION ALL ",
            "SELECT slot, session_id, track_id, play_id, epoch, expires_at, continuation_deadline, ",
            "browser_receipt FROM public.playback_lease_slots WHERE user_id = $1 AND play_id = $2 ",
            "ORDER BY expires_at DESC, slot LIMIT 1) AS held"
        )
    };
}

const HELD_PLAY: &str = held_play_sql!("held.*, held.browser_receipt::text AS receipt");

const RECEIPT_SESSION: &str = concat!(
    "SELECT id, created_at, expires_at, rotation_counter FROM public.sessions WHERE id = (",
    held_play_sql!("browser_receipt->>'account_session'"),
    ") AND user_id = $1 AND NOT revoked"
);

pub(super) async fn held_play(
    db: &impl PgQuery,
    user: &str,
    play: &str,
) -> Result<Option<HeldSlot>, StoreError> {
    db.query_typed_opt(HELD_PLAY, &[(&user, Type::TEXT), (&play, Type::TEXT)])
        .await
        .map_err(|_| StoreError)?
        .as_ref()
        .map(HeldSlot::from_row)
        .transpose()
}

#[allow(
    clippy::large_enum_variant,
    reason = "Keep the receipt state inline in the flight result"
)]
pub(super) enum StreamLoad {
    Answered(Option<PrivateReceipt>),
    Service {
        user: String,
        slot: u32,
        lease: LeaseRow,
        pins: ReceiptPins,
    },
}

struct Flight<C> {
    held: Result<Option<HeldSlot>, StoreError>,
    caller: C,
    private: Result<bool, StoreError>,
    publication: Result<Option<(ResolvedMusic, Row)>, StoreError>,
    current: Result<Option<HeldSlot>, StoreError>,
}

async fn flight<C>(
    db: &impl PgQuery,
    user: &str,
    track: &str,
    play: &str,
    scope: BrowserScope<'_>,
    caller: impl std::future::Future<Output = C>,
) -> Result<Flight<C>, StoreError> {
    let key = derive_play_idempotency_key(user, track, play).map_err(|_| StoreError)?;
    let ((held, caller, private), (publication, current)) = Box::pin(async {
        futures_util::future::join(
            futures_util::future::join3(
                held_play(db, user, play),
                caller,
                playback_privacy_mark(db, user, &key),
            ),
            futures_util::future::join(
                lookup_scoped(db, track, scope.publication, None, None),
                held_play(db, user, play),
            ),
        )
        .await
    })
    .await;
    Ok(Flight {
        held,
        caller,
        private,
        publication,
        current,
    })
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
        let Some(held) = read.held? else {
            return Ok(None);
        };
        let Some(pins) = held.pins()? else {
            return Ok(None);
        };
        let lease = held.lease;
        if path != format!("{}/{}/{}", lease.track_id, lease.session_id, lease.play_id) {
            return Ok(None);
        }
        let caller = PlaybackCaller::Browser(claims.clone());
        if self
            .receipt_policy(
                &caller,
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
        Ok(Some((receipt, read.current?.map(|held| held.lease))))
    }

    pub(super) async fn stream_receipt(
        &self,
        db: &impl PgQuery,
        bearer: &str,
        scope: BrowserScope<'_>,
        now: &impl Fn() -> SystemTime,
    ) -> Result<StreamLoad, StoreError> {
        const REFUSED: StreamLoad = StreamLoad::Answered(None);
        let Some((user, track, play)) =
            stream_grant_user(self.grant_secret, bearer, seconds(now())?)
        else {
            return Ok(REFUSED);
        };
        let Some(policy) = self.policy else {
            return Ok(REFUSED);
        };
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
        let Some(held) = read.held? else {
            return Ok(REFUSED);
        };
        let Some(pins) = held.pins()? else {
            return Ok(REFUSED);
        };
        let HeldSlot { slot, lease, .. } = held;
        if pins.service_credential.is_some() {
            return Ok(StreamLoad::Service {
                user,
                slot,
                lease,
                pins,
            });
        }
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
        let live = read
            .current?
            .is_some_and(|held| held.lease == receipt.relay.lease)
            && now() < receipt.music.grant_deadline;
        Ok(StreamLoad::Answered(
            live.then_some(PrivateReceipt { slot, ..receipt }),
        ))
    }
}
