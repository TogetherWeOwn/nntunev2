//! Edge cache for public MusicBrainz mirror reads and the member charts. Keys
//! and values hold catalogue data and chart counts only, never anything about
//! the member who asked. The Cache
//! API is per colo and absent on `workers.dev`, where every read misses.
//! Lifetimes follow `docs/cache-policy.md`.

use super::{build_sha_from_env, Env};
use serde::{de::DeserializeOwned, Serialize};

pub(super) const LOOKUP_TTL_SECS: u32 = 86_400;
pub(super) const SEARCH_TTL_SECS: u32 = 300;
/// Artist, album and new-release reads: the mirror replays hourly, and a cold
/// read of these costs seconds.
pub(super) const PAGE_TTL_SECS: u32 = 3_600;

/// `None` (native tests) turns the cache off. The build is part of the key,
/// so a release never reads an older shape or ranking.
pub(super) fn key(env: Option<&Env>, path: &str) -> Option<String> {
    let build = build_sha_from_env(env?);
    Some(format!("https://mirror.cache.invalid/{build}/{path}"))
}

/// A miss and a failed read are the same: ask the mirror.
pub(super) async fn get<T: DeserializeOwned>(key: Option<&str>) -> Option<T> {
    // Bound first: `Cache::default()` itself needs the Workers runtime.
    let key = key?;
    let mut hit = worker::Cache::default().get(key, false).await.ok()??;
    hit.json().await.ok()
}

pub(super) async fn put(key: Option<&str>, ttl_secs: u32, value: &impl Serialize) {
    let Some(key) = key else { return };
    let Ok(mut response) = worker::Response::from_json(value) else {
        return;
    };
    let lifetime = format!("public, max-age={ttl_secs}");
    if response
        .headers_mut()
        .set("cache-control", &lifetime)
        .is_ok()
    {
        let _ = worker::Cache::default().put(key, response).await;
    }
}

/// Read through the cache. Only a found value is kept: an unknown id may be
/// loaded later.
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
