//! Shared PostgreSQL cache and outbound admission for the API Worker.

use tokio_postgres::types::Type;

use crate::{handlers::StoreError, lyrics::*, postgres::PgQuery};

const HIT_TTL: i64 = 3600;
const MISS_TTL: i64 = 300;

pub(crate) async fn read(
    db: &impl PgQuery,
    id: &str,
    key: &str,
) -> Result<Option<Lookup>, StoreError> {
    let row = db.query_typed_opt(
        "SELECT blocked, CASE WHEN (cache->$2->>'until')::bigint > extract(epoch FROM clock_timestamp())
             THEN (cache->$2->'lyrics')::text END
         FROM public.track_lyrics WHERE track_id = $1::text::uuid",
        &[(&id, Type::TEXT), (&key, Type::TEXT)],
    ).await.map_err(|_| StoreError)?;
    let Some(row) = row else {
        return Ok(None);
    };
    if row.try_get::<_, bool>(0).map_err(|_| StoreError)? {
        return Ok(Some(Lookup::Removed));
    }
    match row.try_get::<_, Option<&str>>(1).map_err(|_| StoreError)? {
        Some(json) => serde_json::from_str(json)
            .map(|lyrics: Option<Lyrics>| Some(lyrics.map_or(Lookup::Missing, Lookup::Found)))
            .map_err(|_| StoreError),
        None => Ok(None),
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
    Ok(db.query_typed_opt(
        "INSERT INTO public.track_lyrics (track_id, blocked)
         SELECT $1::text::uuid, true FROM public.users WHERE id = $2 AND role = 'admin' AND deleting_at IS NULL
         ON CONFLICT (track_id) DO UPDATE SET blocked = true, cache = '{}' RETURNING track_id::text",
        &[(&id, Type::TEXT), (&actor, Type::TEXT)],
    ).await.map_err(|_| StoreError)?.is_some())
}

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
    db: &impl PgQuery,
    id: &str,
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
    let saved = save(db, id, key, lyrics.as_ref()).await;
    finish(db, &lease, 750).await?;
    Ok(if saved? {
        lyrics.map_or(Lookup::Missing, Lookup::Found)
    } else {
        Lookup::Removed
    })
}

#[cfg(target_arch = "wasm32")]
async fn lookup(signature: &Signature<'_>) -> Result<Option<Lyrics>, i64> {
    if let Some(lyrics) = fetch(signature, false).await? {
        return Ok(Some(lyrics));
    }
    worker::Delay::from(std::time::Duration::from_millis(750)).await;
    fetch(signature, true).await
}

#[cfg(target_arch = "wasm32")]
async fn fetch(signature: &Signature<'_>, search: bool) -> Result<Option<Lyrics>, i64> {
    use crate::music_source_runtime::WorkerTransport;
    use nntune_music_source::{
        transport::{HttpRequest, Method},
        HttpTransport,
    };

    const FAILURE_BACKOFF_MS: i64 = 5000;
    let request = HttpRequest {
        method: Method::Get,
        url: signature.url(search).into(),
        headers: vec![("User-Agent".into(), USER_AGENT.into())],
        body: None,
    };
    let response = WorkerTransport
        .send(request, 1500)
        .await
        .map_err(|_| FAILURE_BACKOFF_MS)?;
    match response.status {
        200 => signature
            .decode(search, &response.body)
            .map_err(|_| FAILURE_BACKOFF_MS),
        404 if !search => Ok(None),
        429 | 503 => {
            let delay = response
                .header("Retry-After")
                .and_then(|value| value.trim().parse::<i64>().ok())
                .filter(|seconds| *seconds > 0)
                .unwrap_or(60);
            let jitter = worker::js_sys::Math::random() * 3000.0;
            Err(delay.min(31_536_000) * 1000 + jitter as i64)
        }
        _ => Err(FAILURE_BACKOFF_MS),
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
        let lyrics =
            serde_json::from_str(r#"{"instrumental":false,"lines":[],"plain":"Synthetic lyric"}"#)
                .unwrap();
        tx.batch_execute(
            "INSERT INTO public.users (id, email, role, created_at)
            VALUES ('lyrics-fixture-admin', 'lyrics-fixture-admin@example.test', 'admin', 1)",
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, id, "a").await.unwrap(), None);
        assert!(save(&tx, id, "a", Some(&lyrics)).await.unwrap());
        assert!(save(&tx, id, "b", None).await.unwrap());
        assert_eq!(
            read(&tx, id, "a").await.unwrap(),
            Some(Lookup::Found(lyrics))
        );
        assert_eq!(read(&tx, id, "b").await.unwrap(), Some(Lookup::Missing));
        tx.execute(
            "UPDATE public.track_lyrics SET cache = jsonb_set(cache, '{b,until}', '1')
            WHERE track_id = $1::text::uuid",
            &[&id],
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, id, "b").await.unwrap(), None);
        assert!(!remove(&tx, id, "unknown").await.unwrap());
        assert!(remove(&tx, id, actor).await.unwrap());
        assert!(remove(&tx, id, actor).await.unwrap());
        assert!(!save(&tx, id, "c", Some(&lyrics)).await.unwrap());
        assert_eq!(read(&tx, id, "a").await.unwrap(), Some(Lookup::Removed));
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
