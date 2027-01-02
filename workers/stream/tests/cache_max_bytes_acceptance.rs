use std::sync::Arc;

use nntune_stream::cache::{ContentCache, CACHE_FRESH_TTL_SECS, MAX_CONTENT_CACHE_BYTES};

fn blob(fill: u8, len: usize) -> Vec<u8> {
    vec![fill; len]
}

#[test]
fn cap_constant_pins_the_named_literal_and_the_default_cache_uses_it() {
    assert_eq!(
        MAX_CONTENT_CACHE_BYTES, 67_108_864,
        "the named cap must stay at the pinned 64 MiB literal"
    );
    assert_eq!(MAX_CONTENT_CACHE_BYTES, 64 * 1024 * 1024);

    let cache = ContentCache::new();
    assert_eq!(
        cache.max_bytes(),
        MAX_CONTENT_CACHE_BYTES,
        "ContentCache::new() must be capped at MAX_CONTENT_CACHE_BYTES"
    );
    assert_eq!(
        ContentCache::default().max_bytes(),
        MAX_CONTENT_CACHE_BYTES,
        "Default must agree with new() on the cap"
    );
    assert_eq!(
        ContentCache::with_max_bytes(100).max_bytes(),
        100,
        "with_max_bytes must configure exactly the cap it was given"
    );

    assert_eq!(cache.total_bytes(), 0, "an empty cache holds zero bytes");
    assert_eq!(cache.blob_count(), 0);
    assert_eq!(
        cache.eviction_count(),
        0,
        "an empty cache has evicted nothing"
    );
}

#[test]
fn byte_accounting_counts_a_shared_blob_once_under_arc_sharing() {
    let mut cache = ContentCache::with_max_bytes(1_000);
    cache.put_track_at("a", blob(0xA1, 100), 1);
    cache.put_track_at("b", blob(0xA1, 100), 2);

    assert_eq!(
        cache.blob_count(),
        1,
        "identical plaintext dedups to one blob"
    );
    assert_eq!(
        cache.total_bytes(),
        100,
        "a blob shared by two tracks counts once, not per track"
    );
    let from_a = cache.get_track("a").expect("track a serves");
    let from_b = cache.get_track("b").expect("track b serves");
    assert!(
        Arc::ptr_eq(&from_a, &from_b),
        "both tracks must serve the one shared Arc, not copies"
    );

    cache.put_track_at("c", blob(0xC3, 50), 3);
    assert_eq!(cache.blob_count(), 2);
    assert_eq!(
        cache.total_bytes(),
        150,
        "a distinct blob adds exactly its own length"
    );
    assert_eq!(cache.eviction_count(), 0, "under the cap nothing evicts");
}

#[test]
fn byte_accounting_stops_counting_a_blob_once_no_track_points_at_it() {
    let mut cache = ContentCache::with_max_bytes(1_000);
    cache.put_track_at("a", blob(0xA1, 100), 1);
    cache.put_track_at("b", blob(0xA1, 100), 2);
    assert_eq!(cache.total_bytes(), 100);

    cache.put_track_at("a", blob(0xB2, 40), 3);
    assert_eq!(
        cache.total_bytes(),
        140,
        "the old blob still counts while track b points at it"
    );
    assert_eq!(cache.blob_count(), 2);

    cache.put_track_at("b", blob(0xB2, 40), 4);
    assert_eq!(
        cache.total_bytes(),
        40,
        "an unreferenced blob must stop counting against the cap"
    );
    assert_eq!(
        cache.blob_count(),
        1,
        "an unreferenced blob must not be retained"
    );
    assert_eq!(cache.eviction_count(), 0, "rewrites are not evictions");
}

#[test]
fn exactly_at_the_cap_evicts_nothing() {
    let mut cache = ContentCache::with_max_bytes(100);
    cache.put_track_at("a", blob(0xA1, 60), 1);
    cache.put_track_at("b", blob(0xB2, 40), 2);

    assert_eq!(
        cache.total_bytes(),
        100,
        "the cache sits exactly at its cap"
    );
    assert_eq!(
        cache.eviction_count(),
        0,
        "at the cap is not over it: nothing evicts"
    );
    assert!(
        cache.get_track("a").is_some(),
        "the older entry must survive an exactly-at-cap insert"
    );
    assert!(cache.get_track("b").is_some());
}

#[test]
fn over_cap_insert_evicts_oldest_first() {
    let mut cache = ContentCache::with_max_bytes(100);
    cache.put_track_at("oldest", blob(0x01, 40), 1);
    cache.put_track_at("middle", blob(0x02, 40), 2);
    cache.put_track_at("newest", blob(0x03, 40), 3);

    assert_eq!(
        cache.total_bytes(),
        80,
        "eviction must bring the cache back under the cap"
    );
    assert_eq!(cache.eviction_count(), 1);
    assert!(
        cache.get_track("oldest").is_none(),
        "the oldest-written entry evicts first"
    );
    assert!(cache.get_track("middle").is_some());
    assert!(
        cache.get_track("newest").is_some(),
        "the just-written entry survives its own insert"
    );

    cache.put_track_at("fourth", blob(0x04, 40), 4);
    assert_eq!(cache.total_bytes(), 80);
    assert_eq!(cache.eviction_count(), 2);
    assert!(
        cache.get_track("middle").is_none(),
        "eviction order stays oldest-first across inserts"
    );
    assert!(cache.get_track("newest").is_some());
    assert!(cache.get_track("fourth").is_some());
}

#[test]
fn oversized_write_leaves_a_miss_and_preserves_other_tracks() {
    let mut cache = ContentCache::with_max_bytes(100);
    let huge = blob(0x09, 101);
    assert_eq!(
        cache.put_track_at("huge", huge.clone(), 1),
        ContentCache::hex_hash(&huge)
    );
    assert!(cache.get_track("huge").is_none());
    assert_eq!(cache.total_bytes(), 0);

    cache.put_track_at("a", blob(0xA1, 40), 2);
    cache.put_track_at("b", blob(0xB2, 40), 3);
    cache.put_track_at("a", huge, 1_000);
    assert!(cache.get_track_at("a", 1_000).is_none());
    assert_eq!(
        cache.get_track("b").as_deref(),
        Some(blob(0xB2, 40).as_slice())
    );
    assert_eq!(cache.total_bytes(), 40);
    assert_eq!(cache.eviction_count(), 0);
}

#[test]
fn shared_blob_eviction_continues_until_the_cache_is_under_the_cap() {
    let mut cache = ContentCache::with_max_bytes(100);
    cache.put_track_at("a", blob(0xA1, 60), 1);
    cache.put_track_at("b", blob(0xA1, 60), 2);
    assert_eq!(cache.total_bytes(), 60);

    cache.put_track_at("c", blob(0xC3, 50), 3);
    assert_eq!(
        cache.total_bytes(),
        50,
        "evicting one sharer frees no bytes; eviction must continue"
    );
    assert_eq!(
        cache.eviction_count(),
        2,
        "both sharers evict before the cache is back under the cap"
    );
    assert!(cache.get_track("a").is_none());
    assert!(cache.get_track("b").is_none());
    assert_eq!(
        cache.get_track("c").as_deref(),
        Some(blob(0xC3, 50).as_slice())
    );
    assert_eq!(cache.blob_count(), 1);
}

#[test]
fn a_rewrite_is_the_newest_write_for_eviction_order() {
    let mut cache = ContentCache::with_max_bytes(100);
    cache.put_track_at("a", blob(0xA1, 40), 1_000);
    cache.put_track_at("b", blob(0xB2, 40), 1_001);
    cache.put_track_at("a", blob(0xA1, 40), 1_002);
    cache.put_track_at("c", blob(0xC3, 40), 1_003);

    assert_eq!(cache.eviction_count(), 1);
    assert!(
        cache.get_track("b").is_none(),
        "after a's rewrite, b is the oldest write and evicts first"
    );
    assert!(
        cache.get_track("a").is_some(),
        "a rewritten entry must not be treated as the oldest"
    );
    assert!(cache.get_track("c").is_some());
}

#[test]
fn revalidate_claims_still_work_for_survivors_after_an_eviction() {
    let mut cache = ContentCache::with_max_bytes(100);
    cache.put_track_at("victim", blob(0x01, 40), 1_000);
    cache.put_track_at("survivor", blob(0x02, 40), 1_000);
    cache.put_track_at("newest", blob(0x03, 40), 1_000);
    assert_eq!(cache.eviction_count(), 1);

    let stale_at = 1_000 + CACHE_FRESH_TTL_SECS + 10;
    assert!(
        cache.try_begin_revalidate("survivor", stale_at),
        "a survivor's first stale reader still claims the revalidation"
    );
    assert!(
        !cache.try_begin_revalidate("survivor", stale_at),
        "the survivor's claim still dedupes concurrent stale readers"
    );
    cache.finish_revalidate("survivor", stale_at);
    assert!(
        cache.try_begin_revalidate("survivor", stale_at),
        "releasing the survivor's claim still re-arms it"
    );
}
