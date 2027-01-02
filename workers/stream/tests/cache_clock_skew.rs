use nntune_stream::cache::{
    blob_key_for_pointer, CacheServe, CacheStatus, ContentCache, CACHE_FRESH_TTL_SECS,
    CACHE_SWR_WINDOW_SECS,
};

const BYTES: &[u8] = b"clock-skew-bytes";

#[test]
fn expiry_discards_the_track_claim_and_keeps_the_shared_blob() {
    let mut cache = ContentCache::new();
    cache.put_track_at("old", BYTES.to_vec(), 1_000);
    let last_stale = 1_000 + CACHE_FRESH_TTL_SECS + CACHE_SWR_WINDOW_SECS;
    cache.put_track_at("other", BYTES.to_vec(), last_stale);
    assert!(cache.try_begin_revalidate("old", last_stale));
    assert!(cache.get_track_at("old", last_stale + 1).is_none());
    assert!(cache.try_begin_revalidate("old", last_stale + 1));
    assert_eq!(cache.get_track("other").as_deref(), Some(BYTES));
    assert_eq!(cache.blob_count(), 1);
}

#[test]
fn pointer_requires_canonical_hash_within_whole_object_cap() {
    let hash = ContentCache::hex_hash(BYTES);
    assert!(blob_key_for_pointer(hash.to_ascii_uppercase().as_bytes()).is_none());
    let mut padded = hash.as_bytes().to_vec();
    padded.resize(256, b' ');
    assert_eq!(blob_key_for_pointer(&padded), Some(format!("audio/{hash}")));
    padded.push(b' ');
    assert!(blob_key_for_pointer(&padded).is_none());
}

#[test]
fn future_stamped_read_clamps_to_fresh_age_zero() {
    let mut cache = ContentCache::new();
    cache.put_track_at("t", BYTES.to_vec(), 2_000);

    let (data, serve) = cache
        .get_track_at("t", 1_000)
        .expect("future-stamped read must serve instead of underflowing");
    assert_eq!(data.as_ref(), BYTES);
    assert_eq!(serve, CacheServe::Fresh { age_secs: 0 });
    assert_eq!(serve.age_secs(), 0);
    assert!(!serve.needs_revalidate());
    assert_eq!(serve.cache_status(), CacheStatus::Hit);
}

#[test]
fn read_at_stored_timestamp_is_fresh_age_zero() {
    let mut cache = ContentCache::new();
    cache.put_track_at("t", BYTES.to_vec(), 2_000);

    let (data, serve) = cache
        .get_track_at("t", 2_000)
        .expect("at-stored read serves fresh");
    assert_eq!(data.as_ref(), BYTES);
    assert_eq!(serve, CacheServe::Fresh { age_secs: 0 });
    assert!(!serve.needs_revalidate());
    assert_eq!(serve.cache_status(), CacheStatus::Hit);
}

#[test]
fn late_or_duplicate_fills_preserve_content_capacity_and_live_claim() {
    let mut cache = ContentCache::with_max_bytes(4);
    cache.put_track_at("t", vec![1, 2], 100);
    cache.put_track_at("peer", vec![3, 4], 99);
    assert!(cache.try_begin_revalidate("t", 401));
    for (time, size) in [(99, 4), (98, 5), (100, 2)] {
        let bytes = vec![0; size];
        let hash = ContentCache::hex_hash(&bytes);
        assert_eq!(cache.put_track_at("t", bytes, time), hash);
        assert_eq!(&*cache.get_track("t").unwrap(), &[1, 2]);
        assert_eq!(&*cache.get_track("peer").unwrap(), &[3, 4]);
        assert!(!cache.try_begin_revalidate("t", 402));
        assert_eq!((cache.total_bytes(), cache.eviction_count()), (4, 0));
    }
    cache.put_track_at("t", vec![5], 403);
    assert_eq!(&*cache.get_track("t").unwrap(), &[5]);
    assert!(cache.try_begin_revalidate("t", 404));
}
