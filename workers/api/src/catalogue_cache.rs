//! Edge cache for public MusicBrainz mirror reads and the member charts. Keys
//! and values hold catalogue data and chart counts only, never anything about
//! the member who asked. The Cache
//! API is per colo and absent on `workers.dev`, where every read misses.
//! Lifetimes follow `docs/cache-policy.md`.

use super::{build_sha_from_env, Env};
use crate::postgres::PgQuery;
use serde::{de::DeserializeOwned, Serialize};
use std::cell::RefCell;

pub(super) const LOOKUP_TTL_SECS: u32 = 86_400;
pub(super) const SEARCH_TTL_SECS: u32 = 300;
pub(super) const PAGE_TTL_SECS: u32 = 3_600;
/// How long an isolate trusts the mirror checkpoint it last read.
pub(super) const CHECKPOINT_MS: u64 = 60_000;

/// A key names the build and the mirror checkpoint (`None` where it cannot be read), so a
/// release, a rollback or a replayed correction is read fresh rather than from an older answer.
pub(super) fn key(env: Option<&Env>, checkpoint: Option<&str>, path: &str) -> Option<String> {
    Some(key_at(&build_sha_from_env(env?), checkpoint, path))
}

fn key_at(build: &str, checkpoint: Option<&str>, path: &str) -> String {
    let checkpoint = checkpoint.unwrap_or("-");
    format!("https://mirror.cache.invalid/{build}/{checkpoint}/{path}")
}

thread_local! {
    static CHECKPOINT: RefCell<Option<(u64, Option<String>)>> = const { RefCell::new(None) };
}

/// The checkpoint this isolate read less than [`CHECKPOINT_MS`] before `now`.
pub(super) fn checkpoint_seen(now: u64) -> Option<Option<String>> {
    CHECKPOINT.with_borrow(|seen| {
        let (at, checkpoint) = seen.as_ref()?;
        (now.saturating_sub(*at) < CHECKPOINT_MS).then(|| checkpoint.clone())
    })
}

pub(super) fn remember_checkpoint(now: u64, checkpoint: Option<String>) {
    CHECKPOINT.set(Some((now, checkpoint)));
}

/// The replayed sequence, its publish time and the mirror's revision (0121), which moves with
/// every replay write, a title backfill or fill reconcile at an unchanged sequence included.
/// `None` when the mirror has no checkpoint or the API may not read it: keys then name the
/// build alone, as before.
pub(super) async fn read_checkpoint(db: &impl PgQuery) -> Option<String> {
    let sql =
        "SELECT sequence::text || '.' || floor(extract(epoch FROM published_at))::bigint::text \
               || coalesce('.' || (to_jsonb(s) ->> 'revision'), '') \
               FROM public.mb_cc0_refresh_state s WHERE singleton";
    let row = db.query_typed_opt(sql, &[]).await.ok()??;
    row.try_get(0).ok()
}

pub(super) fn segment(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

pub(super) async fn get<T: DeserializeOwned>(key: Option<&str>) -> Option<T> {
    serde_json::from_str(&read_text(key?).await?).ok()
}

// Keep Cache API futures independent of the catalogue page type so all
// readers and writers share the same Wasm code for cache I/O.
async fn read_text(key: &str) -> Option<String> {
    // Bound first: `Cache::default()` itself needs the Workers runtime.
    if cfg!(not(target_arch = "wasm32")) {
        return None;
    }
    let mut hit = worker::Cache::default().get(key, false).await.ok()??;
    hit.text().await.ok()
}

pub(super) async fn put(key: Option<&str>, ttl_secs: u32, value: &impl Serialize) {
    let Some(key) = key else { return };
    if cfg!(not(target_arch = "wasm32")) {
        return;
    }
    if let Ok(response) = worker::Response::from_json(value) {
        put_response(key, ttl_secs, response).await;
    }
}

async fn put_response(key: &str, ttl_secs: u32, mut response: worker::Response) {
    let lifetime = format!("public, max-age={ttl_secs}");
    if response
        .headers_mut()
        .set("cache-control", &lifetime)
        .is_ok()
    {
        let _ = worker::Cache::default().put(key, response).await;
    }
}

pub(super) async fn through<T: Serialize + DeserializeOwned, E>(
    key: Option<&str>,
    ttl_secs: u32,
    load: impl std::future::Future<Output = Result<Option<T>, E>>,
) -> Result<Option<T>, E> {
    if let Some(hit) = get(key).await {
        return Ok(Some(hit));
    }
    let found = load.await?;
    if let Some(value) = &found {
        put(key, ttl_secs, value).await;
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::{checkpoint_seen, key_at, remember_checkpoint, segment, CHECKPOINT_MS};

    #[test]
    fn request_values_never_share_or_truncate_a_key() {
        let values = [
            "GenreArtists { name: \"A B\" }",
            "GenreArtists { name: \"A%20B\" }",
            "GenreArtists { name: \"A+B\" }",
            "GenreArtists { name: \"A#B\" }",
            "GenreArtists { name: \"A?B\" }",
            "GenreArtists { name: \"A/B\" }",
            "GenreArtists { name: \"A\" }",
        ];
        let keys: std::collections::HashSet<_> = values.iter().map(|v| segment(v)).collect();
        assert_eq!(keys.len(), values.len());
        assert!(keys.iter().all(|k| !k.contains(['#', '?', '/', ' '])));
    }

    #[test]
    fn a_release_never_reads_an_older_key() {
        assert_ne!(
            key_at("build-a", Some("7.1"), "search/x"),
            key_at("build-b", Some("7.1"), "search/x")
        );
    }

    #[test]
    fn a_moved_checkpoint_never_reads_an_older_key() {
        let keys = [Some("7.1"), Some("8.2"), Some("7.3"), None].map(|c| key_at("b", c, "p"));
        let distinct: std::collections::HashSet<_> = keys.iter().collect();
        assert_eq!(distinct.len(), keys.len());
    }

    #[test]
    fn a_checkpoint_is_trusted_for_a_minute() {
        assert_eq!(checkpoint_seen(1_000), None);
        remember_checkpoint(1_000, Some("7.1".into()));
        assert_eq!(
            checkpoint_seen(1_000 + CHECKPOINT_MS - 1),
            Some(Some("7.1".into()))
        );
        assert_eq!(checkpoint_seen(1_000 + CHECKPOINT_MS), None);
        remember_checkpoint(90_000, None);
        assert_eq!(checkpoint_seen(90_001), Some(None));
    }
}
