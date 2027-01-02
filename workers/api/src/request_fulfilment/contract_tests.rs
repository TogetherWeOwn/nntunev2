//! What a `FulfilmentStore` promises about joins and saves. Both stores run it.

use super::fixtures::block_on;
use super::memory::MemoryStore;
use super::*;

const NOW: i64 = 1_796_212_800;

fn queued(id: &str, mbid: &str, origin: Origin) -> FulfilmentJob {
    let mut job = follow_up(TargetKind::Recording, mbid, NOW);
    job.request_id = id.to_owned();
    job.target.mbid = mbid.to_owned();
    (job.origin, job.priority) = (origin, origin.priority());
    job
}

fn fetching(slot_reserved: bool) -> State {
    let candidate = serde_json::json!({"source_id": "s", "artist": "a", "title": "t"});
    serde_json::from_value(serde_json::json!({
        "state": "fetching", "scope": "track", "slot_reserved": slot_reserved,
        "source_job_id": null,
        "chosen": {"candidate": candidate, "release_mbid": null, "recording_mbid": null},
    }))
    .unwrap()
}

pub(super) async fn joins_and_saves(store: &impl FulfilmentStore) {
    let mbid = |n: u8| format!("5c5c5c5c-0000-4000-8000-00000000000{n}");
    let insert =
        async |id: &str, mbid: &str, origin| store.insert(&queued(id, mbid, origin)).await.unwrap();
    let read = async |id: &str| store.get(id).await.unwrap().unwrap();

    // A person joins a feed job under any spelling of the target, and the version stays.
    assert!(insert("sc-auto", &mbid(1), Origin::AutoPopular).await);
    let before_join = read("sc-auto").await;
    assert!(insert("sc-join", &mbid(1).to_uppercase(), Origin::Human).await);
    assert!(!insert("sc-join", &mbid(1), Origin::Human).await);
    assert!(!insert("sc-auto-2", &mbid(1), Origin::AutoPopular).await);
    let joined = read("sc-auto").await;
    let seen = (joined.origin, joined.priority, joined.version);
    assert_eq!(seen, (Origin::Human, 100, 0));
    let serving = store.job_for_request("sc-join").await.unwrap().unwrap();
    assert_eq!(serving.request_id, "sc-auto");

    // A save that read the job before the join keeps what the join raised.
    let mut stale = before_join;
    stale.state = State::Matching;
    assert!(store.save(&stale, 0).await.unwrap());
    assert!(!store.save(&stale, 0).await.unwrap(), "an old version");
    let saved = read("sc-auto").await;
    let seen = (saved.origin, saved.priority, saved.version);
    assert_eq!(seen, (Origin::Human, 100, 1));
    stale.state = fetching(false);
    assert!(!store.save(&stale, 1).await.unwrap(), "a plan for the feed");

    // A join plans a fetch without a source slot again, and leaves one that holds a slot.
    for (id, n, slot_reserved) in [("sc-open", 2, false), ("sc-held", 3, true)] {
        assert!(insert(id, &mbid(n), Origin::AutoPopular).await);
        let mut job = read(id).await;
        job.state = fetching(slot_reserved);
        assert!(store.save(&job, 0).await.unwrap());
        assert!(insert(&format!("{id}-join"), &mbid(n), Origin::Human).await);
        let expected = match slot_reserved {
            true => fetching(true),
            false => State::Matching,
        };
        assert_eq!(read(id).await.state, expected);
    }

    // Neither a join nor a save lowers a priority.
    let mut live = queued("sc-live", &mbid(4), Origin::Human);
    live.priority = LIVE_PRIORITY;
    assert!(store.insert(&live).await.unwrap());
    assert!(insert("sc-live-join", &mbid(4), Origin::Human).await);
    assert_eq!(read("sc-live").await.priority, LIVE_PRIORITY);
    live.priority = 1;
    assert!(store.save(&live, 0).await.unwrap());
    assert_eq!(read("sc-live").await.priority, LIVE_PRIORITY);

    // A finished job takes no more requests: the next one gets its own job.
    live.state = State::Playable;
    assert!(store.save(&live, 1).await.unwrap());
    assert!(insert("sc-next", &mbid(4), Origin::Human).await);
    assert_eq!(read("sc-next").await.version, 0);
}

#[test]
fn the_memory_store_keeps_the_contract() {
    block_on(joins_and_saves(&MemoryStore::default()));
}
