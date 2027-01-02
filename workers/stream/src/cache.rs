use std::collections::HashMap;
use std::sync::Arc;

use crate::grant::sha256;

pub const CACHE_FRESH_TTL_SECS: u64 = 300;

pub const CACHE_SWR_WINDOW_SECS: u64 = 3_600;

pub const REVALIDATE_CLAIM_TTL_SECS: u64 = 300;

pub const MAX_CONTENT_CACHE_BYTES: usize = 64 * 1024 * 1024;

const MAX_POINTER_BYTES: usize = 256;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheServe {
    Fresh { age_secs: u64 },
    Stale { age_secs: u64 },
}

impl CacheServe {
    pub fn age_secs(&self) -> u64 {
        match *self {
            CacheServe::Fresh { age_secs } | CacheServe::Stale { age_secs } => age_secs,
        }
    }

    pub fn needs_revalidate(&self) -> bool {
        matches!(*self, CacheServe::Stale { .. })
    }

    pub fn cache_status(&self) -> CacheStatus {
        match *self {
            CacheServe::Fresh { .. } => CacheStatus::Hit,
            CacheServe::Stale { .. } => CacheStatus::Stale,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheStatus {
    Hit,
    Miss,
    Stale,
}

impl CacheStatus {
    pub fn header_value(self) -> &'static str {
        match self {
            CacheStatus::Hit => "HIT",
            CacheStatus::Miss => "MISS",
            CacheStatus::Stale => "STALE",
        }
    }
}

struct BlobEntry {
    data: Arc<[u8]>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct PlayTime(Option<u64>);

impl PlayTime {
    pub(crate) fn at(seconds: u64) -> Self {
        Self(Some(seconds))
    }
}

struct TrackEntry {
    hash: String,
    stored_at_secs: PlayTime,
    last_write_seq: u64,
}

pub struct ContentCache {
    blobs: HashMap<String, BlobEntry>,
    index: HashMap<String, TrackEntry>,
    revalidating: HashMap<String, u64>,
    max_bytes: usize,
    write_seq: u64,
    evictions: u64,
}

impl ContentCache {
    pub fn new() -> Self {
        Self::with_max_bytes(MAX_CONTENT_CACHE_BYTES)
    }

    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self {
            blobs: HashMap::new(),
            index: HashMap::new(),
            revalidating: HashMap::new(),
            max_bytes,
            write_seq: 0,
            evictions: 0,
        }
    }

    pub fn max_bytes(&self) -> usize {
        self.max_bytes
    }

    pub fn total_bytes(&self) -> usize {
        self.blobs.values().map(|b| b.data.len()).sum()
    }

    pub fn eviction_count(&self) -> u64 {
        self.evictions
    }

    #[cfg(test)]
    pub(crate) fn put_track(&mut self, track_id: &str, plaintext: Vec<u8>) -> String {
        self.put(track_id, plaintext, PlayTime(None))
    }

    pub fn put_track_at(&mut self, track_id: &str, plaintext: Vec<u8>, now_secs: u64) -> String {
        self.put(track_id, plaintext, PlayTime::at(now_secs))
    }

    pub(crate) fn put(
        &mut self,
        track_id: &str,
        plaintext: Vec<u8>,
        stored_at_secs: PlayTime,
    ) -> String {
        let hash = Self::hex_hash(&plaintext);
        if self.index.get(track_id).is_some_and(|entry| {
            entry.stored_at_secs.0.is_some() && entry.stored_at_secs >= stored_at_secs
        }) {
            return hash;
        }
        self.revalidating.remove(track_id);
        if plaintext.len() > self.max_bytes {
            if let Some(old) = self.index.remove(track_id) {
                self.remove_blob_if_unreferenced(&old.hash);
            }
            return hash;
        }
        self.blobs.entry(hash.clone()).or_insert_with(|| BlobEntry {
            data: Arc::from(plaintext),
        });
        self.write_seq += 1;
        let old = self.index.insert(
            track_id.to_string(),
            TrackEntry {
                hash: hash.clone(),
                stored_at_secs,
                last_write_seq: self.write_seq,
            },
        );
        if let Some(old) = old {
            if old.hash != hash {
                self.remove_blob_if_unreferenced(&old.hash);
            }
        }
        self.evict_over_cap(track_id);
        hash
    }

    pub fn try_begin_revalidate(&mut self, track_id: &str, now_secs: u64) -> bool {
        match self.revalidating.get(track_id) {
            Some(claimed_at)
                if now_secs.saturating_sub(*claimed_at) < REVALIDATE_CLAIM_TTL_SECS =>
            {
                false
            }
            _ => {
                self.revalidating.insert(track_id.to_string(), now_secs);
                true
            }
        }
    }

    pub fn finish_revalidate(&mut self, track_id: &str, claimed_at_secs: u64) {
        if self.revalidating.get(track_id) == Some(&claimed_at_secs) {
            self.revalidating.remove(track_id);
        }
    }

    pub fn get_track(&self, track_id: &str) -> Option<Arc<[u8]>> {
        self.index
            .get(track_id)
            .and_then(|entry| self.blobs.get(&entry.hash))
            .map(|e| Arc::clone(&e.data))
    }

    pub fn get_track_at(
        &mut self,
        track_id: &str,
        now_secs: u64,
    ) -> Option<(Arc<[u8]>, CacheServe)> {
        let (hash, stored_at_secs) = {
            let track = self.index.get(track_id)?;
            (track.hash.clone(), track.stored_at_secs)
        };
        let data = match self.blobs.get(&hash) {
            Some(blob) => Arc::clone(&blob.data),
            None => {
                self.index.remove(track_id);
                self.revalidating.remove(track_id);
                return None;
            }
        };
        match stored_at_secs.0 {
            None => Some((data, CacheServe::Fresh { age_secs: 0 })),
            Some(stored) => {
                let age = now_secs.saturating_sub(stored);
                if age <= CACHE_FRESH_TTL_SECS {
                    Some((data, CacheServe::Fresh { age_secs: age }))
                } else if age <= CACHE_FRESH_TTL_SECS + CACHE_SWR_WINDOW_SECS {
                    Some((data, CacheServe::Stale { age_secs: age }))
                } else {
                    self.index.remove(track_id);
                    self.revalidating.remove(track_id);
                    self.remove_blob_if_unreferenced(&hash);
                    None
                }
            }
        }
    }

    fn evict_over_cap(&mut self, just_written: &str) {
        let mut total = self.total_bytes();
        while total > self.max_bytes {
            let oldest = self
                .index
                .iter()
                .filter(|(id, _)| id.as_str() != just_written)
                .min_by_key(|(_, entry)| entry.last_write_seq)
                .map(|(id, _)| id.clone());
            let Some(victim) = oldest else {
                break;
            };
            let hash = self
                .index
                .remove(&victim)
                .map(|entry| entry.hash)
                .unwrap_or_default();
            self.revalidating.remove(&victim);
            self.evictions += 1;
            total = total.saturating_sub(self.remove_blob_if_unreferenced(&hash));
        }
    }

    fn remove_blob_if_unreferenced(&mut self, hash: &str) -> usize {
        if self.index.values().any(|t| t.hash == hash) {
            return 0;
        }
        self.blobs.remove(hash).map(|b| b.data.len()).unwrap_or(0)
    }

    pub fn blob_count(&self) -> usize {
        self.blobs.len()
    }

    pub fn hex_hash(data: &[u8]) -> String {
        sha256(data).iter().map(|b| format!("{b:02x}")).collect()
    }
}

impl Default for ContentCache {
    fn default() -> Self {
        Self::new()
    }
}

pub fn blob_key_for_pointer(pointer: &[u8]) -> Option<String> {
    if pointer.len() > MAX_POINTER_BYTES {
        return None;
    }
    let hash = std::str::from_utf8(pointer).ok()?.trim();
    if hash.len() != 64 || !hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    Some(format!("audio/{hash}"))
}

pub const R2_MIN_PART: usize = 5 * 1024 * 1024;

pub struct MultipartUpload {
    flushed: Vec<Vec<u8>>,
    pending: Vec<u8>,
}

impl MultipartUpload {
    pub fn begin(track_id: &str) -> Self {
        let _ = track_id;
        Self {
            flushed: Vec::new(),
            pending: Vec::new(),
        }
    }

    pub fn part(&mut self, data: &[u8]) {
        self.pending.extend_from_slice(data);
        while self.pending.len() >= R2_MIN_PART {
            let rest = self.pending.split_off(R2_MIN_PART);
            self.flushed
                .push(std::mem::replace(&mut self.pending, rest));
        }
    }

    pub fn complete(mut self) -> Vec<u8> {
        let mut full: Vec<u8> = self.flushed.concat();
        full.append(&mut self.pending);
        full
    }

    pub fn bytes_staged(&self) -> u64 {
        (self.flushed.iter().map(Vec::len).sum::<usize>() + self.pending.len()) as u64
    }

    pub fn flushed_part_sizes(&self) -> Vec<usize> {
        self.flushed.iter().map(Vec::len).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pointer_bytes_resolve_to_the_blob_key_only_for_a_sha256_hex_hash() {
        let hash = ContentCache::hex_hash(b"audio-bytes");
        assert_eq!(hash.len(), 64);
        assert_eq!(
            blob_key_for_pointer(hash.as_bytes()),
            Some(format!("audio/{hash}"))
        );
        assert_eq!(
            blob_key_for_pointer(format!("  {hash}\n").as_bytes()),
            Some(format!("audio/{hash}"))
        );
        for bad in [
            &b""[..],
            b"not-a-hash",
            &vec![b'a'; 63][..],
            &vec![b'a'; 65][..],
            &vec![b'g'; 64][..],
            &[0xffu8; 64][..],
        ] {
            assert_eq!(blob_key_for_pointer(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn overwriting_a_track_repoints_it() {
        let mut cache = ContentCache::new();
        cache.put_track("t1", b"v1".to_vec());
        cache.put_track("t1", b"v2-longer".to_vec());
        assert_eq!(cache.get_track("t1").as_deref(), Some(&b"v2-longer"[..]));
    }

    #[test]
    fn stale_entry_serves_data_while_flagging_revalidation() {
        let mut cache = ContentCache::new();
        cache.put_track_at("t1", b"audio-bytes".to_vec(), 1_000);
        let (data, serve) = cache
            .get_track_at("t1", 1_000 + CACHE_FRESH_TTL_SECS + 10)
            .expect("stale entry still serves immediately");
        assert_eq!(data.as_ref(), b"audio-bytes");
        assert_eq!(
            serve,
            CacheServe::Stale {
                age_secs: CACHE_FRESH_TTL_SECS + 10
            }
        );
        assert!(serve.needs_revalidate());
        assert_eq!(serve.cache_status(), CacheStatus::Stale);
    }

    #[test]
    fn expired_entry_is_a_miss() {
        let mut cache = ContentCache::new();
        cache.put_track_at("t1", b"audio-bytes".to_vec(), 1_000);
        assert!(
            cache
                .get_track_at(
                    "t1",
                    1_000 + CACHE_FRESH_TTL_SECS + CACHE_SWR_WINDOW_SECS + 1
                )
                .is_none(),
            "past fresh + SWR the entry must re-fetch upstream"
        );
        assert!(
            cache.get_track_at("missing", 1_000).is_none(),
            "unknown tracks miss too"
        );
    }

    #[test]
    fn swr_boundaries_are_fresh_then_stale_then_miss() {
        let mut cache = ContentCache::new();
        cache.put_track_at("t1", b"v".to_vec(), 1_000);
        assert!(
            matches!(
                cache
                    .get_track_at("t1", 1_000 + CACHE_FRESH_TTL_SECS)
                    .map(|(_, s)| s),
                Some(CacheServe::Fresh { .. })
            ),
            "exactly at the fresh TTL the entry is still fresh"
        );
        assert!(
            matches!(
                cache
                    .get_track_at("t1", 1_000 + CACHE_FRESH_TTL_SECS + CACHE_SWR_WINDOW_SECS)
                    .map(|(_, s)| s),
                Some(CacheServe::Stale { .. })
            ),
            "exactly at the end of the SWR window the entry still serves stale"
        );
    }

    #[test]
    fn shared_blob_survives_expiry_of_one_track() {
        const SHARED: &[u8] = b"shared-audio-bytes";
        let expired = 1_000 + CACHE_FRESH_TTL_SECS + CACHE_SWR_WINDOW_SECS + 1;
        let mut cache = ContentCache::new();
        cache.put_track_at("t1", SHARED.to_vec(), 1_000);
        cache.put_track("t2", SHARED.to_vec());
        assert_eq!(cache.blob_count(), 1, "identical audio is stored once");

        assert!(
            cache.get_track_at("t1", expired).is_none(),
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
            .get_track_at("t2", expired)
            .expect("the untimed peer keeps serving the shared blob");
        assert_eq!(data.as_ref(), SHARED);
        assert_eq!(serve, CacheServe::Fresh { age_secs: 0 });
    }

    #[test]
    fn shared_blob_freshness_is_tracked_per_track() {
        let mut cache = ContentCache::new();
        let t1_hash = cache.put_track_at("t1", b"shared-bytes".to_vec(), 1_000);
        let t2_hash = cache.put_track("t2", b"shared-bytes".to_vec());
        assert_eq!(t1_hash, t2_hash);

        let old = 1_000 + CACHE_FRESH_TTL_SECS + 1;
        assert!(matches!(
            cache.get_track_at("t1", old).map(|(_, serve)| serve),
            Some(CacheServe::Stale { .. })
        ));
        assert_eq!(
            cache.get_track_at("t2", old).map(|(_, serve)| serve),
            Some(CacheServe::Fresh { age_secs: 0 }),
            "a timed write for one track must not make an untimed dedup peer stale"
        );

        cache.put_track_at("t2", b"shared-bytes".to_vec(), old);
        assert_eq!(
            cache
                .get_track_at("t1", old + CACHE_FRESH_TTL_SECS + 1)
                .map(|(_, serve)| serve),
            Some(CacheServe::Stale {
                age_secs: 2 * (CACHE_FRESH_TTL_SECS + 1)
            }),
            "restamping a deduplicated peer must not refresh the other track"
        );
        assert_eq!(
            cache.get_track_at("t2", old).map(|(_, serve)| serve),
            Some(CacheServe::Fresh { age_secs: 0 })
        );
    }

    #[test]
    fn revalidation_is_claimed_once_per_track_until_it_resolves() {
        let mut cache = ContentCache::new();
        cache.put_track_at("t1", b"bytes".to_vec(), 1_000);

        assert!(
            cache.try_begin_revalidate("t1", 1_000),
            "first stale reader claims"
        );
        assert!(
            !cache.try_begin_revalidate("t1", 1_001),
            "concurrent stale readers must not each start a revalidation"
        );
        assert!(
            cache.try_begin_revalidate("t2", 1_000),
            "claims are per track, not global"
        );

        cache.finish_revalidate("t1", 1_000);
        assert!(cache.try_begin_revalidate("t1", 1_002));

        cache.put_track_at("t1", b"bytes".to_vec(), 2_000);
        assert!(cache.try_begin_revalidate("t1", 2_000));
    }

    #[test]
    fn abandoned_revalidation_claim_expires_and_can_be_reclaimed() {
        let mut cache = ContentCache::new();
        assert!(cache.try_begin_revalidate("t1", 1_000));
        assert!(
            !cache.try_begin_revalidate("t1", 1_000 + REVALIDATE_CLAIM_TTL_SECS - 1),
            "an active claim remains owned until its TTL elapses"
        );
        assert!(
            cache.try_begin_revalidate("t1", 1_000 + REVALIDATE_CLAIM_TTL_SECS),
            "an abandoned claim is available at the TTL boundary"
        );
        let reclaimed_at = 1_000 + REVALIDATE_CLAIM_TTL_SECS;
        assert!(
            !cache.try_begin_revalidate("t1", reclaimed_at),
            "the reclaimed claim dedupes subsequent readers"
        );
        cache.finish_revalidate("t1", 1_000);
        assert!(
            !cache.try_begin_revalidate("t1", reclaimed_at),
            "a late failed owner cannot release a newer claim"
        );
        cache.finish_revalidate("t1", reclaimed_at);
        assert!(cache.try_begin_revalidate("t1", reclaimed_at));
    }

    #[test]
    fn sub_5mib_segments_coalesce_into_fixed_r2_parts() {
        let mut up = MultipartUpload::begin("t1");
        let seg = vec![0xABu8; 700 * 1024];
        for _ in 0..16 {
            up.part(&seg);
        }
        assert_eq!(up.flushed_part_sizes(), &[R2_MIN_PART, R2_MIN_PART]);
        assert_eq!(up.bytes_staged(), 16 * seg.len() as u64);
        let full = up.complete();
        assert_eq!(full.len(), 16 * seg.len());
        assert!(full.iter().all(|&b| b == 0xAB));
    }

    #[test]
    fn capacity_eviction_drops_the_victims_revalidation_claim() {
        let mut cache = ContentCache::with_max_bytes(10);
        cache.put_track_at("victim", vec![1u8; 6], 1_000);
        let stale_at = 1_000 + CACHE_FRESH_TTL_SECS + 10;
        assert!(
            cache.try_begin_revalidate("victim", stale_at),
            "stale victim claims its revalidation"
        );
        cache.put_track_at("newcomer", vec![2u8; 6], stale_at);
        assert!(
            cache.get_track("victim").is_none(),
            "victim must be capacity-evicted"
        );
        assert!(
            cache.try_begin_revalidate("victim", stale_at),
            "eviction drops the claim: a re-cached track is reclaimable \
             immediately instead of waiting out the claim TTL"
        );
    }
}
