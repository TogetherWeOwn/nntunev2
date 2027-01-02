//! Every read as a pair: its statement on the row tables, then its twin on the packed mirror.
//! `Mirror` accepts only pairs, so no read can stay behind on one layout.

use std::sync::atomic::{AtomicBool, Ordering};
use tokio_postgres::error::SqlState;
use tokio_postgres::types::ToSql;
use tokio_postgres::{Client, Error, Row, TransactionBuilder};

use super::Kind;

// The API Worker looks for the same marker, so both change layout together.
const LAYOUT: &str = "
    SELECT EXISTS (
        SELECT FROM pg_catalog.pg_class c
        JOIN pg_catalog.pg_namespace n ON n.oid = c.relnamespace
        WHERE n.nspname = 'mb_pruned' AND c.relname = 'mb_cutover_active' AND c.relkind = 'r'
    )";

pub(super) struct Mirror {
    client: Client,
    packed: AtomicBool,
}

impl Mirror {
    pub(super) async fn open(client: Client) -> Result<Self, Error> {
        let packed = client.query_one(LAYOUT, &[]).await?.try_get(0)?;
        Ok(Self {
            client,
            packed: AtomicBool::new(packed),
        })
    }

    #[cfg(test)]
    pub(super) fn pick<T>(&self, [row, packed]: [T; 2]) -> T {
        if self.is_packed() {
            packed
        } else {
            row
        }
    }

    pub(super) fn is_packed(&self) -> bool {
        self.packed.load(Ordering::Relaxed)
    }

    pub(super) fn is_layout_error(error: &Error) -> bool {
        matches!(
            error.code(),
            Some(
                &SqlState::INSUFFICIENT_PRIVILEGE
                    | &SqlState::UNDEFINED_TABLE
                    | &SqlState::INVALID_SCHEMA_NAME
                    | &SqlState::UNDEFINED_FUNCTION
            )
        )
    }

    pub(super) async fn confirm_rollback(&self) -> bool {
        // The rollback revokes compact access and drops the marker in one commit.
        let active = self
            .client
            .query_one(LAYOUT, &[])
            .await
            .and_then(|row| row.try_get::<_, bool>(0));
        if matches!(active, Ok(false)) {
            self.packed.store(false, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub(super) async fn query(
        &self,
        read: [&str; 2],
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Vec<Row>, Error> {
        let [row, packed] = read;
        if self.is_packed() {
            match self.client.query(packed, params).await {
                Err(ref error) if Self::is_layout_error(error) && self.confirm_rollback().await => {
                }
                result => return result,
            }
        }
        self.client.query(row, params).await
    }

    pub(super) async fn query_opt(
        &self,
        read: [&str; 2],
        params: &[&(dyn ToSql + Sync)],
    ) -> Result<Option<Row>, Error> {
        let [row, packed] = read;
        if self.is_packed() {
            match self.client.query_opt(packed, params).await {
                Err(ref error) if Self::is_layout_error(error) && self.confirm_rollback().await => {
                }
                result => return result,
            }
        }
        self.client.query_opt(row, params).await
    }

    pub(super) async fn checkpoint_readable(&self) -> Result<bool, Error> {
        loop {
            let readable = self.query_opt(STATE_READABLE, &[]).await?;
            let readable = readable
                .map(|row| row.try_get::<_, bool>(0))
                .transpose()?
                .unwrap_or(false);
            // Revoking SELECT can make the probe return false without a layout error.
            if readable || !self.is_packed() || !self.confirm_rollback().await {
                return Ok(readable);
            }
        }
    }

    pub(super) fn build_transaction(&mut self) -> TransactionBuilder<'_> {
        self.client.build_transaction()
    }
}

pub(super) fn lookup(kind: Kind) -> [&'static str; 2] {
    let packed = match kind {
        Kind::Artist => {
            "SELECT mbid::text AS mbid, name, sort_name, type, country::text AS country
             FROM mb_pruned.mb_artist_lookup(ARRAY[$1::text::uuid])"
        }
        Kind::Release => {
            "SELECT mbid::text AS mbid, artist_mbid::text AS artist_mbid, title, release_type, year, caa_url
             FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid])"
        }
        Kind::Recording => {
            "SELECT r.mbid::text AS mbid, p.mbid::text AS release_mbid, r.title,
                    CASE WHEN p.mbid IS NOT NULL THEN r.track_no END AS track_no,
                    r.duration_ms, NULL::smallint AS medium_no
             FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid]) r
             LEFT JOIN LATERAL mb_pruned.mb_release_lookup(ARRAY[r.release_mbid]) p ON true"
        }
    };
    [super::lookup_sql(kind), packed]
}

pub(super) fn search(kind: Kind, limit: u32, offset: u32) -> [String; 2] {
    let function = match kind {
        Kind::Artist => "mb_pruned.mb_artist_search",
        Kind::Release => "mb_pruned.mb_release_search",
        Kind::Recording => "mb_pruned.mb_recording_search",
    };
    let artist = if kind == Kind::Release {
        "artist_mbid::text AS artist_mbid, artist_name"
    } else {
        "NULL::text AS artist_mbid, NULL::text AS artist_name"
    };
    let packed = format!(
        "SELECT mbid::text AS mbid, label, score, {artist}
         FROM {function}($1::text, {limit}, {offset})
         ORDER BY score DESC, label, mbid"
    );
    [super::search_sql(kind, limit, offset), packed]
}

const STATE_READABLE: [&str; 2] = [
    super::STATE_READABLE_SQL,
    "SELECT coalesce(has_table_privilege(
     to_regclass('mb_pruned.mb_cc0_refresh_state'), 'SELECT'), false)",
];

pub(super) const PRINTED_TITLES: [&str; 2] = [
    super::PRINTED_TITLES_SQL,
    "SELECT s.sequence, (j ->> 'revision')::bigint
     FROM mb_pruned.mb_cc0_refresh_state s, to_jsonb(s) j
     WHERE s.singleton AND j ->> 'titles_sequence' = s.sequence::text
       AND j ->> 'revision' IS NOT NULL",
];

pub(super) const RELEASE_EXISTS: [&str; 2] = [
    super::RELEASE_EXISTS_SQL,
    "SELECT 1 FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid])",
];

pub(super) const RELEASE_RECORDINGS: [&str; 2] = [
    super::RELEASE_RECORDINGS_SQL,
    "WITH tracks AS MATERIALIZED (
        SELECT recording_mbid, medium_no, track_no, title
        FROM mb_pruned.mb_tracks_for_release($1::text::uuid)
        ORDER BY medium_no, track_no, recording_mbid LIMIT 1000
    ), recordings AS (
        SELECT * FROM mb_pruned.mb_recording_lookup(ARRAY(SELECT DISTINCT recording_mbid FROM tracks))
    )
    SELECT r.mbid::text AS mbid, ($1::text::uuid)::text AS release_mbid,
           coalesce(CASE WHEN $2 THEN t.title END, r.title) AS title,
           t.track_no, r.duration_ms, t.medium_no
    FROM tracks t JOIN recordings r ON r.mbid = t.recording_mbid
    ORDER BY t.medium_no, t.track_no, r.mbid",
];

pub(super) const GROUP_EXISTS: [&str; 2] = [
    super::GROUP_EXISTS_SQL,
    "SELECT 1 FROM mb_pruned.mb_release_group_lookup($1::text::uuid)",
];

pub(super) const GROUP_LOOKUP: [&str; 2] = [
    super::GROUP_LOOKUP_SQL,
    "SELECT mbid::text AS mbid, name, artist_mbid::text AS artist_mbid, type AS release_group_type
     FROM mb_pruned.mb_release_group_lookup($1::text::uuid)",
];

pub(super) const RELEASE_GROUP_OF: [&str; 2] = [
    super::RELEASE_GROUP_OF_SQL,
    "SELECT release_group_mbid::text AS group_mbid
     FROM mb_pruned.mb_release_lookup(ARRAY[$1::text::uuid])",
];

pub(super) const GROUP_RELEASES: [&str; 2] = [
    super::GROUP_RELEASES_SQL,
    "SELECT mbid::text AS mbid, artist_mbid::text AS artist_mbid, title, release_type, year, caa_url
     FROM mb_pruned.mb_release_lookup(ARRAY(SELECT mb_pruned.mb_linked_releases($1::text::uuid, 'group')))
     ORDER BY year NULLS LAST, title, mbid LIMIT 1000",
];

pub(super) const ARTIST_EXISTS: [&str; 2] = [
    super::ARTIST_EXISTS_SQL,
    "SELECT 1 FROM mb_pruned.mb_artist_lookup(ARRAY[$1::text::uuid])",
];

pub(super) const ARTIST_URLS: [&str; 2] = [
    super::ARTIST_URLS_SQL,
    "SELECT a.url_mbid::text AS url_mbid, u.url, a.link_name
     FROM mb_pruned.mb_artist_urls($1::text::uuid) a
     CROSS JOIN LATERAL mb_pruned.mb_url_lookup(a.url_mbid) AS u(url)
     WHERE u.url IS NOT NULL
     ORDER BY u.url, a.link_name LIMIT 100",
];

pub(super) const RECORDING_EXISTS: [&str; 2] = [
    super::RECORDING_EXISTS_SQL,
    "SELECT 1 FROM mb_pruned.mb_recording_lookup(ARRAY[$1::text::uuid])",
];

pub(super) const RECORDING_VIDEOS: [&str; 2] = [
    super::RECORDING_VIDEOS_SQL,
    "WITH related AS (
        SELECT $1::text::uuid AS mbid
        UNION ALL
        SELECT mb_pruned.mb_music_video_relatives($1::text::uuid)
    )
    SELECT DISTINCT r.mbid::text AS recording_mbid, u.url, v.link_name
    FROM related r
    CROSS JOIN LATERAL mb_pruned.mb_recording_urls(r.mbid) v
    CROSS JOIN LATERAL mb_pruned.mb_url_lookup(v.url_mbid) AS u(url)
    WHERE u.url IS NOT NULL AND v.is_video
    ORDER BY recording_mbid, u.url, v.link_name LIMIT 500",
];

pub(super) const RECORDING_ISRCS: [&str; 2] = [
    super::RECORDING_ISRCS_SQL,
    "SELECT isrc FROM mb_pruned.mb_recording_isrcs($1::text::uuid) AS c(isrc)
     ORDER BY isrc LIMIT 100",
];
