//! The popular feed's catalogue [`History`] (queue row 161p, slice d). It
//! skips a candidate when the shared catalogue holds its recording, when a
//! job or open request already covers it, or when the queue failed or
//! declined it before. Dormant: nothing builds it yet.
//!
//! A candidate without a chart recording MBID is looked up by its ISRC on
//! the mirror. One with neither passes to matching. Admission still
//! refuses the matched recording if any job covers it.

use nntune_popular_feed::plan::{Candidate, History, Skip};
use nntune_popular_feed::{is_isrc, is_mbid, FeedError};
use tokio_postgres::types::Type;

use crate::postgres::PgQuery;

#[cfg(all(test, feature = "postgres-tests"))]
#[path = "popular_feed_history_postgres_tests.rs"]
mod postgres_tests;

/// Mirror recordings read per ISRC.
pub const MAX_ISRC_RECORDINGS: i64 = 20;

const ISRC_SQL: &str = "SELECT DISTINCT recording_mbid::text FROM mb_recording_isrc \
     WHERE isrc = $1 ORDER BY 1 LIMIT $2";

/// `$1` holds lowercase recording MBIDs. Ledger and job MBIDs compare
/// without case, as admission does; request MBIDs are stored lowercase.
/// Only shared ledger rows (no owner) count as catalogued.
const CHECK_SQL: &str = "SELECT \
     EXISTS (SELECT 1 FROM library l WHERE l.user_id IS NULL AND EXISTS \
       (SELECT 1 FROM unnest(l.recording_mbids) AS m WHERE lower(m) = ANY ($1::text[]))) \
       AS catalogued, \
     EXISTS (SELECT 1 FROM fulfilment_jobs j WHERE j.target_kind = 'recording' \
       AND lower(j.target_mbid) = ANY ($1::text[]) AND j.state <> 'failed') \
     OR EXISTS (SELECT 1 FROM track_requests r WHERE r.target_kind = 'recording' \
       AND r.target_mbid = ANY ($1::text[]) AND r.status = 'open') AS queued, \
     EXISTS (SELECT 1 FROM fulfilment_jobs j WHERE j.target_kind = 'recording' \
       AND lower(j.target_mbid) = ANY ($1::text[]) AND j.state = 'failed') \
     OR EXISTS (SELECT 1 FROM track_requests r WHERE r.target_kind = 'recording' \
       AND r.target_mbid = ANY ($1::text[]) AND r.status = 'declined') AS rejected";

/// History over the app database and the MusicBrainz mirror.
pub struct PgHistory<A, M> {
    app: A,
    mirror: M,
}

impl<A: PgQuery, M: PgQuery> PgHistory<A, M> {
    /// `app` is the app database; `mirror` the mirror cluster (`MB_DB`).
    pub fn new(app: A, mirror: M) -> Self {
        Self { app, mirror }
    }

    /// The candidate's recordings: its chart MBID, else its ISRC's.
    async fn recordings(&self, candidate: &Candidate) -> Result<Vec<String>, FeedError> {
        let entry = &candidate.entry;
        if let Some(mbid) = entry.recording_mbid.as_deref().filter(|m| is_mbid(m)) {
            return Ok(vec![mbid.to_owned()]);
        }
        let Some(isrc) = entry.isrc.as_deref().filter(|i| is_isrc(i)) else {
            return Ok(Vec::new());
        };
        let limit = MAX_ISRC_RECORDINGS;
        let rows = (self.mirror)
            .query_typed(ISRC_SQL, &[(&isrc, Type::TEXT), (&limit, Type::INT8)])
            .await
            .map_err(|_| FeedError::Store)?;
        rows.iter()
            .map(|row| row.try_get::<_, String>(0).map_err(|_| FeedError::Store))
            .collect()
    }
}

impl<A: PgQuery, M: PgQuery> History for PgHistory<A, M> {
    async fn check(&self, candidate: &Candidate) -> Result<Option<Skip>, FeedError> {
        let mbids = self.recordings(candidate).await?;
        if mbids.is_empty() {
            return Ok(None);
        }
        let row = self
            .app
            .query_typed_one(CHECK_SQL, &[(&mbids, Type::TEXT_ARRAY)])
            .await;
        let row = row.map_err(|_| FeedError::Store)?;
        let flag = |name: &str| row.try_get::<_, bool>(name).map_err(|_| FeedError::Store);
        Ok(skip(
            flag("catalogued")?,
            flag("queued")?,
            flag("rejected")?,
        ))
    }
}

/// Catalogued wins, then an open job or request, then a past rejection.
fn skip(catalogued: bool, queued: bool, rejected: bool) -> Option<Skip> {
    match (catalogued, queued, rejected) {
        (true, _, _) => Some(Skip::Catalogued),
        (_, true, _) => Some(Skip::Queued),
        (_, _, true) => Some(Skip::Rejected),
        _ => None,
    }
}
