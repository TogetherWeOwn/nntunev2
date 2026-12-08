//! Stream's lease check for a slot-zero browser play in one database round
//! trip. Every read is keyed by the verified grant, so the driver sends them
//! all before the first reply. Each read in `load_for_stream` is a separate
//! statement, so it observes no single snapshot. Postgres still runs this
//! pipeline in order, so the final lease read follows every check.
use super::*;
use crate::worker_entry::playback_lease_from_row;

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

impl PrivatePlayback<'_> {
    /// Whether `bearer` still holds its committed lease, with the same answer
    /// as `load_for_stream`. Plays in extra slots and Subsonic or service-key
    /// receipts use that path.
    pub(crate) async fn stream_lease_live(
        &self,
        db: &impl PgQuery,
        bearer: &str,
        scope: BrowserScope<'_>,
        now: impl Fn() -> SystemTime,
        subsonic_enabled: bool,
        headless_enabled: bool,
    ) -> Result<bool, StoreError> {
        if let Some(live) = self
            .pipelined_lease(db, bearer, scope, &now, headless_enabled)
            .await?
        {
            return Ok(live);
        }
        let receipt = self
            .load_for_stream(db, bearer, scope, now, subsonic_enabled, headless_enabled)
            .await?;
        Ok(receipt.is_some())
    }

    /// `None` when the play is outside the slot-zero browser case.
    async fn pipelined_lease(
        &self,
        db: &impl PgQuery,
        bearer: &str,
        scope: BrowserScope<'_>,
        now: &impl Fn() -> SystemTime,
        headless_enabled: bool,
    ) -> Result<Option<bool>, StoreError> {
        let Some((user, track, play)) =
            stream_grant_user(self.grant_secret, bearer, seconds(now())?)
        else {
            return Ok(Some(false));
        };
        // Without a policy, every caller's receipt is refused.
        let Some(policy) = self.policy else {
            return Ok(Some(false));
        };
        // The grant's track only selects reads. The minted grant must match
        // the bearer, which binds it to the lease's track.
        let key = derive_play_idempotency_key(&user, &track, &play).map_err(|_| StoreError)?;
        let ((lease, session, admitted), (private, publication, current)) =
            futures_util::future::join(
                futures_util::future::join3(
                    db.query_typed_opt(LEASE_RECEIPT, &[(&user, Type::TEXT), (&play, Type::TEXT)]),
                    db.query_typed_opt(
                        RECEIPT_SESSION,
                        &[(&user, Type::TEXT), (&play, Type::TEXT)],
                    ),
                    db.query_typed_one(
                        include_str!("private_listening_access.sql"),
                        &[
                            (&user, Type::TEXT),
                            (&policy.owner_user_id, Type::TEXT),
                            (&policy.invite_ids, Type::INT8_ARRAY),
                        ],
                    ),
                ),
                futures_util::future::join3(
                    playback_privacy_mark(db, &user, &key),
                    // Every join in this read is on a primary key, so the
                    // track has at most one row. The pins are checked below.
                    lookup_scoped(db, &track, scope.publication, None, None),
                    query_playback_lease_row(db, &user),
                ),
            )
            .await;
        let found = match lease.map_err(|_| StoreError)? {
            Some(row) => {
                let raw: Option<&str> = row.try_get("receipt").map_err(|_| StoreError)?;
                matching_pins(playback_lease_from_row(&row)?, raw)?
            }
            None => None,
        };
        let Some((lease, pins)) = found else {
            // An extra slot may still hold this play.
            return Ok((!headless_enabled).then_some(false));
        };
        if pins.service_credential.is_some() || pins.subsonic_credential.is_some() {
            return Ok(None);
        }
        let caller = match session.map_err(|_| StoreError)? {
            Some(row)
                if row.try_get::<_, &str>("id").map_err(|_| StoreError)?
                    == pins.account_session =>
            {
                Self::browser_caller(&row, &user, &pins.account_session)?
            }
            _ => return Ok(Some(false)),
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
            return Ok(Some(false));
        }
        let admitted: bool = admitted
            .map_err(|_| StoreError)?
            .try_get(0)
            .map_err(|_| StoreError)?;
        if !admitted {
            return Ok(Some(false));
        }
        let publication = publication.map(|found| {
            found.filter(|(_, row)| {
                row.try_get::<_, i64>("accepted_seq").ok() == Some(pins.accepted_seq)
                    && row.try_get::<_, &str>("s3_version_id").ok() == Some(pins.version.as_str())
            })
        });
        let receipt =
            self.finish_receipt(&caller, &user, lease, &pins, scope, private, publication)?;
        let Some(receipt) = receipt.filter(|receipt| {
            bool::from(
                bearer
                    .as_bytes()
                    .ct_eq(receipt.relay.grant.token.as_bytes()),
            )
        }) else {
            return Ok(Some(false));
        };
        Ok(Some(
            current?.as_ref() == Some(&receipt.relay.lease) && now() < receipt.music.grant_deadline,
        ))
    }
}
