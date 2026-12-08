//! The popular feed's catalogue [`History`] (queue row 161p, slice d). It
//! skips a candidate when the shared catalogue holds its recording, when a
//! job or open request already covers it, or when the queue failed or
//! declined it before. Dormant: nothing builds it yet.
//!
//! A candidate without a chart recording MBID is looked up by its ISRC on
//! the mirror. One with neither, or whose ISRC names several recordings,
//! passes to matching, which sends an ambiguous ISRC to admin review.
//! Admission still refuses the matched recording if any job covers it.

use nntune_popular_feed::plan::{Candidate, History, Skip};
use nntune_popular_feed::{is_isrc, is_mbid, FeedError};
use tokio_postgres::types::Type;

use crate::postgres::PgQuery;

#[cfg(all(test, feature = "postgres-tests"))]
#[path = "popular_feed_history_postgres_tests.rs"]
mod postgres_tests;

/// Two rows tell a unique ISRC from an ambiguous one.
const ISRC_SQL: &str = "SELECT DISTINCT recording_mbid::text FROM mb_recording_isrc \
     WHERE isrc = $1 ORDER BY 1 LIMIT 2";
pub(crate) const COMPACT_ISRC_SQL: &str = "SELECT DISTINCT recording_mbid::text
     FROM mb_pruned.mb_isrc_recordings(ARRAY[$1::text]) ORDER BY 1 LIMIT 2";

/// `$1` is a lowercase recording MBID. Ledger and job MBIDs compare
/// without case, as admission does; request MBIDs are stored lowercase.
/// Only shared ledger rows (no owner) count as catalogued.
const CHECK_SQL: &str = "SELECT \
     EXISTS (SELECT 1 FROM library l WHERE l.user_id IS NULL AND EXISTS \
       (SELECT 1 FROM unnest(l.recording_mbids) AS m WHERE lower(m) = $1)) \
       AS catalogued, \
     EXISTS (SELECT 1 FROM fulfilment_jobs j WHERE j.target_kind = 'recording' \
       AND lower(j.target_mbid) = $1 AND j.state <> 'failed') \
     OR EXISTS (SELECT 1 FROM track_requests r WHERE r.target_kind = 'recording' \
       AND r.target_mbid = $1 AND r.status = 'open') AS queued, \
     EXISTS (SELECT 1 FROM fulfilment_jobs j WHERE j.target_kind = 'recording' \
       AND lower(j.target_mbid) = $1 AND j.state = 'failed') \
     OR EXISTS (SELECT 1 FROM track_requests r WHERE r.target_kind = 'recording' \
       AND r.target_mbid = $1 AND r.status = 'declined') AS rejected";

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

    /// The candidate's recording: its chart MBID, else its ISRC's only one.
    async fn recording(&self, candidate: &Candidate) -> Result<Option<String>, FeedError> {
        let entry = &candidate.entry;
        if let Some(mbid) = entry.recording_mbid.as_deref().filter(|m| is_mbid(m)) {
            return Ok(Some(mbid.to_owned()));
        }
        let Some(isrc) = entry.isrc.as_deref().filter(|i| is_isrc(i)) else {
            return Ok(None);
        };
        let rows = (self.mirror)
            .query_typed(
                self.mirror.mirror_statement(ISRC_SQL, COMPACT_ISRC_SQL),
                &[(&isrc, Type::TEXT)],
            )
            .await
            .map_err(|_| FeedError::Store)?;
        match rows.as_slice() {
            [row] => row.try_get(0).map(Some).map_err(|_| FeedError::Store),
            _ => Ok(None),
        }
    }
}

impl<A: PgQuery, M: PgQuery> History for PgHistory<A, M> {
    async fn check(&self, candidate: &Candidate) -> Result<Option<Skip>, FeedError> {
        let Some(mbid) = self.recording(candidate).await? else {
            return Ok(None);
        };
        let row = self
            .app
            .query_typed_one(CHECK_SQL, &[(&mbid, Type::TEXT)])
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
