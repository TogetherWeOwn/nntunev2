//! Shared PostgreSQL cache and outbound admission for the API Worker.

use tokio_postgres::types::Type;

use crate::{handlers::StoreError, lyrics::*, postgres::PgQuery};

#[derive(Debug, PartialEq)]
pub(crate) enum Cached {
    Removed,
    Fresh(Option<Lyrics>),
    Stale,
}

pub(crate) async fn read(db: &impl PgQuery, id: &str, key: &str) -> Result<Cached, StoreError> {
    let row = db.query_typed_opt(
        "SELECT blocked, CASE WHEN (cache->$2->>'until')::bigint > extract(epoch FROM clock_timestamp())
             THEN (cache->$2->'lyrics')::text END
         FROM public.track_lyrics WHERE track_id = $1::text::uuid",
        &[(&id, Type::TEXT), (&key, Type::TEXT)],
    ).await.map_err(|_| StoreError)?;
    let Some(row) = row else {
        return Ok(Cached::Stale);
    };
    if row.try_get::<_, bool>(0).map_err(|_| StoreError)? {
        return Ok(Cached::Removed);
    }
    match row.try_get::<_, Option<&str>>(1).map_err(|_| StoreError)? {
        Some(json) => serde_json::from_str(json)
            .map(Cached::Fresh)
            .map_err(|_| StoreError),
        None => Ok(Cached::Stale),
    }
}

pub(crate) async fn save(
    db: &impl PgQuery,
    id: &str,
    key: &str,
    lyrics: Option<&Lyrics>,
) -> Result<bool, StoreError> {
    let ttl = if lyrics.is_some() { HIT_TTL } else { MISS_TTL };
    let json = serde_json::to_string(&lyrics).map_err(|_| StoreError)?;
    // The conflict UPDATE acquires the same row lock as remove(). A takedown
    // committed while a provider call is in flight prevents both fill and serve.
    let row = db.query_typed_opt(
        "INSERT INTO public.track_lyrics AS t (track_id, cache)
         VALUES ($1::text::uuid, jsonb_build_object($2, jsonb_build_object(
             'until', extract(epoch FROM clock_timestamp())::bigint + $3, 'lyrics', $4::text::jsonb)))
         ON CONFLICT (track_id) DO UPDATE SET cache = excluded.cache || COALESCE((
             SELECT jsonb_object_agg(old.key, old.value) FROM (
                 SELECT key, value FROM jsonb_each(t.cache)
                 WHERE key <> $2 AND (value->>'until')::bigint > extract(epoch FROM clock_timestamp())
                 ORDER BY (value->>'until')::bigint DESC, key LIMIT 7
             ) AS old
         ), '{}'::jsonb)
         WHERE NOT t.blocked RETURNING track_id::text",
        &[(&id, Type::TEXT), (&key, Type::TEXT), (&ttl, Type::INT8), (&json, Type::TEXT)],
    ).await.map_err(|_| StoreError)?;
    Ok(row.is_some())
}

pub(crate) async fn remove(db: &impl PgQuery, id: &str, actor: &str) -> Result<bool, StoreError> {
    // Recheck the actor on the write statement as well as at HTTP admission.
    Ok(db.query_typed_opt(
        "INSERT INTO public.track_lyrics (track_id, blocked)
         SELECT $1::text::uuid, true FROM public.users WHERE id = $2 AND role = 'admin' AND deleting_at IS NULL
         ON CONFLICT (track_id) DO UPDATE SET blocked = true, cache = '{}' RETURNING track_id::text",
        &[(&id, Type::TEXT), (&actor, Type::TEXT)],
    ).await.map_err(|_| StoreError)?.is_some())
}

#[cfg(any(test, target_arch = "wasm32"))]
async fn reserve(db: &impl PgQuery) -> Result<Option<String>, StoreError> {
    let row = db.query_typed_opt(
        "UPDATE public.lrclib_pacing SET available_at = clock_timestamp() + interval '6 seconds'
         WHERE singleton AND available_at <= clock_timestamp() RETURNING available_at::text",
        &[],
    ).await.map_err(|_| StoreError)?;
    row.map(|row| row.try_get(0).map_err(|_| StoreError))
        .transpose()
}

#[cfg(any(test, target_arch = "wasm32"))]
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
    db: &impl PgQuery,
    id: &str,
    key: &str,
    signature: &Signature<'_>,
) -> Result<Cached, StoreError> {
    use crate::worker_entry::with_deadline;
    let Some(lease) = with_deadline(reserve(db), 1000, StoreError).await? else {
        // A concurrent request may have just populated the cache.
        return with_deadline(read(db, id, key), 1000, StoreError).await;
    };
    let current = with_deadline(read(db, id, key), 1000, StoreError).await;
    if !matches!(current, Ok(Cached::Stale)) {
        with_deadline(finish(db, &lease, 0), 1000, StoreError).await?;
        return current;
    }
    let result = with_deadline(lookup(signature), 3750, Backoff(5000)).await;
    let delay = result.as_ref().map_or_else(|backoff| backoff.0, |_| 750);
    // Publish the cache entry before letting another miss contact LRCLIB.
    let saved = match result {
        Ok(lyrics) => with_deadline(save(db, id, key, lyrics.as_ref()), 1000, StoreError)
            .await
            .map(|stored| {
                if stored {
                    Cached::Fresh(lyrics)
                } else {
                    Cached::Removed
                }
            }),
        Err(_) => Err(StoreError),
    };
    with_deadline(finish(db, &lease, delay), 1000, StoreError).await?;
    saved
}

#[cfg(target_arch = "wasm32")]
#[derive(Debug)]
struct Backoff(i64);

#[cfg(target_arch = "wasm32")]
async fn lookup(signature: &Signature<'_>) -> Result<Option<Lyrics>, Backoff> {
    if let Some(lyrics) = fetch(signature, false).await? {
        return Ok(Some(lyrics));
    }
    worker::Delay::from(std::time::Duration::from_millis(750)).await;
    fetch(signature, true).await
}

#[cfg(target_arch = "wasm32")]
async fn fetch(signature: &Signature<'_>, search: bool) -> Result<Option<Lyrics>, Backoff> {
    use crate::music_source_runtime::WorkerTransport;
    use nntune_music_source::{
        client::MAX_RESPONSE_BYTES,
        transport::{HttpRequest, Method},
        HttpTransport,
    };

    let failed = || Backoff(5000);
    let request = HttpRequest {
        method: Method::Get,
        url: signature.url(search).into(),
        headers: vec![
            ("User-Agent".into(), USER_AGENT.into()),
            ("Accept".into(), "application/json".into()),
        ],
        body: None,
    };
    let response = WorkerTransport
        .send(request, 1500)
        .await
        .map_err(|_| failed())?;
    match response.status {
        200 if response.body.len() <= MAX_RESPONSE_BYTES => signature
            .decode(search, &response.body)
            .map_err(|_| failed()),
        404 if !search => Ok(None),
        429 | 503 => {
            let delay = response
                .header("Retry-After")
                .and_then(|value| value.trim().parse::<i64>().ok())
                .filter(|seconds| *seconds > 0)
                .unwrap_or(60);
            let jitter = worker::js_sys::Math::random() * 3000.0;
            Err(Backoff(delay.min(31_536_000) * 1000 + jitter as i64))
        }
        _ => Err(failed()),
    }
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cache_expiry_and_takedown_refuse_late_fill() {
        const DB: &str = "postgresql://postgres:ci-throwaway@localhost:5432/nntune_ci";
        assert!(
            std::env::var("GITHUB_ACTIONS").as_deref() == Ok("true")
                && std::env::var("RUNNER_ENVIRONMENT").as_deref() == Ok("github-hosted")
                && std::env::var("NNTUNE_TEST_DATABASE_URL").as_deref() == Ok(DB)
        );
        let (mut client, connection) = tokio_postgres::connect(DB, tokio_postgres::NoTls)
            .await
            .unwrap();
        tokio::spawn(async move { connection.await.unwrap() });
        let tx = client.transaction().await.unwrap();
        let id = "f1e03f67-1cbf-436a-8825-b9c3d357a911";
        let actor = "lyrics-fixture-admin";
        let lyrics: Lyrics = serde_json::from_value(serde_json::json!({
            "synced": false, "instrumental": false, "lines": [], "plain": "Synthetic lyric"
        }))
        .unwrap();
        tx.batch_execute(
            "INSERT INTO public.users (id, email, role, created_at)
            VALUES ('lyrics-fixture-admin', 'lyrics-fixture-admin@example.test', 'admin', 1)",
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, id, "a").await.unwrap(), Cached::Stale);
        assert!(save(&tx, id, "a", Some(&lyrics)).await.unwrap());
        assert!(save(&tx, id, "b", None).await.unwrap());
        assert_eq!(
            read(&tx, id, "a").await.unwrap(),
            Cached::Fresh(Some(lyrics.clone()))
        );
        assert_eq!(read(&tx, id, "b").await.unwrap(), Cached::Fresh(None));
        tx.execute(
            "UPDATE public.track_lyrics SET cache = jsonb_set(cache, '{b,until}', '1')
            WHERE track_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, id, "b").await.unwrap(), Cached::Stale);
        assert!(!remove(&tx, id, "unknown").await.unwrap());
        assert!(remove(&tx, id, actor).await.unwrap());
        assert!(remove(&tx, id, actor).await.unwrap());
        assert!(!save(&tx, id, "c", Some(&lyrics)).await.unwrap());
        assert_eq!(read(&tx, id, "a").await.unwrap(), Cached::Removed);
        let empty = tx
            .query_one("SELECT cache = '{}'::jsonb FROM public.track_lyrics", &[])
            .await
            .unwrap();
        assert!(empty.get::<_, bool>(0));
        let lease = reserve(&tx).await.unwrap().unwrap();
        assert!(reserve(&tx).await.unwrap().is_none());
        finish(&tx, &lease, 60_000).await.unwrap();
        assert!(reserve(&tx).await.unwrap().is_none());
        tx.rollback().await.unwrap();
    }
}
