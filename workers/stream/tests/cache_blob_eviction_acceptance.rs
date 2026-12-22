use nntune_stream::cache::{CacheServe, ContentCache, CACHE_FRESH_TTL_SECS, CACHE_SWR_WINDOW_SECS};

const V1: &[u8] = b"audio-version-one";
const V2: &[u8] = b"audio-version-two-longer";
const V3: &[u8] = b"audio-version-three";
const SHARED: &[u8] = b"shared-audio-bytes";

fn expired_at(stored_at: u64) -> u64 {
    stored_at + CACHE_FRESH_TTL_SECS + CACHE_SWR_WINDOW_SECS + 1
}

#[test]
fn overwriting_a_track_drops_the_unreferenced_old_blob() {
    let mut cache = ContentCache::new();
    cache.put_track("t1", V1.to_vec());
    assert_eq!(cache.blob_count(), 1);

    cache.put_track("t1", V2.to_vec());
    assert_eq!(cache.get_track("t1").as_deref(), Some(V2));
    assert_eq!(
        cache.blob_count(),
        1,
        "the replaced blob is referenced by no track and must be evicted"
    );

    cache.put_track("t1", V3.to_vec());
    assert_eq!(cache.get_track("t1").as_deref(), Some(V3));
    assert_eq!(
        cache.blob_count(),
        1,
        "repeated overwrites must not accumulate orphaned blobs"
    );
}

#[test]
fn expired_entry_is_pruned_on_access() {
    let mut cache = ContentCache::new();
    cache.put_track_at("t1", V1.to_vec(), 1_000);
    assert_eq!(cache.blob_count(), 1);

    assert!(
        cache.get_track_at("t1", expired_at(1_000)).is_none(),
        "past fresh + SWR the entry must re-fetch upstream"
    );
    assert_eq!(
        cache.blob_count(),
        0,
        "the expired entry's blob is referenced by no track and must be evicted"
    );
    assert!(
        cache.get_track("t1").is_none(),
        "the expired track pointer must be pruned, not left serving untimed"
    );
}

#[test]
fn fresh_and_stale_accesses_do_not_evict() {
    let mut cache = ContentCache::new();
    cache.put_track_at("t1", V1.to_vec(), 1_000);

    let (data, serve) = cache
        .get_track_at("t1", 1_000 + CACHE_FRESH_TTL_SECS)
        .expect("exactly at the fresh TTL the entry is still fresh");
    assert_eq!(data.as_ref(), V1);
    assert!(matches!(serve, CacheServe::Fresh { .. }));
    assert_eq!(cache.blob_count(), 1, "a fresh access must not evict");

    let (data, serve) = cache
        .get_track_at("t1", 1_000 + CACHE_FRESH_TTL_SECS + CACHE_SWR_WINDOW_SECS)
        .expect("exactly at the end of the SWR window the entry still serves stale");
    assert_eq!(data.as_ref(), V1);
    assert!(matches!(serve, CacheServe::Stale { .. }));
    assert_eq!(cache.blob_count(), 1, "a stale access must not evict");
    assert_eq!(cache.get_track("t1").as_deref(), Some(V1));
}

#[test]
fn shared_blob_survives_overwrite_of_one_track() {
    let mut cache = ContentCache::new();
    cache.put_track("t1", SHARED.to_vec());
    cache.put_track("t2", SHARED.to_vec());
    assert_eq!(cache.blob_count(), 1, "identical audio is stored once");

    cache.put_track("t1", V2.to_vec());
    assert_eq!(
        cache.blob_count(),
        2,
        "the shared blob is still referenced by t2 and must survive t1's overwrite"
    );
    assert_eq!(cache.get_track("t1").as_deref(), Some(V2));
    assert_eq!(
        cache.get_track("t2").as_deref(),
        Some(SHARED),
        "t2 must keep serving the shared blob"
    );
}

#[test]
fn shared_blob_survives_expiry_of_one_track() {
    let mut cache = ContentCache::new();
    cache.put_track_at("t1", SHARED.to_vec(), 1_000);
    cache.put_track("t2", SHARED.to_vec());
    assert_eq!(cache.blob_count(), 1, "identical audio is stored once");

    assert!(
        cache.get_track_at("t1", expired_at(1_000)).is_none(),
        "t1 is past fresh + SWR and must miss"
    );
    assert!(
        cache.get_track("t1").is_none(),
        "the expired track pointer must be pruned"
    );
    assert_eq!(
        cache.blob_count(),
        1,
        "the shared blob is still referenced by t2 and must survive t1's expiry"
    );
    let (data, serve) = cache
        .get_track_at("t2", expired_at(1_000))
        .expect("the untimed peer keeps serving the shared blob");
    assert_eq!(data.as_ref(), SHARED);
    assert_eq!(serve, CacheServe::Fresh { age_secs: 0 });
}
