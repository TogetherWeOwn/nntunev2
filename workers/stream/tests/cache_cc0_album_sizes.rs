use nntune_stream::cache::{ContentCache, MAX_CONTENT_CACHE_BYTES};

const MANIFEST: &str =
    include_str!("../../../fixtures/cc0/holiznacc0-busted-guitar-jazz-66ef0593/manifest.json");

fn sizes() -> Vec<usize> {
    let m: serde_json::Value = serde_json::from_str(MANIFEST).expect("manifest parses");
    let mut t: Vec<(u64, usize)> = m["tracks"]
        .as_array()
        .expect("tracks")
        .iter()
        .map(|t| {
            (
                t["position"].as_u64().expect("track position"),
                t["bytes"].as_u64().expect("track byte length") as usize,
            )
        })
        .collect();
    t.sort();
    t.into_iter().map(|(_, b)| b).collect()
}

fn id(i: usize) -> String {
    format!("cc0-track-{}", i + 1)
}

fn put(cache: &mut ContentCache, sizes: &[usize], i: usize) {
    cache.put_track_at(&id(i), vec![i as u8 + 1; sizes[i]], 100 + i as u64);
}

#[test]
fn manifest_sizes_pin_and_album_exceeds_the_cap() {
    let s = sizes();
    assert_eq!(s, vec![23_512_966, 29_950_043, 32_003_566, 47_631_534]);
    assert_eq!(s.iter().sum::<usize>(), 133_098_109);
    assert!(s.iter().sum::<usize>() > MAX_CONTENT_CACHE_BYTES);
}

#[test]
fn third_track_evicts_only_the_oldest() {
    let s = sizes();
    let mut c = ContentCache::new();
    for i in 0..3 {
        put(&mut c, &s, i);
    }
    assert!(c.get_track(&id(0)).is_none());
    assert!(c.get_track(&id(1)).is_some());
    assert!(c.get_track(&id(2)).is_some());
    assert_eq!(c.total_bytes(), s[1] + s[2]);
    assert!(c.total_bytes() <= MAX_CONTENT_CACHE_BYTES);
}

#[test]
fn whole_album_in_order_leaves_only_the_last_track() {
    let s = sizes();
    let mut c = ContentCache::new();
    for i in 0..4 {
        put(&mut c, &s, i);
    }
    for i in 0..3 {
        assert!(
            c.get_track(&id(i)).is_none(),
            "track {} should be evicted",
            i + 1
        );
    }
    assert!(c.get_track(&id(3)).is_some());
    assert_eq!(c.total_bytes(), s[3]);
}
