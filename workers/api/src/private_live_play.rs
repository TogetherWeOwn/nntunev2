//! A service account's play of a track the music source is still
//! downloading for it: no receipt and no private storage, only a lease slot
//! and a live grant that the Stream relay turns into the source's bytes.
use super::*;
use crate::{
    ledger::is_valid_key_field,
    play_grant::{issue_live_at, LiveGrant, MAX_GRANT_TTL},
    private_playback::browser::{service_streams, ServiceOpen, PREFIX},
    worker_entry::{
        acquire_chosen_lease_slot, lock_playback_account, query_playback_lease_slots,
        seal_lapsed_leases,
    },
};

/// Fulfilment priority of a request a member is waiting on right now.
pub(crate) const LIVE_PRIORITY: i16 = 1000;

/// The request's job must be one this account supports, still open, and
/// already started at the source. Only `fetching`, `pulling` and `ingesting`
/// carry the source job id.
const LIVE_JOB_SQL: &str = "SELECT j.source_job_id FROM public.track_request_supporters s \
     JOIN public.track_requests r ON r.id = s.request_id \
     JOIN public.fulfilment_job_requests m ON m.request_id = r.id \
     JOIN public.fulfilment_jobs j ON j.request_id = m.job_id \
     WHERE s.user_id = $1 AND r.status = 'open' AND r.target_kind = 'recording' \
       AND r.target_mbid = $2 AND j.priority = $3 AND j.source_job_id IS NOT NULL \
       AND j.state IN ('fetching', 'pulling', 'ingesting') \
     ORDER BY j.created_at DESC LIMIT 1";

#[derive(Clone)]
pub struct LiveReceipt {
    pub lease: LeaseRow,
    pub grant: IssuedGrant,
}

impl PrivatePlayback<'_> {
    /// Start a live play in one of the service plan's lease slots. Like a
    /// service key's private play, each start is a new play with one fixed
    /// window and no heartbeat; the same `session` replaces its own slot.
    pub(crate) async fn open_live_key(
        &self,
        db: &mut impl PgConnect,
        user: &str,
        track: &str,
        session: &str,
        now: impl Fn() -> SystemTime,
    ) -> Result<ServiceOpen<LiveReceipt>, StoreError> {
        let operation = async {
            let Some(mbid) = crate::catalogue::enrichment_key(track)
                .filter(|_| is_valid_key_field(session, 128))
            else {
                return Ok(ServiceOpen::Refused);
            };
            let tx = db.read_committed().await.map_err(|_| StoreError)?;
            let start = seconds(now())?;
            // Account fence, then the plan row, as every other start orders them.
            let priority = LIVE_PRIORITY;
            let (timeout, streams, locked, job) = futures_util::future::join4(
                tx.set_local_statement_timeout(LOOKUP_TIMEOUT_MS),
                service_streams(&tx, user, true),
                lock_playback_account(&tx, user),
                tx.query_typed_opt(
                    LIVE_JOB_SQL,
                    &[
                        (&user, Type::TEXT),
                        (&mbid, Type::TEXT),
                        (&priority, Type::INT2),
                    ],
                ),
            )
            .await;
            timeout.map_err(|_| StoreError)?;
            let Some(max_streams) = streams? else {
                return Ok(ServiceOpen::NotService);
            };
            if !locked? {
                return Ok(ServiceOpen::Refused);
            }
            let Some(job) = job.map_err(|_| StoreError)? else {
                return Ok(ServiceOpen::Refused);
            };
            let source_job_id: String = job.try_get(0).map_err(|_| StoreError)?;
            let (sealed, slots) = futures_util::future::join(
                seal_lapsed_leases(&tx, user, start),
                query_playback_lease_slots(&tx, user),
            )
            .await;
            sealed?;
            let slots = slots?;
            let mut play = random_id::<16>().map_err(|_| StoreError)?;
            play.insert_str(0, PREFIX);
            let end = playback::continuation_deadline(start, Default::default())
                .min(start.saturating_add(MAX_GRANT_TTL));
            let (acquired, _) = acquire_chosen_lease_slot(
                &tx,
                &slots,
                user,
                session,
                &mbid,
                &play,
                start,
                end,
                end,
                max_streams,
                false,
            )
            .await?;
            let epoch = match acquired {
                LeaseAcquire::Acquired { epoch } => epoch,
                LeaseAcquire::Held { retry_after_secs } => {
                    return Ok(ServiceOpen::Held {
                        max_streams,
                        retry_after_secs,
                    })
                }
            };
            let grant = LiveGrant {
                user_id: user.into(),
                track_id: mbid.clone(),
                play_id: play.clone(),
                lease_epoch: epoch,
                source_job_id,
                exp_unix: end,
            };
            let Ok(grant) = issue_live_at(&grant, start, end - start, Some(self.grant_secret))
            else {
                return Err(StoreError);
            };
            tx.commit().await.map_err(|_| StoreError)?;
            let lease = LeaseRow {
                session_id: session.into(),
                track_id: mbid,
                play_id: play,
                epoch,
                expires_at: end,
                continuation_deadline: end,
            };
            Ok(ServiceOpen::Opened(LiveReceipt { lease, grant }))
        };
        with_deadline(operation, LOOKUP_TIMEOUT_MS, StoreError).await
    }
}
