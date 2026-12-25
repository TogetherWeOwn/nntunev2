//! The record of source starts in Postgres. It needs a database of its own: one that a restore of
//! the app's data leaves alone, so that the starts sent since the restore point stay known.

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
use std::rc::Rc;

use futures_util::lock::Mutex;
use nntune_music_source::record::{Line, Reading, Record, Standing, KEEP_EVERY, UNRECORDED};
use nntune_music_source::{MusicSourceError, StartId};
use tokio_postgres::types::{ToSql, Type};

use crate::postgres::{PgConnect, PgQuery};

const LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(hashtext('source_requests'))";
const LINES_SQL: &str = "SELECT line::text FROM source_requests ORDER BY seq";
/// The last line that keeps what matters of itself and those before it, and the lines after it.
const RECENT_SQL: &str = "SELECT line::text, kept::text FROM source_requests
    WHERE seq >= coalesce((SELECT max(seq) FROM source_requests WHERE kept IS NOT NULL), 0)
    ORDER BY seq";
const APPEND_SQL: &str = "INSERT INTO source_requests (seq, line, kept)
    SELECT coalesce(max(seq), 0) + 1, $1::text::jsonb, $2::text::jsonb FROM source_requests";
/// `seq` starts at 1 and has no gap, so a missing line leaves too few.
const WHOLE_SQL: &str = "SELECT count(*) = coalesce(max(seq), 0) FROM source_requests";
const OPENED_SQL: &str = "SELECT NOT EXISTS (SELECT FROM unnest($1::text[]) AS held (id)
    WHERE NOT EXISTS (SELECT FROM source_requests WHERE line->>'start' = held.id))";

/// The record in the database behind its own binding. `None` starts nothing and closes nothing.
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(super) type WorkerRecord = Option<Rc<PgSourceRecord<crate::postgres::PgClient, fn() -> i64>>>;

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(super) async fn connect(env: &worker::Env) -> WorkerRecord {
    env.hyperdrive(crate::worker_entry::SOURCE_RECORD_BINDING)
        .ok()?;
    let client = crate::worker_entry::connect_source_record(env).await.ok()?;
    let now: fn() -> i64 = || super::runtime_ingest::clock().cast_signed();
    Some(Rc::new(PgSourceRecord::new(client, now)))
}

pub struct PgSourceRecord<C, N> {
    client: Mutex<C>,
    now: N,
}

impl<C: PgConnect, N: Fn() -> i64> PgSourceRecord<C, N> {
    pub fn new(client: C, now: N) -> Self {
        let client = Mutex::new(client);
        Self { client, now }
    }
}

fn saved<T, E>(result: Result<T, E>) -> Result<T, MusicSourceError> {
    result.map_err(|_| UNRECORDED)
}

fn parsed<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, MusicSourceError> {
    saved(serde_json::from_str(text))
}

async fn whole(pg: &impl PgQuery) -> Result<Reading, MusicSourceError> {
    let rows = saved(pg.query_typed(LINES_SQL, &[]).await)?;
    let later = (rows.iter()).map(|row| parsed(saved(row.try_get(0))?));
    Ok(Reading {
        later: later.collect::<Result<_, _>>()?,
        ..Reading::default()
    })
}

/// Reads the whole record only when the last lines cannot say what all of them say.
async fn read(pg: &impl PgQuery) -> Result<(Reading, Standing), MusicSourceError> {
    let rows = saved(pg.query_typed(RECENT_SQL, &[]).await)?;
    let mut recent = Some(Reading::default());
    for row in &rows {
        match saved(row.try_get::<_, Option<&str>>(1))?.map(parsed) {
            // Made by a build that kept something else.
            Some(Err(_)) => recent = None,
            Some(Ok(kept)) => recent = recent.map(|recent| Reading { kept, ..recent }),
            None => {
                let line = parsed(saved(row.try_get(0))?)?;
                if let Some(recent) = &mut recent {
                    recent.later.push(line);
                }
            }
        }
    }
    if let Some((recent, now)) =
        recent.and_then(|recent| recent.standing().map(|now| (recent, now)))
    {
        return Ok((recent, now));
    }
    let all = whole(pg).await?;
    let now = all.standing().ok_or(UNRECORDED)?;
    Ok((all, now))
}

impl<C: PgConnect, N: Fn() -> i64> Record for PgSourceRecord<C, N> {
    fn now(&self) -> i64 {
        (self.now)()
    }

    async fn standing(&self) -> Result<Standing, MusicSourceError> {
        Ok(read(&*self.client.lock().await).await?.1)
    }

    async fn append(
        &self,
        next: impl FnOnce(&Standing) -> Result<Line, MusicSourceError>,
    ) -> Result<Standing, MusicSourceError> {
        let mut client = self.client.lock().await;
        let tx = saved(client.read_committed().await)?;
        saved(tx.query_typed(LOCK_SQL, &[]).await)?;
        let (mut reading, before) = read(&tx).await?;
        let line = next(&before)?;
        let text = saved(serde_json::to_string(&line))?;
        reading.later.push(line.clone());
        let now = match reading.standing() {
            Some(now) => now,
            None => {
                reading = whole(&tx).await?;
                reading.later.push(line);
                reading.standing().ok_or(UNRECORDED)?
            }
        };
        let kept = (reading.later.len() >= KEEP_EVERY).then(|| reading.keep());
        let kept = kept.flatten().map(|kept| serde_json::to_string(&kept));
        let kept = saved(kept.transpose())?;
        let row: [(&(dyn ToSql + Sync), Type); 2] = [(&text, Type::TEXT), (&kept, Type::TEXT)];
        saved(tx.execute_typed(APPEND_SQL, &row).await)?;
        saved(tx.commit().await)?;
        Ok(now)
    }

    async fn is_whole(&self) -> Result<bool, MusicSourceError> {
        let client = self.client.lock().await;
        let row = saved(client.query_typed_one(WHOLE_SQL, &[]).await)?;
        saved(row.try_get(0))
    }

    async fn has_opened(&self, starts: &[StartId]) -> Result<bool, MusicSourceError> {
        let starts: Vec<_> = starts.iter().map(StartId::as_str).collect();
        let client = self.client.lock().await;
        let held: [(&(dyn ToSql + Sync), Type); 1] = [(&starts, Type::TEXT_ARRAY)];
        let row = saved(client.query_typed_one(OPENED_SQL, &held).await)?;
        saved(row.try_get(0))
    }
}
