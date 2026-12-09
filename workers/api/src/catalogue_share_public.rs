//! The signed-out edge of `GET /v1/share/{kind}/{mbid}`. No session, cookie or
//! `Authorization` is read. Facts are kept per colo, so a crawler repeating
//! an id costs one mirror read per hour, not one per request.

use super::*;
use crate::catalogue_share::{read, Share, Target};

const TTL_SECS: u32 = 3_600;
const CACHE_CONTROL: &str = "public, max-age=300, s-maxage=3600";

/// A malformed id, an unknown kind or id, and any query string are all the
/// plain 404. A query is refused so one id never fans out into many keys.
pub(super) async fn serve(store: &PgStore, path: &str, has_query: bool) -> handlers::Response {
    let Some(target) = Target::parse(path).filter(|_| !has_query) else {
        return handlers::not_found();
    };
    let key = catalogue_cache::key(store.env.as_ref(), &target.cache_path());
    // Rebuilt from the value, never replayed: a Cache API hit has immutable headers.
    let share = match catalogue_cache::get::<Share>(key.as_deref()).await {
        Some(hit) => hit,
        None => match mirror_read(store, &target).await {
            Ok(Some(found)) => {
                catalogue_cache::put(key.as_deref(), TTL_SECS, &found).await;
                found
            }
            // An unknown id is not kept.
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
        extra_headers: vec![("cache-control".to_owned(), CACHE_CONTROL.to_owned())],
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
