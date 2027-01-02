use std::collections::HashMap;

use tokio_postgres::{types::Type, Error};

use crate::{daylist_plan::Play, postgres::PgQuery};

pub const MIN_MEMBERS: i64 = 3;
pub const MONTH_SECS: u64 = 30 * 86_400;
pub const READ_TIMEOUT_MS: u64 = 3_000;

macro_rules! played {
    () => {
        "l.bytes_served > 0 AND l.stream_seconds >= 30 AND NOT EXISTS \
         (SELECT 1 FROM public.private_plays pp \
          WHERE pp.user_id = l.user_id AND pp.play_key = l.idempotency_key)"
    };
}

macro_rules! before_today {
    () => {
        "l.recorded_at < (extract(epoch FROM now())::bigint / 86400 * 86400)"
    };
}

const SQL: &str = concat!(
    "SELECT l.track_id, count(DISTINCT (l.user_id, l.recorded_at / 86400)) AS n \
     FROM public.stream_play_ledger l \
     WHERE l.track_id = ANY($1::text[]) AND ",
    before_today!(),
    " AND ",
    played!(),
    " GROUP BY l.track_id HAVING count(DISTINCT l.user_id) >= $3 \
     UNION ALL \
     SELECT NULL::text, count(DISTINCT l.user_id) FROM public.stream_play_ledger l \
     WHERE l.track_id = ANY($2::text[]) AND l.recorded_at >= $4 AND ",
    before_today!(),
    " AND ",
    played!(),
    " HAVING count(DISTINCT l.user_id) >= $3"
);

fn blur(n: i64) -> i64 {
    (n + 2) / 5 * 5
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Plays {
    pub tracks: HashMap<String, i64>,
    pub monthly_listeners: Option<i64>,
}

pub(crate) async fn read(
    db: &impl PgQuery,
    shown: &[String],
    artist: &[String],
    since: i64,
) -> Result<Plays, Error> {
    if shown.is_empty() && artist.is_empty() {
        return Ok(Plays::default());
    }
    let rows = db
        .query_typed(
            SQL,
            &[
                (&shown, Type::TEXT_ARRAY),
                (&artist, Type::TEXT_ARRAY),
                (&MIN_MEMBERS, Type::INT8),
                (&since, Type::INT8),
            ],
        )
        .await?;
    let mut plays = Plays::default();
    for row in &rows {
        let n: i64 = row.try_get("n")?;
        match row.try_get::<_, Option<String>>("track_id")? {
            Some(track_id) => {
                plays.tracks.insert(track_id, blur(n));
            }
            None => plays.monthly_listeners = Some(blur(n)),
        }
    }
    Ok(plays)
}

const HISTORY_SQL: &str = concat!(
    "WITH ev AS MATERIALIZED (SELECT l.idempotency_key, l.track_id, l.recorded_at \
     FROM public.stream_play_ledger l WHERE l.user_id = $1 \
     AND l.recorded_at >= $2 AND l.recorded_at < $3 \
     AND l.track_id ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$' AND ",
    played!(),
    " ORDER BY l.recorded_at DESC, l.idempotency_key DESC LIMIT $4) \
     SELECT ev.track_id, t.mbid::text AS mbid, ev.recorded_at FROM ev \
     JOIN public.tracks t ON t.id = ev.track_id::uuid WHERE t.mbid IS NOT NULL \
     AND NOT EXISTS (SELECT 1 FROM public.taste_exclusions x WHERE x.user_id = $1 \
         AND x.kind = 'track' AND x.target_id IN (ev.track_id, t.mbid::text)) \
     AND NOT EXISTS (SELECT 1 FROM public.taste_exclusions x \
         JOIN public.member_playlists p ON p.user_id = x.user_id AND p.id = x.target_id \
         JOIN public.member_playlist_entries e ON e.playlist_id = p.id \
         WHERE x.user_id = $1 AND x.kind = 'playlist' \
         AND e.track_mbid IN (ev.track_id, t.mbid::text)) \
     ORDER BY ev.recorded_at DESC, ev.idempotency_key DESC"
);

pub(crate) async fn history(
    db: &impl PgQuery,
    user_id: &str,
    from: i64,
    until: i64,
) -> Result<Vec<Play>, Error> {
    let cap = crate::daylist_plan::HISTORY_CAP as i64;
    let rows = db
        .query_typed(
            HISTORY_SQL,
            &[
                (&user_id, Type::TEXT),
                (&from, Type::INT8),
                (&until, Type::INT8),
                (&cap, Type::INT8),
            ],
        )
        .await?;
    rows.iter()
        .map(|row| {
            Ok(Play {
                track_id: row.try_get("track_id")?,
                mbid: row.try_get("mbid")?,
                recorded_at: row.try_get("recorded_at")?,
            })
        })
        .collect()
}
