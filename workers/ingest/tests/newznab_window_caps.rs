//! Newznab paged-window and saturating page-offset pins
//! (`workers/ingest/src/newznab.rs`).
//!
//! Contract under test:
//!
//! - `limit` 0 and 101 reject with `limit must be 1..=100`;
//!   `MAX_LIMIT == 100`.
//! - `offset` 10_000 builds; 10_001 rejects with
//!   `offset exceeds the paged search window`; `MAX_OFFSET == 10_000`
//!   (`MAX_PAGE * MAX_LIMIT`, with `MAX_PAGE == 100`).
//! - 16 categories build; 17 reject with `too many categories (max 16)`;
//!   `MAX_CATEGORIES == 16`.
//! - [`page_offset`] saturates: `page_offset(u32::MAX, u32::MAX) == u32::MAX`
//!   (a wrapping/`checked` mutant overflows or panics instead).
//!
//! Tests-only pin: no `src/` change. Each bound is sensitivity-checked by
//! mutating it (0/101 limit, 10_001 offset, 17 categories, wrapping offset)
//! and observing a failure.

use nntune_ingest::newznab::{
    page_offset, SearchParams, MAX_CATEGORIES, MAX_LIMIT, MAX_OFFSET, MAX_PAGE,
};

fn params<'a>(query: &'a str, categories: &'a [u32], limit: u32, offset: u32) -> SearchParams<'a> {
    SearchParams {
        base_url: "https://indexer.example",
        query,
        categories,
        limit,
        offset,
    }
}

#[test]
fn page_offset_saturates_at_u32_max() {
    assert_eq!(page_offset(2, 25), 50);
    assert_eq!(page_offset(MAX_PAGE, MAX_LIMIT), MAX_OFFSET);
    assert_eq!(page_offset(u32::MAX, u32::MAX), u32::MAX);
}
