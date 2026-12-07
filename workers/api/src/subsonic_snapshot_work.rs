use nntune_subsonic::construction_budget::BudgetExceeded;

use crate::subsonic_dispatch::snapshot_order::{order_work, OrderWork};

#[allow(dead_code)]
pub(super) fn check_order_work(
    artists: usize,
    releases: usize,
    tracks: usize,
    work: OrderWork,
) -> Result<OrderWork, BudgetExceeded> {
    let needed = order_work(artists, releases, tracks, artists).ok_or(BudgetExceeded)?;
    // Byte preflight, output planning and mapping each scan artists for every
    // release. Mapping also scans tracks per release and releases per track.
    let lookups = releases
        .checked_mul(artists)
        .and_then(|n| n.checked_mul(3))
        .and_then(|n| releases.checked_mul(tracks)?.checked_mul(2)?.checked_add(n))
        .ok_or(BudgetExceeded)?;
    let comparisons = work
        .comparisons
        .checked_sub(lookups)
        .ok_or(BudgetExceeded)?;
    if needed.comparisons > comparisons || needed.artist_row_probes > work.artist_row_probes {
        return Err(BudgetExceeded);
    }
    Ok(OrderWork {
        comparisons,
        ..work
    })
}
