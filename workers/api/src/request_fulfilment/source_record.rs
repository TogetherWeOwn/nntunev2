//! The record of source starts in Postgres. It needs a database of its own: one that a restore of
//! the app's data leaves alone, so that the starts sent since the restore point stay known.

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
use std::rc::Rc;

use futures_util::lock::Mutex;
use nntune_music_source::record::{Line, Record, UNRECORDED};
use nntune_music_source::MusicSourceError;
use tokio_postgres::types::Type;

use crate::postgres::{PgConnect, PgQuery};

const LOCK_SQL: &str = "SELECT pg_advisory_xact_lock(hashtext('source_requests'))";
const LINES_SQL: &str = "SELECT line::text FROM source_requests ORDER BY seq";
const APPEND_SQL: &str = "INSERT INTO source_requests (seq, line)
    SELECT coalesce(max(seq), 0) + 1, $1::text::jsonb FROM source_requests";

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

async fn lines(pg: &impl PgQuery) -> Result<Vec<Line>, MusicSourceError> {
    let rows = saved(pg.query_typed(LINES_SQL, &[]).await)?;
    (rows.iter())
        .map(|row| saved(serde_json::from_str(saved(row.try_get(0))?)))
        .collect()
}

impl<C: PgConnect, N: Fn() -> i64> Record for PgSourceRecord<C, N> {
    fn now(&self) -> i64 {
        (self.now)()
    }

    async fn lines(&self) -> Result<Vec<Line>, MusicSourceError> {
        lines(&*self.client.lock().await).await
    }

    async fn append(
        &self,
        next: impl FnOnce(&[Line]) -> Result<Line, MusicSourceError>,
    ) -> Result<Vec<Line>, MusicSourceError> {
        let mut client = self.client.lock().await;
        let tx = saved(client.read_committed().await)?;
        saved(tx.query_typed(LOCK_SQL, &[]).await)?;
        let mut all = lines(&tx).await?;
        let line = next(&all)?;
        let text = saved(serde_json::to_string(&line))?;
        saved(tx.execute_typed(APPEND_SQL, &[(&text, Type::TEXT)]).await)?;
        saved(tx.commit().await)?;
        all.push(line);
        Ok(all)
    }
}
