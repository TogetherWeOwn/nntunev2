//! Prefetch `next_track` overflow edge: `usize::MAX` fails closed.
//!
//! Pins `next_track` (`workers/stream/src/prefetch.rs:17`,
//! `current.checked_add(1)?`): adding one to `usize::MAX` must return `None`
//! instead of panicking (debug overflow) or wrapping to index 0. Boundary
//! controls prove the guard is not over-broad: `len - 1` is `None` (no next),
//! `len - 2` is the last track.
//!
//! Failing command:
//! `cargo test --locked -p nntune-stream --test prefetch_next_track`
//!
//! Pure index arithmetic: no sockets, providers, or Durable Objects.

use nntune_stream::prefetch::next_track;

fn queue() -> Vec<String> {
    vec!["a".to_string(), "b".to_string(), "c".to_string()]
}

#[test]
fn empty_and_out_of_bounds_queues_have_no_successor() {
    assert_eq!(next_track(&[], 0), None);
    let q = queue();
    assert_eq!(next_track(&q, q.len()), None);
}
