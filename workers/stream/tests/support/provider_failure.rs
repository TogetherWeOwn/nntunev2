use nntune_stream::pool::{Lane, Pool};

pub fn record<C>(pool: &mut Pool<C>) {
    let lease = pool.try_acquire(Lane::Playback).expect("live connection");
    pool.record_provider_error_for(lease.id);
}
