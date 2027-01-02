use super::*;
use crate::slow_steps::{mark, timed, Steps};
use crate::{
    ledger::{derive_play_idempotency_key, is_valid_key_field},
    private_catalogue_read::{lookup_scoped, PublicationScope},
    storage_digest_read::DigestReadTarget,
    worker_entry::{
        acquire_browser_lease, acquire_chosen_lease_slot, lock_playback_account,
        locked_concurrency_cap, mark_private_play, playback_lease_from_row, playback_privacy_mark,
        private_session_active, query_playback_lease_slots, seal_lapsed_leases,
    },
};
use serde::{Deserialize, Serialize};

pub(crate) const PREFIX: &str = "private_browser_";

pub(crate) fn is_browser_play(play: &str) -> bool {
    play.starts_with(PREFIX) && play.len() == PREFIX.len() + 22 && is_valid_key_field(play, 64)
}

#[derive(Clone, Copy)]
pub(crate) struct BrowserScope<'a> {
    pub publication: PublicationScope<'a>,
    pub root_version: [u8; 16],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserStart {
    pub track_id: String,
    pub session_id: String,
    #[serde(default, deserialize_with = "present")]
    pub play_id: Option<String>,
    pub request_id: Option<String>,
    #[serde(default)]
    pub auto_advance: bool,
    #[serde(default)]
    pub challenge: Option<crate::handlers::PlayChallenge>,
    pub client_pub: Option<String>,
    #[serde(default, deserialize_with = "present")]
    pub protocol: Option<u8>,
    /// Ask whether a new play may start, and start none.
    #[serde(default)]
    pub check: bool,
    /// The API has said that there is room beside the devices that play. This start, or the renewal of a play that was
    /// paused, is for that room only, because the plan can allow fewer by now.
    #[serde(default)]
    pub beside: bool,
    /// With `check`, from a page whose device syncs fail: pause the member's other devices and say whether one still plays.
    #[serde(default)]
    pub stop_others: bool,
    /// From a page whose device syncs fail: what it does now. It starts nothing, so one that plays names its play.
    pub device: Option<crate::member_devices::Unsynced>,
    /// With either of those: how often that page has signed off.
    #[serde(default)]
    pub visit: u32,
}

fn present<'de, D: serde::Deserializer<'de>, T: Deserialize<'de>>(
    decoder: D,
) -> Result<Option<T>, D::Error> {
    T::deserialize(decoder).map(Some)
}

#[derive(Serialize, Deserialize)]
struct ReceiptPins {
    account_session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_credential: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recording_mbid: Option<String>,
    play: String,
    tab: String,
    epoch: u64,
    expires_at: u64,
    #[serde(default)]
    renew_until: Option<u64>,
    request_id: Option<String>,
    accepted_seq: i64,
    target: DigestReadTarget,
    bucket: String,
    version: String,
    duration_ms: NonZeroU64,
    private: bool,
}

impl PlaybackCaller {
    fn account_session(&self) -> String {
        match self {
            Self::Browser(claims) => claims.session_id.clone(),
            Self::ServiceKey(credential) => format!("service:{credential}"),
        }
    }

    fn service_credential(&self) -> Option<&str> {
        match self {
            Self::ServiceKey(id) => Some(id),
            Self::Browser(_) => None,
        }
    }

    fn compatible_with(&self, pins: &ReceiptPins) -> bool {
        pins.service_credential.as_deref() == self.service_credential()
            && pins.account_session == self.account_session()
    }

    fn expires_at(&self) -> u64 {
        match self {
            Self::Browser(claims) => claims.expires_at,
            Self::ServiceKey(_) => u64::MAX,
        }
    }
}

struct HeldSlot {
    slot: u32,
    lease: LeaseRow,
    receipt: Option<String>,
}

impl HeldSlot {
    fn from_row(row: &tokio_postgres::Row) -> Result<Self, StoreError> {
        let slot: i32 = row.try_get("slot").map_err(|_| StoreError)?;
        Ok(Self {
            slot: u32::try_from(slot).map_err(|_| StoreError)?,
            lease: playback_lease_from_row(row)?,
            receipt: row.try_get("receipt").map_err(|_| StoreError)?,
        })
    }

    fn pins(&self) -> Result<Option<ReceiptPins>, StoreError> {
        if !is_browser_play(&self.lease.play_id) {
            return Ok(None);
        }
        Ok(matching_pins(self.lease.clone(), self.receipt.as_deref())?.map(|(_, pins)| pins))
    }
}

async fn held_slots(db: &impl PgQuery, user: &str) -> Result<Vec<HeldSlot>, StoreError> {
    db.query_typed(
        "SELECT 0 AS slot, session_id, track_id, play_id, epoch, expires_at, \
                COALESCE(CASE WHEN continuation_epoch = epoch THEN continuation_deadline END, \
                         expires_at) AS continuation_deadline, browser_receipt::text AS receipt \
         FROM public.playback_leases WHERE user_id = $1 \
         UNION ALL SELECT slot, session_id, track_id, play_id, epoch, expires_at, \
                continuation_deadline, browser_receipt::text \
         FROM public.playback_lease_slots WHERE user_id = $1 ORDER BY slot",
        &[(&user, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?
    .iter()
    .map(HeldSlot::from_row)
    .collect()
}

fn matching_pins(
    lease: LeaseRow,
    raw: Option<&str>,
) -> Result<Option<(LeaseRow, ReceiptPins)>, StoreError> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let pins: ReceiptPins = serde_json::from_str(raw).map_err(|_| StoreError)?;
    Ok((pins.play == lease.play_id
        && pins.tab == lease.session_id
        && pins.epoch == lease.epoch
        && pins.expires_at == lease.expires_at)
        .then_some((lease, pins)))
}

pub enum ServiceOpen<R = PrivateReceipt> {
    NotService,
    Opened(R),
    Held {
        max_streams: u32,
        retry_after_secs: u64,
    },
    Renewal,
    Refused,
}

impl<R> ServiceOpen<R> {
    pub fn map<T>(self, f: impl FnOnce(R) -> T) -> ServiceOpen<T> {
        match self {
            Self::Opened(receipt) => ServiceOpen::Opened(f(receipt)),
            Self::NotService => ServiceOpen::NotService,
            Self::Held {
                max_streams,
                retry_after_secs,
            } => ServiceOpen::Held {
                max_streams,
                retry_after_secs,
            },
            Self::Renewal => ServiceOpen::Renewal,
            Self::Refused => ServiceOpen::Refused,
        }
    }
}

pub(crate) async fn service_streams(
    db: &impl PgQuery,
    user: &str,
    lock: bool,
) -> Result<Option<u32>, StoreError> {
    let statement = if lock {
        "SELECT max_concurrent_streams FROM public.service_accounts WHERE user_id = $1 FOR SHARE"
    } else {
        "SELECT max_concurrent_streams FROM public.service_accounts WHERE user_id = $1"
    };
    let Some(row) = db
        .query_typed_opt(statement, &[(&user, Type::TEXT)])
        .await
        .map_err(|_| StoreError)?
    else {
        return Ok(None);
    };
    let streams: i32 = row.try_get(0).map_err(|_| StoreError)?;
    Ok(Some(u32::try_from(streams).map_err(|_| StoreError)?))
}

/// Frees the streams held by library plays of a service key that can no longer play:
/// their grants stopped resolving with the key.
pub(crate) async fn free_refused_key_leases(
    db: &impl PgQuery,
    user: &str,
) -> Result<(), StoreError> {
    let free = |table: &str| {
        format!("UPDATE public.{table} l SET expires_at = 0 WHERE l.user_id = $1 AND l.expires_at > 0 AND l.browser_receipt->>'play' = l.play_id AND (l.browser_receipt->>'epoch')::bigint = l.epoch AND l.browser_receipt->>'service_credential' IS NOT NULL AND NOT EXISTS (SELECT FROM public.native_rest_credentials c WHERE c.id = l.browser_receipt->>'service_credential' AND c.user_id = $1 AND c.revoked_at IS NULL AND c.expires_at >= extract(epoch FROM statement_timestamp()) AND $2 = ANY (c.scopes))")
    };
    let (zero, extra) = (free("playback_leases"), free("playback_lease_slots"));
    let params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] = [
        (&user, Type::TEXT),
        (&crate::native_rest::SCOPE_STREAM_READ, Type::TEXT),
    ];
    let (zero, extra) = futures_util::future::join(
        db.execute_typed(&zero, &params),
        db.execute_typed(&extra, &params),
    )
    .await;
    zero.and(extra).map(|_| ()).map_err(|_| StoreError)
}

// tokio-postgres sends a dropped transaction's ROLLBACK without waiting, and the next
// transaction on this connection would queue behind the account fence it still holds.
pub(crate) async fn refuse<R>(
    tx: PgTransaction<'_>,
    outcome: ServiceOpen<R>,
) -> Result<ServiceOpen<R>, StoreError> {
    tx.rollback().await.map_err(|_| StoreError)?;
    Ok(outcome)
}

fn duration(row: &tokio_postgres::Row) -> Result<Option<NonZeroU64>, StoreError> {
    let duration: Option<i32> = row.try_get("duration_ms").map_err(|_| StoreError)?;
    Ok(duration
        .and_then(|ms| u64::try_from(ms).ok())
        .and_then(NonZeroU64::new))
}

type ReceiptReads = (
    Result<bool, StoreError>,
    Result<bool, StoreError>,
    Result<Option<(ResolvedMusic, tokio_postgres::Row)>, StoreError>,
);

#[allow(
    clippy::too_many_arguments,
    reason = "Receipt operations take their caller, storage and request inputs explicitly"
)]
async fn receipt_reads(
    db: &impl PgQuery,
    caller: &PlaybackCaller,
    policy: &PrivateListening,
    user: &str,
    track: &str,
    play: &str,
    pins: &ReceiptPins,
    scope: BrowserScope<'_>,
) -> Result<ReceiptReads, StoreError> {
    let key = derive_play_idempotency_key(user, track, play).map_err(|_| StoreError)?;
    Ok(futures_util::future::join3(
        caller.authorized(db, policy, user, track),
        playback_privacy_mark(db, user, &key),
        lookup_scoped(
            db,
            track,
            scope.publication,
            Some((pins.accepted_seq, &pins.version)),
            None,
        ),
    )
    .await)
}

impl PrivatePlayback<'_> {
    #[allow(
        clippy::too_many_arguments,
        reason = "Receipt operations take their caller, storage and request inputs explicitly"
    )]
    async fn receipt_for(
        &self,
        db: &impl PgQuery,
        caller: &PlaybackCaller,
        user: &str,
        lease: LeaseRow,
        pins: &ReceiptPins,
        scope: BrowserScope<'_>,
        now: u64,
    ) -> Result<Option<PrivateReceipt>, StoreError> {
        let Some(policy) = self.receipt_policy(
            caller,
            lease.expires_at,
            lease.continuation_deadline,
            pins,
            now,
        ) else {
            return Ok(None);
        };
        let reads = receipt_reads(
            db,
            caller,
            policy,
            user,
            &lease.track_id,
            &lease.play_id,
            pins,
            scope,
        )
        .await?;
        self.receipt_from_reads(caller, user, lease, pins, scope, reads)
    }

    fn receipt_from_reads(
        &self,
        caller: &PlaybackCaller,
        user: &str,
        lease: LeaseRow,
        pins: &ReceiptPins,
        scope: BrowserScope<'_>,
        (authorized, private, publication): ReceiptReads,
    ) -> Result<Option<PrivateReceipt>, StoreError> {
        if !authorized? {
            return Ok(None);
        }
        self.finish_receipt(caller, user, lease, pins, scope, private, publication)
    }

    fn receipt_policy(
        &self,
        caller: &PlaybackCaller,
        exp: u64,
        continuation_deadline: u64,
        pins: &ReceiptPins,
        now: u64,
    ) -> Option<&PrivateListening> {
        let policy = self.policy.filter(|policy| exp <= policy.expires_at)?;
        if !caller.compatible_with(pins)
            || exp <= now
            || exp - now > crate::play_grant::MAX_GRANT_TTL
            || pins.renew_until.is_some_and(|until| exp > until)
            || exp > continuation_deadline.min(caller.expires_at())
            || self.grant_secret.len() < MIN_SECRET_BYTES
        {
            return None;
        }
        Some(policy)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Receipt operations take their caller, storage and request inputs explicitly"
    )]
    fn finish_receipt(
        &self,
        caller: &PlaybackCaller,
        user: &str,
        lease: LeaseRow,
        pins: &ReceiptPins,
        scope: BrowserScope<'_>,
        private: Result<bool, StoreError>,
        publication: Result<Option<(ResolvedMusic, tokio_postgres::Row)>, StoreError>,
    ) -> Result<Option<PrivateReceipt>, StoreError> {
        let exp = lease.expires_at;
        if private? != pins.private {
            return Ok(None);
        }
        let Some((mut music, row)) = publication? else {
            return Ok(None);
        };
        if music.target != pins.target
            || music.target.root_version != scope.root_version
            || music.locator.bucket() != pins.bucket
            || duration(&row)? != Some(pins.duration_ms)
        {
            return Ok(None);
        }
        let digest: String = row.try_get("digest").map_err(|_| StoreError)?;
        music.grant_deadline = UNIX_EPOCH
            .checked_add(Duration::from_secs(exp))
            .ok_or(StoreError)?;
        let grant = mint_grant(
            self.grant_secret,
            user,
            pins.recording_mbid.as_deref().unwrap_or(&lease.track_id),
            &lease.play_id,
            lease.epoch,
            exp,
            &digest,
        )?;
        let relay = BrowserReceipt {
            user_id: user.into(),
            recording_mbid: pins.recording_mbid.clone(),
            session_binding: match caller {
                PlaybackCaller::Browser(claims) => session_binding(claims),
                PlaybackCaller::ServiceKey(_) => pins.account_session.clone(),
            },
            lease,
            artifact_sha256: digest,
            duration_ms: pins.duration_ms,
            grant,
        };
        Ok(Some(PrivateReceipt {
            relay,
            caller: caller.clone(),
            accepted_seq: pins.accepted_seq,
            music,
            slot: 0,
            room: false,
        }))
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Receipt operations take their caller, storage and request inputs explicitly"
    )]
    pub(crate) async fn load_for_stream(
        &self,
        db: &impl PgQuery,
        bearer: &str,
        scope: BrowserScope<'_>,
        now: impl Fn() -> SystemTime,
        headless_enabled: bool,
    ) -> Result<Option<PrivateReceipt>, StoreError> {
        let (user, slot, lease, pins) = match self.stream_receipt(db, bearer, scope, &now).await? {
            StreamLoad::Answered(receipt) => return Ok(receipt),
            StreamLoad::Service {
                user,
                slot,
                lease,
                pins,
            } => (user, slot, lease, pins),
        };
        let Some(credential) = pins.service_credential.clone().filter(|_| headless_enabled) else {
            return Ok(None);
        };
        let caller = PlaybackCaller::ServiceKey(credential);
        let receipt = self
            .receipt_for(db, &caller, &user, lease, &pins, scope, seconds(now())?)
            .await?;
        let Some(mut receipt) = receipt.filter(|receipt| {
            bool::from(
                bearer
                    .as_bytes()
                    .ct_eq(receipt.relay.grant.token.as_bytes()),
            )
        }) else {
            return Ok(None);
        };
        receipt.slot = slot;
        let current = held_play(db, &user, &receipt.relay.lease.play_id).await?;
        Ok(
            (current.is_some_and(|held| held.lease == receipt.relay.lease)
                && now() < receipt.music.grant_deadline)
                .then_some(receipt),
        )
    }

    fn browser_caller(
        row: &tokio_postgres::Row,
        user: &str,
        session: &str,
    ) -> Result<PlaybackCaller, StoreError> {
        let time = |col| {
            let seconds: i64 = row.try_get(col).map_err(|_| StoreError)?;
            u64::try_from(seconds).map_err(|_| StoreError)
        };
        let created_at = time("created_at")?;
        Ok(PlaybackCaller::Browser(SessionClaims {
            session_id: session.into(),
            user_id: user.into(),
            created_at,
            issued_at: created_at,
            expires_at: time("expires_at")?,
            rotation_counter: u32::try_from(
                row.try_get::<_, i32>("rotation_counter")
                    .map_err(|_| StoreError)?,
            )
            .map_err(|_| StoreError)?,
            dbsc: false,
        }))
    }

    pub(crate) fn catalogue_reference(receipt: &PrivateReceipt) -> [u8; 16] {
        receipt.music.target.reference
    }

    pub(crate) async fn open_browser(
        &self,
        db: &mut impl PgConnect,
        claims: &SessionClaims,
        input: &BrowserStart,
        scope: BrowserScope<'_>,
        now: impl Fn() -> SystemTime,
        steps: Option<&Steps<'_>>,
    ) -> Result<Option<PrivateReceipt>, StoreError> {
        self.open(
            db,
            PlaybackCaller::Browser(claims.clone()),
            &claims.user_id,
            input,
            false,
            scope,
            now,
            steps,
        )
        .await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Receipt operations take their caller, storage and request inputs explicitly"
    )]
    pub(crate) async fn open_service_key(
        &self,
        db: &mut impl PgConnect,
        user: &str,
        credential: &str,
        track: &str,
        session: &str,
        renewal: bool,
        scope: BrowserScope<'_>,
        now: impl Fn() -> SystemTime,
    ) -> Result<ServiceOpen, StoreError> {
        let operation = async {
            let Some(policy) = self
                .policy
                .filter(|_| self.grant_secret.len() >= MIN_SECRET_BYTES)
            else {
                return Ok(ServiceOpen::NotService);
            };
            use futures_util::future::{join, join3, join4};
            let tx = db.read_committed().await.map_err(|_| StoreError)?;
            let start = seconds(now())?;
            let caller = PlaybackCaller::ServiceKey(credential.into());
            let requested = crate::catalogue::enrichment_key(track);
            if renewal
                || start >= policy.expires_at
                || !is_valid_key_field(session, 128)
                || requested.is_none()
            {
                let (timeout, streams) = join(
                    tx.set_local_statement_timeout(LOOKUP_TIMEOUT_MS),
                    service_streams(&tx, user, false),
                )
                .await;
                timeout.map_err(|_| StoreError)?;
                return Ok(match streams? {
                    None => ServiceOpen::NotService,
                    Some(_) if renewal => ServiceOpen::Renewal,
                    Some(_) => ServiceOpen::Refused,
                });
            }
            let Some(requested) = requested else {
                return Ok(ServiceOpen::Refused);
            };
            // Each sequential statement costs a Hyperdrive round trip, so these go in one flight.
            let (timeout, service, locked, matching) = join4(
                tx.set_local_statement_timeout(LOOKUP_TIMEOUT_MS),
                service_streams(&tx, user, false),
                lock_playback_account(&tx, user),
                crate::private_library::service_tracks(
                    &tx,
                    user,
                    credential,
                    policy,
                    scope,
                    crate::private_library::ServiceTrackQuery {
                        recordings: Some(&[requested.as_str()]),
                        cursor: None,
                        limit: Some(1),
                    },
                ),
            )
            .await;
            timeout.map_err(|_| StoreError)?;
            if service?.is_none() {
                return refuse(tx, ServiceOpen::NotService).await;
            }
            if !locked? {
                return refuse(tx, ServiceOpen::Refused).await;
            }
            let matching = matching?.into_iter().next();
            let track = matching
                .as_ref()
                .map(|(track, _)| track.as_str())
                .unwrap_or(&requested);
            let ((authorized, streams, publication), (freed, sealed), (slots, private)) = join3(
                join3(
                    caller.authorized(&tx, policy, user, track),
                    service_streams(&tx, user, true),
                    lookup_scoped(&tx, track, scope.publication, None, None),
                ),
                join(
                    free_refused_key_leases(&tx, user),
                    seal_lapsed_leases(&tx, user, start),
                ),
                join(
                    query_playback_lease_slots(&tx, user),
                    tx.query_typed_one(
                        crate::preference_rows::private_session_active_statement(),
                        &[(&user, Type::TEXT), (&session, Type::TEXT)],
                    ),
                ),
            )
            .await;
            if !authorized? {
                return refuse(tx, ServiceOpen::Refused).await;
            }
            let Some(max_streams) = streams? else {
                return refuse(tx, ServiceOpen::Refused).await;
            };
            let Some((music, row)) = publication? else {
                return refuse(tx, ServiceOpen::Refused).await;
            };
            freed?;
            sealed?;
            let slots = slots?;
            let private: bool = private
                .and_then(|row| row.try_get(0))
                .map_err(|_| StoreError)?;
            let (Some(duration_ms), Some(version)) =
                (duration(&row)?, music.locator.binding().storage_pin())
            else {
                return refuse(tx, ServiceOpen::Refused).await;
            };
            if music.target.root_version != scope.root_version {
                return refuse(tx, ServiceOpen::Refused).await;
            }
            let mut play = random_id::<16>().map_err(|_| StoreError)?;
            play.insert_str(0, PREFIX);
            let key = derive_play_idempotency_key(user, track, &play).map_err(|_| StoreError)?;
            let end = playback::continuation_deadline(
                start,
                crate::meter_sink::TrackMeterMeta {
                    track_duration_ms: Some(duration_ms.get()),
                    ..Default::default()
                },
            )
            .min(policy.expires_at)
            .min(start.saturating_add(crate::play_grant::MAX_GRANT_TTL));
            let (acquired, marked) = join(
                acquire_chosen_lease_slot(
                    &tx,
                    &slots,
                    &Default::default(),
                    user,
                    session,
                    track,
                    &play,
                    start,
                    end,
                    end,
                    max_streams,
                    false,
                ),
                async {
                    if private {
                        mark_private_play(&tx, user, &key, start).await
                    } else {
                        Ok(())
                    }
                },
            )
            .await;
            let (acquired, slot) = acquired?;
            let epoch = match acquired {
                LeaseAcquire::Acquired { epoch } => epoch,
                LeaseAcquire::Held { retry_after_secs } => {
                    return Ok(ServiceOpen::Held {
                        max_streams,
                        retry_after_secs,
                    })
                }
            };
            marked?;
            let pins = ReceiptPins {
                account_session: caller.account_session(),
                service_credential: Some(credential.into()),
                recording_mbid: matching.as_ref().map(|(_, row)| row.recording_mbid.clone()),
                play: play.clone(),
                tab: session.into(),
                epoch,
                expires_at: end,
                renew_until: Some(end),
                request_id: None,
                accepted_seq: row.try_get("accepted_seq").map_err(|_| StoreError)?,
                target: music.target,
                bucket: scope.publication.bucket.into(),
                version: version.into(),
                duration_ms,
                private,
            };
            let lease = LeaseRow {
                session_id: session.into(),
                track_id: track.into(),
                play_id: play,
                epoch,
                expires_at: end,
                continuation_deadline: end,
            };
            let json = serde_json::to_string(&pins).map_err(|_| StoreError)?;
            let slot = i32::try_from(slot).map_err(|_| StoreError)?;
            let (receipt, written) = join(
                self.receipt_for(&tx, &caller, user, lease, &pins, scope, seconds(now())?),
                tx.execute_typed(
                    "WITH zero AS (UPDATE public.playback_leases SET browser_receipt = $3::text::jsonb WHERE user_id = $1 AND $2 = 0 RETURNING 1), extra AS (UPDATE public.playback_lease_slots SET browser_receipt = $3::text::jsonb WHERE user_id = $1 AND slot = $2 RETURNING 1) SELECT 1 FROM zero UNION ALL SELECT 1 FROM extra",
                    &[(&user, Type::TEXT), (&slot, Type::INT4), (&json, Type::TEXT)],
                ),
            )
            .await;
            let Some(receipt) = receipt? else {
                return refuse(tx, ServiceOpen::Refused).await;
            };
            if written.map_err(|_| StoreError)? != 1 {
                return Err(StoreError);
            }
            tx.commit().await.map_err(|_| StoreError)?;
            Ok(if now() < receipt.music.grant_deadline {
                ServiceOpen::Opened(receipt)
            } else {
                ServiceOpen::Refused
            })
        };
        with_deadline(operation, LOOKUP_TIMEOUT_MS, StoreError).await
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "Receipt operations take their caller, storage and request inputs explicitly"
    )]
    async fn open(
        &self,
        db: &mut impl PgConnect,
        caller: PlaybackCaller,
        user: &str,
        input: &BrowserStart,
        resume_range: bool,
        scope: BrowserScope<'_>,
        now: impl Fn() -> SystemTime,
        steps: Option<&Steps<'_>>,
    ) -> Result<Option<PrivateReceipt>, StoreError> {
        let operation = async {
            let Some(policy) = self
                .policy
                .filter(|_| self.grant_secret.len() >= MIN_SECRET_BYTES)
            else {
                return Ok(None);
            };
            let start = seconds(now())?;
            let track = &input.track_id;
            let tab = &input.session_id;
            let authorized_until = policy.expires_at.min(caller.expires_at());
            if start >= authorized_until
                || !is_valid_key_field(tab, 128)
                || input
                    .play_id
                    .as_deref()
                    .is_some_and(|play| !is_browser_play(play))
                || input
                    .request_id
                    .as_deref()
                    .is_some_and(|id| !crate::meter_sink::is_uuid_shaped(id))
                || (input.play_id.is_some() && (input.request_id.is_some() || input.check))
                || (input.stop_others && !input.check)
            {
                return Ok(None);
            }
            let tx = db.read_committed().await.map_err(|_| StoreError)?;
            mark(steps, "begin_ms");
            // Each sequential statement costs a Hyperdrive round trip, so the
            // reads go in one flight on this transaction and the lease write
            // with its re-checks in a second. Postgres runs a flight in send
            // order: the account fence first, the lease read before the seal
            // below can change it. A refusal drops the transaction, rolling
            // back the seals this flight sent ahead of the decision.
            let start_i64 = i64::try_from(start).map_err(|_| StoreError)?;
            let seal_params: [(&(dyn tokio_postgres::types::ToSql + Sync), Type); 2] =
                [(&user, Type::TEXT), (&start_i64, Type::INT8)];
            let (
                (timeout, locked, authorized),
                (held, publication, private, beside),
                (sealed_zero, sealed_extra, sounding, service),
            ) = futures_util::future::join3(
                futures_util::future::join3(
                    timed(
                        steps,
                        "first_reply_ms",
                        tx.set_local_statement_timeout(LOOKUP_TIMEOUT_MS),
                    ),
                    timed(steps, "fence_ms", lock_playback_account(&tx, user)),
                    caller.authorized(&tx, policy, user, track),
                ),
                futures_util::future::join4(
                    held_slots(&tx, user),
                    lookup_scoped(&tx, track, scope.publication, None, None),
                    private_session_active(&tx, user, tab),
                    crate::member_devices::beside(&tx, user, tab),
                ),
                futures_util::future::join4(
                    tx.execute_typed(playback::playback_lease_seal_statement(), &seal_params),
                    tx.execute_typed(
                        playback::playback_lease_slots_seal_statement(),
                        &seal_params,
                    ),
                    crate::member_devices::sounding(&tx, user, start),
                    service_streams(&tx, user, false),
                ),
            )
            .await;
            mark(steps, "reads_ms");
            timeout.map_err(|_| StoreError)?;
            if !locked? || !authorized? {
                return Ok(None);
            }
            let (held, sounding, service) = (held?, sounding?, service?);
            let mut own = None;
            for slot in &held {
                let Some(pins) = slot.pins()? else {
                    continue;
                };
                let lease = &slot.lease;
                let live = lease.is_live(start);
                if live && lease.session_id == *tab && !caller.compatible_with(&pins) {
                    return Ok(None);
                }
                let retry = input.play_id.as_ref() == Some(&lease.play_id)
                    || (resume_range && lease.is_continuation(tab, &lease.play_id, track, start));
                let replay = input.request_id.is_some() && input.request_id == pins.request_id;
                // A play that moved to another slot leaves its old row behind.
                if (retry || replay) && (live || own.is_none()) {
                    own = Some((slot, pins, retry));
                }
            }
            let mut continuation = None;
            if let Some((HeldSlot { slot, lease, .. }, pins, retry)) = own {
                if lease.session_id != *tab
                    || lease.track_id != *track
                    || !caller.compatible_with(&pins)
                {
                    return Ok(None);
                }
                let checked_at = seconds(now())?;
                if !retry || lease.is_live(start) {
                    // A paused play kept its lease. It takes up no more room than any other start.
                    if retry && input.beside && service.is_none() {
                        let slots: Vec<playback::SlotRow> = held
                            .iter()
                            .map(|held| (held.slot, held.lease.clone()))
                            .collect();
                        let max_streams = locked_concurrency_cap(&tx, user, start).await?;
                        let reported = sounding.reported(tab);
                        if let playback::SlotChoice::Held { .. } = playback::choose_lease_slot(
                            &slots,
                            tab,
                            &reported,
                            max_streams,
                            false,
                            start,
                        ) {
                            return Ok(None);
                        }
                    }
                    let receipt = self
                        .receipt_for(&tx, &caller, user, lease.clone(), &pins, scope, checked_at)
                        .await?;
                    let beside = |other: &HeldSlot| {
                        other.lease.is_live(start) && other.lease.session_id != *tab
                    };
                    if receipt.is_some() && held.iter().any(beside) {
                        // It is about to sound, and its device still says paused.
                        tx.execute_typed(
                            playback::playback_lease_resume_statement(),
                            &[
                                (&user, Type::TEXT),
                                (&lease.play_id, Type::TEXT),
                                (&start_i64, Type::INT8),
                            ],
                        )
                        .await
                        .map_err(|_| StoreError)?;
                        tx.commit().await.map_err(|_| StoreError)?;
                    }
                    return Ok(receipt.map(|receipt| PrivateReceipt {
                        slot: *slot,
                        ..receipt
                    }));
                }
                continuation = Some(pins);
            }
            let slots: Vec<playback::SlotRow> = held
                .into_iter()
                .map(|held| (held.slot, held.lease))
                .collect();
            let mut beside = beside?;
            let mut reported = sounding.reported(tab);
            // One device needs no look at the plan.
            let shared = beside.outdated
                || reported.unleased > 0
                || slots
                    .iter()
                    .any(|(slot, row)| row.is_live(start) && (*slot > 0 || row.session_id != *tab));
            let max_streams = match service {
                Some(streams) => streams,
                None if shared => locked_concurrency_cap(&tx, user, start).await?,
                None => 1,
            };
            beside.for_plan(max_streams);
            let takeover = if service.is_some() {
                reported = Default::default();
                false
            } else if input.beside || sounding.outdated(tab, max_streams) {
                false
            } else if max_streams > 1 || sounding.shares(tab) {
                sounding.turn(tab)
            } else {
                matches!(caller, PlaybackCaller::Browser(_))
                    && (!input.auto_advance || input.client_pub.is_some())
            };
            let decide = |takeover| {
                playback::choose_lease_slot(&slots, tab, &reported, max_streams, takeover, start)
            };
            let mut choice = decide(takeover);
            let room = max_streams > 1 && matches!(choice, playback::SlotChoice::Use { .. });
            if input.check && !room && service.is_none() {
                choice = decide(true);
            }
            let playback::SlotChoice::Use { slot, ends } = choice else {
                return Ok(None);
            };
            let mut marked_new_play = false;
            let mut pins = if let Some(pins) = continuation {
                pins
            } else {
                let late = beside.yielding && !input.check && !input.auto_advance;
                if input.play_id.is_some() || beside.outdated || late {
                    return Ok(None);
                }
                let Some((music, row)) = publication? else {
                    return Ok(None);
                };
                if music.target.root_version != scope.root_version {
                    return Ok(None);
                }
                let Some(duration_ms) = duration(&row)? else {
                    return Ok(None);
                };
                let Some(version) = music.locator.binding().storage_pin() else {
                    return Ok(None);
                };
                let mut play = random_id::<16>().map_err(|_| StoreError)?;
                play.insert_str(0, PREFIX);
                let private = private?;
                marked_new_play = private;
                ReceiptPins {
                    account_session: caller.account_session(),
                    service_credential: None,
                    recording_mbid: None,
                    play,
                    tab: tab.clone(),
                    epoch: 0,
                    expires_at: 0,
                    renew_until: Some(authorized_until),
                    request_id: input.request_id.clone(),
                    accepted_seq: row.try_get("accepted_seq").map_err(|_| StoreError)?,
                    target: music.target,
                    bucket: scope.publication.bucket.into(),
                    version: version.into(),
                    duration_ms,
                    private,
                }
            };
            let Some(renew_until) = pins.renew_until else {
                return Ok(None);
            };
            if start >= renew_until {
                return Ok(None);
            }
            let end = playback::continuation_deadline(
                start,
                crate::meter_sink::TrackMeterMeta {
                    track_duration_ms: Some(pins.duration_ms.get()),
                    ..Default::default()
                },
            )
            .min(authorized_until)
            .min(renew_until)
            .min(start.saturating_add(crate::play_grant::MAX_GRANT_TTL));
            sealed_zero.map_err(|_| StoreError)?;
            sealed_extra.map_err(|_| StoreError)?;
            pins.expires_at = end;
            let Some(policy) = self.receipt_policy(&caller, end, end, &pins, seconds(now())?)
            else {
                return Ok(None);
            };
            let json = serde_json::to_string(&pins).map_err(|_| StoreError)?;
            let key =
                derive_play_idempotency_key(user, track, &pins.play).map_err(|_| StoreError)?;
            let (marked, acquired, reads) = futures_util::future::join3(
                async {
                    if marked_new_play {
                        mark_private_play(&tx, user, &key, start).await
                    } else {
                        Ok(())
                    }
                },
                timed(
                    steps,
                    "lease_ms",
                    acquire_browser_lease(
                        &tx, user, slot, &ends, tab, track, &pins.play, start, end, &json,
                    ),
                ),
                receipt_reads(&tx, &caller, policy, user, track, &pins.play, &pins, scope),
            )
            .await;
            mark(steps, "recheck_ms");
            marked?;
            let epoch = acquired?;
            pins.epoch = epoch;
            let lease = LeaseRow {
                session_id: tab.clone(),
                track_id: track.clone(),
                play_id: pins.play.clone(),
                epoch,
                expires_at: end,
                continuation_deadline: end,
            };
            let Some(receipt) =
                self.receipt_from_reads(&caller, user, lease, &pins, scope, reads?)?
            else {
                return Ok(None);
            };
            // A check drops the transaction instead, and the playing device keeps its lease.
            if !input.check {
                tx.commit().await.map_err(|_| StoreError)?;
                mark(steps, "commit_ms");
            }
            Ok(
                (now() < receipt.music.grant_deadline).then_some(PrivateReceipt {
                    slot,
                    room,
                    ..receipt
                }),
            )
        };
        // On the heap: its flights make this future large.
        with_deadline(Box::pin(operation), LOOKUP_TIMEOUT_MS, StoreError).await
    }
}

fn stream_grant_user(secret: &[u8], bearer: &str, now: u64) -> Option<(String, String, String)> {
    if bearer.len() > 1800 {
        return None;
    }
    let (signed, signature) = bearer.rsplit_once('.')?;
    let encoded = signed.strip_prefix("v4.")?;
    if !verify_grant_signature(secret, signed, signature) {
        return None;
    }
    let payload = crate::b64::decode(encoded).ok()?;
    let mut parts = std::str::from_utf8(&payload).ok()?.split('|');
    let (user, track, play, epoch, expires, digest) = (
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
        parts.next()?,
    );
    let exp = expires.parse::<u64>().ok()?;
    if parts.next().is_some()
        || !is_browser_play(play)
        || derive_play_idempotency_key(user, track, play).is_err()
        || !epoch.bytes().all(|b| b.is_ascii_digit())
        || epoch.parse::<u64>().is_err()
        || !expires.bytes().all(|b| b.is_ascii_digit())
        || exp <= now
        || exp - now > crate::play_grant::MAX_GRANT_TTL
        || !nntune_core::transcode::canonical_sha256_hex(digest).is_ok_and(|hash| hash == digest)
    {
        return None;
    }
    Some((user.into(), track.into(), play.into()))
}

#[path = "private_receipt_flight.rs"]
mod receipt_flight;
use receipt_flight::{held_play, StreamLoad};

#[cfg(all(test, not(target_arch = "wasm32")))]
#[path = "../tests/support/private_playback_offline_client.rs"]
mod offline;
#[cfg(all(test, not(target_arch = "wasm32")))]
use crate::postgres::PgClient;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_grant_requires_live_signed_browser_claims() {
        let key = [42; 32];
        let play = format!("{PREFIX}{}", "A".repeat(22));
        let digest = "a".repeat(64);
        let grant = mint_grant(&key, "member", "track", &play, 1, 120, &digest).unwrap();
        assert_eq!(
            stream_grant_user(&key, &grant.token, 119),
            Some(("member".into(), "track".into(), play.clone()))
        );
        assert!(stream_grant_user(&key, &grant.token, 120).is_none());
        assert!(stream_grant_user(&[17; 32], &grant.token, 119).is_none());
        assert!(stream_grant_user(&key, &format!("{}.", grant.token), 119).is_none());
        let non_browser =
            mint_grant(&key, "member", "track", "private_other", 1, 120, &digest).unwrap();
        assert!(stream_grant_user(&key, &non_browser.token, 119).is_none());
        let extra_field =
            mint_grant(&key, "member|other", "track", &play, 1, 120, &digest).unwrap();
        assert!(stream_grant_user(&key, &extra_field.token, 119).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[tokio::test]
    async fn stream_receipt_authenticates_before_querying_storage() {
        let db = offline::offline_client().await;
        let key = [42; 32];
        let policy = PrivateListening {
            owner_user_id: "owner".into(),
            invite_ids: vec![1],
            expires_at: 3_600,
            library_scope: None,
        };
        let service = PrivatePlayback {
            policy: Some(&policy),
            grant_secret: &key,
        };
        let scope = BrowserScope {
            publication: PublicationScope {
                environment: [1; 16],
                library: [2; 16],
                provider_configuration: [3; 16],
                bucket: "test-bucket",
            },
            root_version: [4; 16],
        };
        let load = async |signing_key: &[u8]| {
            let play = format!("{PREFIX}{}", "A".repeat(22));
            let grant = mint_grant(
                signing_key,
                "member",
                "track",
                &play,
                1,
                120,
                &"a".repeat(64),
            )
            .unwrap();
            service
                .load_for_stream(
                    &db,
                    &grant.token,
                    scope,
                    || UNIX_EPOCH + Duration::from_secs(119),
                    false,
                )
                .await
        };
        assert!(
            load(&key).await.is_err(),
            "a valid grant reaches the offline store"
        );
        assert!(matches!(load(&[17; 32]).await, Ok(None)));
    }
}
