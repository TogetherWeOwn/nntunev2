use super::*;
use crate::catalogue_share::{read, Kind, Share, Target};

const TTL_SECS: u32 = 3_600;
const CACHE_CONTROL: &str = "public, max-age=300, s-maxage=3600";

pub(super) async fn serve(store: &PgStore, path: &str) -> handlers::Response {
    let Some(target) = Target::parse(path) else {
        return handlers::not_found();
    };
    // A refresh can invalidate a position or make an old recording-only link ambiguous.
    let (key, cache_control) = if target.kind == Kind::Track {
        (None, "no-store")
    } else {
        (store.cache_key(&target.cache_path()).await, CACHE_CONTROL)
    };
    // Rebuilt from the value, never replayed: a Cache API hit has immutable headers.
    let share = match catalogue_cache::get::<Share>(key.as_deref()).await {
        Some(hit) => hit,
        None => match mirror_read(store, &target).await {
            Ok(Some(found)) => {
                catalogue_cache::put(key.as_deref(), TTL_SECS, &found).await;
                found
            }
            Ok(None) => return handlers::not_found(),
            Err(_) => return handlers::unavailable(),
        },
    };
    let Ok(body) = serde_json::to_string(&share) else {
        return handlers::unavailable();
    };
    handlers::Response {
        status: 200,
        body,
        set_cookie: None,
        retry_after: None,
        extra_headers: vec![("cache-control".to_owned(), cache_control.to_owned())],
    }
}

async fn mirror_read(store: &PgStore, target: &Target) -> Result<Option<Share>, StoreError> {
    PgStore::bounded(
        async {
            store.require_mirror()?;
            let mirror = store.connect_mirror().await?;
            read(&mirror, target)
                .await
                .map_err(|_| store.statement_failed("api.db.statement_failed.catalogue_share"))
        },
        TOTAL_TIMEOUT_MS,
    )
    .await
}
