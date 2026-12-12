//! Edge cache for public MusicBrainz mirror reads and the member charts. Keys
//! and values hold catalogue data and chart counts only, never anything about
//! the member who asked. The Cache
//! API is per colo and absent on `workers.dev`, where every read misses.
//! Lifetimes follow `docs/cache-policy.md`.

use super::{build_sha_from_env, Env};
use serde::{de::DeserializeOwned, Serialize};

pub(super) const LOOKUP_TTL_SECS: u32 = 86_400;
pub(super) const SEARCH_TTL_SECS: u32 = 300;
pub(super) const PAGE_TTL_SECS: u32 = 3_600;

pub(super) fn key(env: Option<&Env>, path: &str) -> Option<String> {
    Some(key_at(&build_sha_from_env(env?), path))
}

fn key_at(build: &str, path: &str) -> String {
    format!("https://mirror.cache.invalid/{build}/{path}")
}

pub(super) fn segment(raw: &str) -> String {
    url::form_urlencoded::byte_serialize(raw.as_bytes()).collect()
}

pub(super) async fn get<T: DeserializeOwned>(key: Option<&str>) -> Option<T> {
    // Bound first: `Cache::default()` itself needs the Workers runtime.
    let key = key?;
    if cfg!(not(target_arch = "wasm32")) {
        return None;
    }
    let mut hit = worker::Cache::default().get(key, false).await.ok()??;
    hit.json().await.ok()
}

pub(super) async fn put(key: Option<&str>, ttl_secs: u32, value: &impl Serialize) {
    let Some(key) = key else { return };
    if cfg!(not(target_arch = "wasm32")) {
        return;
    }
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
    use super::{key_at, segment};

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
        assert_ne!(key_at("build-a", "search/x"), key_at("build-b", "search/x"));
    }
}
