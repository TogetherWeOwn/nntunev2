//! Shared PostgreSQL cache and outbound admission for the API Worker.

use tokio_postgres::types::Type;

use crate::{
    handlers::StoreError,
    lyrics::{Lookup, Lyrics, Takedown},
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
         SELECT EXISTS (SELECT 1 FROM public.app_settings WHERE key = 'lyrics_enabled' AND value = '1'),
                EXISTS (SELECT 1 FROM public.track_lyrics_takedowns WHERE track_id = $1::text::uuid)
                    OR EXISTS (SELECT 1 FROM public.lrclib_takedowns JOIN cached USING (lrclib_id)),
                (SELECT COALESCE(lyrics::text, 'null') FROM cached WHERE expires_at > clock_timestamp())",
        &[(&id, Type::TEXT), (&key, Type::TEXT)],
    ).await.map_err(|_| StoreError)?;
    if !row.try_get::<_, bool>(0).map_err(|_| StoreError)? {
        return Ok(Some(Lookup::Missing));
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

async fn save(
    tx: &PgTransaction<'_>,
    id: &str,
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
    read(tx, id, key).await?.ok_or(StoreError)
}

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
        "INSERT INTO public.lrclib_takedowns (lrclib_id, track_id)
         SELECT lrclib_id, $1::text::uuid FROM public.track_lyrics
         WHERE track_id = $1::text::uuid AND lrclib_id IS NOT NULL
         UNION SELECT $2::bigint, $1::text::uuid WHERE $2 IS NOT NULL
         ON CONFLICT (lrclib_id) DO NOTHING",
        &[(&id, Type::TEXT), (&takedown.lrclib_id, Type::INT8)],
    )
    .await
    .map_err(|_| StoreError)?;
    tx.execute_typed(
        "UPDATE public.track_lyrics SET lyrics = NULL WHERE lyrics IS NOT NULL AND
         (track_id = $1::text::uuid OR lrclib_id IN
             (SELECT lrclib_id FROM public.lrclib_takedowns WHERE track_id = $1::text::uuid))",
        &[(&id, Type::TEXT)],
    )
    .await
    .map_err(|_| StoreError)?;
    Ok(true)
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

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use crate::postgres::PgConnect;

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
        let tx = client.read_committed().await.unwrap();
        let id = "f1e03f67-1cbf-436a-8825-b9c3d357a911";
        let alias = "f1e03f67-1cbf-436a-8825-b9c3d357a912";
        let late = "f1e03f67-1cbf-436a-8825-b9c3d357a913";
        let actor = "lyrics-fixture-admin";
        let lyrics: Lyrics = serde_json::from_str(
            r#"{"lrclib_id":42,"instrumental":false,"lines":[],"plain":"Synthetic lyric"}"#,
        )
        .unwrap();
        tx.execute_typed(
            "INSERT INTO public.users (id, email, role, created_at)
            VALUES ('lyrics-fixture-admin', 'lyrics-fixture-admin@example.test', 'admin', 1)",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, id, "a").await.unwrap(), Some(Lookup::Missing));
        tx.execute_typed(
            "INSERT INTO public.app_settings (key, value, updated_at) VALUES ('lyrics_enabled', '1', 1)", &[],
        ).await.unwrap();
        assert_eq!(read(&tx, id, "a").await.unwrap(), None);
        for track in [id, alias] {
            assert_eq!(
                save(&tx, track, "a", Some(&lyrics)).await.unwrap(),
                Lookup::Found(lyrics.clone())
            );
        }
        assert_eq!(save(&tx, id, "b", None).await.unwrap(), Lookup::Missing);
        assert_eq!(read(&tx, id, "b").await.unwrap(), Some(Lookup::Missing));
        tx.execute_typed(
            "UPDATE public.track_lyrics SET expires_at = 'epoch' WHERE signature = 'b'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, id, "b").await.unwrap(), None);
        tx.execute_typed(
            "UPDATE public.app_settings SET value = '0' WHERE key = 'lyrics_enabled'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, id, "a").await.unwrap(), Some(Lookup::Missing));
        assert_eq!(
            save(&tx, late, "a", Some(&lyrics)).await.unwrap(),
            Lookup::Missing
        );
        tx.execute_typed(
            "UPDATE public.app_settings SET value = '1' WHERE key = 'lyrics_enabled'",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(read(&tx, late, "a").await.unwrap(), None);
        let request = Takedown {
            requesting_org: "Synthetic rights holder".into(),
            requested_at_ms: 10,
            lrclib_id: Some(43),
        };
        assert!(!remove(&tx, id, "unknown", &request).await.unwrap());
        assert!(remove(&tx, id, actor, &request).await.unwrap());
        assert!(remove(&tx, id, actor, &request).await.unwrap());
        assert_eq!(
            save(&tx, late, "a", Some(&lyrics)).await.unwrap(),
            Lookup::Removed
        );
        for track in [id, alias, late] {
            assert_eq!(read(&tx, track, "a").await.unwrap(), Some(Lookup::Removed));
        }
        assert_eq!(read(&tx, id, "other").await.unwrap(), Some(Lookup::Removed));
        let row = tx
            .query_typed_one(
                "SELECT requesting_org, requested_at_ms, actioned_at <= clock_timestamp(),
                    ARRAY(SELECT lrclib_id FROM public.lrclib_takedowns ORDER BY lrclib_id),
                    NOT EXISTS (SELECT 1 FROM public.track_lyrics WHERE lyrics IS NOT NULL)
             FROM public.track_lyrics_takedowns WHERE track_id = $1::text::uuid",
                &[(&id, Type::TEXT)],
            )
            .await
            .unwrap();
        assert_eq!(row.get::<_, String>(0), "Synthetic rights holder");
        assert_eq!(row.get::<_, i64>(1), 10);
        assert!(row.get::<_, bool>(2));
        assert_eq!(row.get::<_, Vec<i64>>(3), [42, 43]);
        assert!(row.get::<_, bool>(4));
        let lease = reserve(&tx).await.unwrap().unwrap();
        assert!(reserve(&tx).await.unwrap().is_none());
        finish(&tx, &lease, 60_000).await.unwrap();
        assert!(reserve(&tx).await.unwrap().is_none());
        tx.rollback().await.unwrap();
    }
}
