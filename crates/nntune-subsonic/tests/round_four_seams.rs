//! Required store seams for the round-four fixes.
//!
//! v1 computes `getIndexes.lastModified` from the newest artist touch
//! (falling back to now), so the port needs a store accessor for it. The
//! seeded store keeps the fixed fixture time; a custom store timestamp must
//! propagate to the response.

use nntune_subsonic::library::Library;
use nntune_subsonic::MemStore;

#[test]
fn memstore_keeps_the_fixed_fixture_time_through_the_accessor() {
    assert_eq!(
        MemStore::seeded().artists_last_modified(),
        1_767_225_600_000
    );
}
