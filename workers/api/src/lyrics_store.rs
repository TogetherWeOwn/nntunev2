//! Shared PostgreSQL cache and outbound admission for the API Worker.

use tokio_postgres::types::Type;

#[cfg(target_arch = "wasm32")]
use crate::postgres::PgConnect;
use crate::{
    handlers::StoreError,
    lyrics::*,
    postgres::{PgQuery, PgTransaction},
};

const HIT_TTL: i64 = 3600;
const MISS_TTL: i64 = 300;

pub(crate) async fn read(
    db: &impl PgQuery,
    id: &str,
    key: &str,
) -> Result<Option<Lookup>, StoreError> {
    let row = db.query_typed_one(
        "WITH cached AS (SELECT lrclib_id, lyrics, expires_at FROM public.track_lyrics
                         WHERE track_id = $1::text::uuid AND signature = $2)
         SELECT COALESCE((SELECT value = '1' FROM public.app_settings WHERE key = 'lyrics_enabled'), true),
                EXISTS (SELECT 1 FROM public.track_lyrics_takedowns WHERE track_id = $1::text::uuid)
                    OR EXISTS (SELECT 1 FROM public.lrclib_takedowns JOIN cached USING (lrclib_id)),
                (SELECT COALESCE(lyrics::text, 'null') FROM cached WHERE expires_at > clock_timestamp())",
        &[(&id, Type::TEXT), (&key, Type::TEXT)],
    ).await.map_err(|_| StoreError)?;
    if !row.try_get::<_, bool>(0).map_err(|_| StoreError)? {
        return Ok(Some(Lookup::Disabled));
    }
    if row.try_get::<_, bool>(1).map_err(|_| StoreError)? {
        return Ok(Some(Lookup::Removed));
    }
    match row.try_get::<_, Option<&str>>(2).map_err(|_| StoreError)? {
        Some(json) => serde_json::from_str(json)
            .map(|lyrics: Option<Lyrics>| Some(lyrics.map_or(Lookup::Missing, Lookup::Found)))
            .map_err(|_| StoreError),
        None => Ok(None),
    }
}

// A lookup never holds this lock while calling LRCLIB. The short cache write
// and removal transactions share it so a late fill cannot restore purged text.
async fn lock_writes(tx: &PgTransaction<'_>) -> Result<(), StoreError> {
    tx.query_typed_one(
        "SELECT singleton FROM public.lrclib_pacing WHERE singleton FOR UPDATE",
        &[],
    )
    .await
    .map_err(|_| StoreError)?;
    Ok(())
}

// The re-read after the pacing lock needs a fresh READ COMMITTED snapshot.
async fn save(
    tx: &PgTransaction<'_>,
    id: &str,
    recording: &str,
    key: &str,
    lyrics: Option<&Lyrics>,
) -> Result<Lookup, StoreError> {
    lock_writes(tx).await?;
    if let Some(current) = read(tx, id, key).await? {
        return Ok(current);
    }
    let ttl = if lyrics.is_some() { HIT_TTL } else { MISS_TTL };
    let record = lyrics.map(|lyrics| lyrics.lrclib_id);
    let json = lyrics
        .map(serde_json::to_string)
        .transpose()
        .map_err(|_| StoreError)?;
    tx.execute_typed(
        "INSERT INTO public.track_lyrics (track_id, signature, lrclib_id, lyrics, expires_at)
         VALUES ($1::text::uuid, $2, $3,
                 CASE WHEN NOT EXISTS (SELECT 1 FROM public.lrclib_takedowns WHERE lrclib_id = $3)
                      THEN $4::text::jsonb END,
                 clock_timestamp() + $5::bigint::double precision * interval '1 second')
         ON CONFLICT (track_id, signature) DO UPDATE SET
             lrclib_id = excluded.lrclib_id, lyrics = excluded.lyrics, expires_at = excluded.expires_at",
        &[(&id, Type::TEXT), (&key, Type::TEXT), (&record, Type::INT8), (&json, Type::TEXT), (&ttl, Type::INT8)],
    ).await.map_err(|_| StoreError)?;
    tx.execute_typed(
        "DELETE FROM public.track_lyrics WHERE track_id = $1::text::uuid AND signature IN (
             SELECT signature FROM public.track_lyrics WHERE track_id = $1::text::uuid
             ORDER BY (signature = $2) DESC, expires_at DESC, signature OFFSET 8)",
        &[(&id, Type::TEXT), (&key, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?;
    // Search keeps the words past the cache's hour, keyed by the recording (the mirror knows
    // it) and carrying the cache id, which can be a library entry that a takedown names. The
    // old words go first: a lookup that finds nothing (withdrawn, instrumental) or only a
    // taken-down record leaves none.
    tx.execute_typed(
        "DELETE FROM public.track_lyrics_index WHERE track_id = $1::text::uuid OR entry_id = $2::text::uuid",
        &[(&recording, Type::TEXT), (&id, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?;
    // The takedown check repeats the `CASE` above: a record taken down by id is never indexed.
    if let Some((record, body)) = lyrics.and_then(|l| Some((l.lrclib_id, l.index_body()?))) {
        tx.execute_typed(
            "INSERT INTO public.track_lyrics_index (track_id, entry_id, lrclib_id, body)
             SELECT $1::text::uuid, $4::text::uuid, $2, $3
             WHERE NOT EXISTS (SELECT 1 FROM public.lrclib_takedowns WHERE lrclib_id = $2)",
            &[
                (&recording, Type::TEXT),
                (&record, Type::INT8),
                (&body, Type::TEXT),
                (&id, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    }
    read(tx, id, key).await?.ok_or(StoreError)
}

// Use READ COMMITTED to include any cache fill that committed while acquiring the lock.
pub(crate) async fn remove(
    tx: &PgTransaction<'_>,
    id: &str,
    actor: &str,
    takedown: &Takedown,
) -> Result<bool, StoreError> {
    lock_writes(tx).await?;
    let actor = tx.query_typed_opt(
        "SELECT 1 FROM public.users WHERE id = $1 AND role = 'admin' AND deleting_at IS NULL FOR SHARE",
        &[(&actor, Type::TEXT)],
    ).await.map_err(|_| StoreError)?;
    if actor.is_none() {
        return Ok(false);
    }
    tx.execute_typed(
        "INSERT INTO public.track_lyrics_takedowns (track_id, requesting_org, requested_at_ms)
         VALUES ($1::text::uuid, $2, $3) ON CONFLICT (track_id) DO NOTHING",
        &[
            (&id, Type::TEXT),
            (&takedown.requesting_org, Type::TEXT),
            (&takedown.requested_at_ms, Type::INT8),
        ],
    )
    .await
    .map_err(|_| StoreError)?;
    tx.execute_typed(
        "WITH affected AS (
             SELECT lrclib_id FROM public.track_lyrics WHERE track_id = $1::text::uuid AND lrclib_id IS NOT NULL
             UNION SELECT lrclib_id FROM public.track_lyrics_index
             WHERE track_id = $1::text::uuid OR entry_id = $1::text::uuid
             UNION SELECT lrclib_id FROM public.lrclib_takedowns WHERE track_id = $1::text::uuid
             UNION SELECT $2::bigint WHERE $2 IS NOT NULL
         ), recorded AS (
             INSERT INTO public.lrclib_takedowns (lrclib_id, track_id)
             SELECT lrclib_id, $1::text::uuid FROM affected ON CONFLICT (lrclib_id) DO NOTHING
         ), unindexed AS (
             DELETE FROM public.track_lyrics_index
             WHERE track_id = $1::text::uuid OR entry_id = $1::text::uuid
                OR lrclib_id IN (SELECT lrclib_id FROM affected)
         )
         UPDATE public.track_lyrics SET lyrics = NULL WHERE lyrics IS NOT NULL AND
             (track_id = $1::text::uuid OR lrclib_id IN (SELECT lrclib_id FROM affected))",
        &[(&id, Type::TEXT), (&takedown.lrclib_id, Type::INT8)],
    )
    .await
    .map_err(|_| StoreError)?;
    Ok(true)
}

// The lease expires after six seconds if its owner cannot publish a completion.
async fn reserve(db: &impl PgQuery) -> Result<Option<String>, StoreError> {
    let row = db.query_typed_opt(
        "UPDATE public.lrclib_pacing SET available_at = clock_timestamp() + interval '6 seconds'
         WHERE singleton AND available_at <= clock_timestamp() RETURNING available_at::text",
        &[],
    ).await.map_err(|_| StoreError)?;
    row.map(|row| row.try_get(0).map_err(|_| StoreError))
        .transpose()
}

async fn finish(db: &impl PgQuery, lease: &str, delay_ms: i64) -> Result<(), StoreError> {
    db.query_typed(
        "UPDATE public.lrclib_pacing SET available_at = CASE WHEN available_at = $1::text::timestamptz
            THEN clock_timestamp() + $2::bigint::double precision * interval '1 millisecond'
            ELSE greatest(available_at, clock_timestamp() + $2::bigint::double precision * interval '1 millisecond') END
         WHERE singleton",
        &[(&lease, Type::TEXT), (&delay_ms, Type::INT8)],
    ).await.map_err(|_| StoreError)?;
    Ok(())
}

#[cfg(target_arch = "wasm32")]
pub(crate) async fn fill(
    db: &mut impl PgConnect,
    id: &str,
    recording: &str,
    key: &str,
    signature: &Signature<'_>,
) -> Result<Lookup, StoreError> {
    let Some(lease) = reserve(db).await? else {
        return read(db, id, key).await?.ok_or(StoreError);
    };
    let current = read(db, id, key).await;
    if !matches!(current, Ok(None)) {
        finish(db, &lease, 0).await?;
        return current?.ok_or(StoreError);
    }
    let lyrics = match lookup(signature).await {
        Ok(lyrics) => lyrics,
        Err(backoff_ms) => {
            finish(db, &lease, backoff_ms).await?;
            return Err(StoreError);
        }
    };
    // Release upstream admission after the cache is visible to other callers.
    let saved = async {
        let tx = db.read_committed().await.map_err(|_| StoreError)?;
        save(&tx, id, recording, key, lyrics.as_ref()).await?;
        tx.commit().await.map_err(|_| StoreError)
    }
    .await;
    finish(db, &lease, 750).await?;
    saved?;
    read(db, id, key).await?.ok_or(StoreError)
}

#[cfg(target_arch = "wasm32")]
async fn lookup(signature: &Signature<'_>) -> Result<Option<Lyrics>, i64> {
    use crate::music_source_runtime::WorkerTransport;
    use nntune_music_source::HttpTransport;

    const FAILURE_BACKOFF_MS: i64 = 5000;
    let mut response = WorkerTransport
        .send(signature.request(false), 1500)
        .await
        .map_err(|_| FAILURE_BACKOFF_MS)?;
    if let (404, Some(wide)) = (response.status, signature.without_album()) {
        if let Ok(retried) = WorkerTransport.send(wide.request(false), 1500).await {
            response = retried;
        }
    }
    match response.status {
        200 if response.body.len() <= nntune_music_source::client::MAX_RESPONSE_BYTES => signature
            .decode(false, &response.body)
            .map_err(|_| FAILURE_BACKOFF_MS),
        404 => Ok(None),
        429 | 503 => {
            let delay = response
                .header("Retry-After")
                .map(str::trim)
                .and_then(|value| {
                    if let Ok(seconds) = value.parse::<u32>() {
                        return Some(f64::from(seconds) * 1000.0);
                    }
                    let date = worker::js_sys::Date::parse(value);
                    date.is_finite().then(|| date - worker::js_sys::Date::now())
                })
                .unwrap_or(60_000.0)
                .clamp(750.0, 31_536_000_000.0);
            let jitter = worker::js_sys::Math::random() * 3000.0;
            Err((delay + jitter) as i64)
        }
        _ => Err(FAILURE_BACKOFF_MS),
    }
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::postgres::PgConnect;
    use std::time::Duration;

    const DB: &str = "postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci";

    async fn connect() -> tokio_postgres::Client {
        let (client, connection) = tokio_postgres::connect(DB, tokio_postgres::NoTls)
            .await
            .unwrap();
        tokio::spawn(async move { connection.await.unwrap() });
        client
    }

    #[tokio::test]
    async fn cache_expiry_and_takedown_refuse_late_fill() {
        assert!(
            std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
                && std::env::var("NNTUNE_TEST_DATABASE_URL").as_deref() == Ok(DB)
        );
        let (mut client, mut writer) = (connect().await, connect().await);
        let writer_pid: i32 = writer
            .query_one("SELECT pg_backend_pid()", &[])
            .await
            .unwrap()
            .get(0);
        let id = "f1e03f67-1cbf-436a-8825-b9c3d357a911";
        let alias = "f1e03f67-1cbf-436a-8825-b9c3d357a912";
        let actor = "lyrics-fixture-admin";
        let lyrics: Lyrics = serde_json::from_str(
            r#"{"lrclib_id":42,"instrumental":false,"lines":[],"plain":"Synthetic lyric"}"#,
        )
        .unwrap();
        assert_eq!(read(&client, id, "a").await.unwrap(), None);
        client.batch_execute(
            "INSERT INTO public.users (id, email, role, created_at)
                 VALUES ('lyrics-fixture-admin', 'lyrics-fixture-admin@example.test', 'admin', 1);
             INSERT INTO public.app_settings (key, value, updated_at) VALUES ('lyrics_enabled', '1', 1);",
        ).await.unwrap();
        let tx = client.read_committed().await.unwrap();
        let mut reported = lyrics.clone();
        reported.lrclib_id = 43;
        let hits = [
            (id, "a", &lyrics),
            (alias, "a", &lyrics),
            (alias, "reported", &reported),
        ];
        for (track, key, record) in hits {
            assert_eq!(
                save(&tx, track, track, key, Some(record)).await.unwrap(),
                Lookup::Found(record.clone())
            );
        }
        // The index holds each cached hit's words, and search finds both tracks.
        let query = crate::lyrics_search::LyricsQuery {
            words: vec!["synthetic".into(), "lyric".into()],
            limit: 5,
            playable: false,
        };
        let found = crate::lyrics_search::matches(&tx, &query, None)
            .await
            .unwrap();
        let mut found: Vec<_> = found
            .iter()
            .map(|(track, snippet)| (track.as_str(), snippet.as_str()))
            .collect();
        found.sort();
        assert_eq!(found, [(id, "Synthetic lyric"), (alias, "Synthetic lyric")]);
        assert_eq!(save(&tx, id, id, "b", None).await.unwrap(), Lookup::Missing);
        assert_eq!(read(&tx, id, "b").await.unwrap(), Some(Lookup::Missing));
        tx.commit().await.unwrap();
        client
            .batch_execute(
                "UPDATE public.track_lyrics SET expires_at = 'epoch' WHERE signature = 'b'",
            )
            .await
            .unwrap();
        assert_eq!(read(&client, id, "b").await.unwrap(), None);
        let tx = client.read_committed().await.unwrap();
        tx.execute_typed(
            "UPDATE public.app_settings SET value = '0' WHERE key = 'lyrics_enabled'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, id, "a").await.unwrap(), Some(Lookup::Disabled));
        tx.rollback().await.unwrap();

        let lease = reserve(&client).await.unwrap().unwrap();
        finish(&client, &lease, 60_000).await.unwrap();
        assert!(reserve(&client).await.unwrap().is_none());

        let tx = client.read_committed().await.unwrap();
        let request = Takedown {
            requesting_org: "Synthetic rights holder".into(),
            requested_at_ms: 10,
            lrclib_id: Some(43),
        };
        assert!(!remove(&tx, id, "unknown", &request).await.unwrap());
        // Model text retained by an older purge under another track's provider tombstone.
        let prior = include_str!("../tests/fixtures/lyrics_prior_takedown.sql");
        let seeded = tx.execute_typed(prior, &[]).await.unwrap();
        assert_eq!(seeded, 1, "unauthorized removal changed lyrics state");
        assert!(remove(&tx, id, actor, &request).await.unwrap());
        for track in [id, alias] {
            assert_eq!(read(&tx, track, "a").await.unwrap(), Some(Lookup::Removed));
        }

        // The takedown purged the index rows of the track and of the alias sharing its record.
        let indexed: i64 = tx
            .query_typed_one(
                "SELECT count(*) FROM public.track_lyrics_index WHERE track_id IN ($1::text::uuid, $2::text::uuid)",
                &[(&id, Type::TEXT), (&alias, Type::TEXT)],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(indexed, 0);
        assert!(crate::lyrics_search::matches(&tx, &query, None)
            .await
            .unwrap()
            .is_empty());

        let mut late_lyrics = lyrics;
        late_lyrics.lrclib_id = 44;
        let late_fill = tokio::spawn(async move {
            let tx = writer.read_committed().await.unwrap();
            let result = save(&tx, id, id, "racing", Some(&late_lyrics)).await;
            tx.commit().await.unwrap();
            result
        });
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                let blocked: bool = tx
                    .query_typed_one(
                        "SELECT pg_backend_pid() = ANY(pg_blocking_pids($1))",
                        &[(&writer_pid, Type::INT4)],
                    )
                    .await
                    .unwrap()
                    .get(0);
                if blocked {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("cache fill must wait on the takedown");
        tx.commit().await.unwrap();
        assert_eq!(late_fill.await.unwrap().unwrap(), Lookup::Removed);
        assert!(crate::lyrics_search::matches(&client, &query, None)
            .await
            .unwrap()
            .is_empty());
        let purged: bool = client.query_one(
            "SELECT NOT EXISTS (SELECT FROM public.track_lyrics WHERE track_id IN ($1::text::uuid, $2::text::uuid) AND lyrics IS NOT NULL)",
            &[&id, &alias],
        ).await.unwrap().get(0);
        assert!(purged);
        let cleanup = include_str!("../tests/fixtures/lyrics_store_cleanup.sql");
        client.batch_execute(cleanup).await.unwrap();
    }
}
