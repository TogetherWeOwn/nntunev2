//! Logical byte accounting for snapshot construction, not an allocator bound.
//!
//! The caller must account for every raw row and every output copy before it
//! constructs them, and discard all partial output on any error.

use nntune_subsonic::construction_budget::{BudgetExceeded, ConstructionBudget};

use crate::catalogue::{ArtistDbRow, ReleaseDbRow, TrackDbRow};

fn optional_len(value: &Option<String>) -> usize {
    value.as_deref().map_or(0, str::len)
}

#[allow(dead_code)]
pub(super) struct SnapshotBytes {
    per_row: usize,
    total_limit: usize,
    total: usize,
    raw_allocations: ConstructionBudget,
}

#[allow(dead_code)]
impl SnapshotBytes {
    pub(super) fn new(per_row: usize, total_limit: usize) -> Self {
        Self {
            per_row,
            total_limit,
            total: 0,
            raw_allocations: ConstructionBudget::new(usize::MAX),
        }
    }

    pub(super) fn artist(&mut self, row: &ArtistDbRow) -> Result<(), BudgetExceeded> {
        self.raw_row(&[
            row.mbid.len(),
            row.name.len(),
            row.sort_name.len(),
            optional_len(&row.artist_type),
            optional_len(&row.country),
        ])
    }

    pub(super) fn release(&mut self, row: &ReleaseDbRow) -> Result<(), BudgetExceeded> {
        self.raw_row(&[
            row.mbid.len(),
            row.title.len(),
            optional_len(&row.release_type),
            optional_len(&row.artist_mbid),
            optional_len(&row.artist_name),
        ])
    }

    pub(super) fn track(&mut self, row: &TrackDbRow) -> Result<(), BudgetExceeded> {
        if row.duration_ms.is_some_and(|duration| duration < 0) {
            return Err(BudgetExceeded);
        }
        self.raw_row(&[
            row.release_mbid.len(),
            row.recording_mbid.len(),
            row.title.len(),
            row.release_title.len(),
            optional_len(&row.artist_mbid),
            optional_len(&row.artist_name),
        ])
    }

    pub(super) fn output_artist(&mut self, row: &ArtistDbRow) -> Result<(), BudgetExceeded> {
        self.row(&[row.mbid.len(), row.name.len()])
    }

    pub(super) fn output_release(
        &mut self,
        row: &ReleaseDbRow,
        sort_len: usize,
    ) -> Result<(), BudgetExceeded> {
        self.row(&[
            row.mbid.len(),
            row.title.len(),
            optional_len(&row.artist_name),
            optional_len(&row.artist_mbid),
            nntune_subsonic::library::NOW.len(),
            sort_len,
        ])
    }

    pub(super) fn output_track(&mut self, row: &TrackDbRow) -> Result<(), BudgetExceeded> {
        self.row(&[
            row.recording_mbid.len(),
            row.title.len(),
            row.release_title.len(),
            optional_len(&row.artist_name),
            row.release_mbid.len(), // cover art
            crate::subsonic_dispatch::FLAC_CONTENT_TYPE.len(),
            crate::subsonic_dispatch::FLAC_SUFFIX.len(),
            nntune_subsonic::library::NOW.len(),
            row.release_mbid.len(), // album ID is a separate copy
            optional_len(&row.artist_mbid),
        ])
    }

    pub(super) fn raw_and_output(
        &mut self,
        artists: &[ArtistDbRow],
        releases: &[ReleaseDbRow],
        tracks: &[TrackDbRow],
    ) -> Result<usize, BudgetExceeded> {
        for artist in artists {
            self.artist(artist)?;
        }
        for release in releases {
            self.release(release)?;
        }
        for track in tracks {
            self.track(track)?;
        }
        self.output(artists, releases, tracks)?;
        Ok(self.raw_allocations.charged())
    }

    fn raw_row(&mut self, fields: &[usize]) -> Result<(), BudgetExceeded> {
        self.row(fields)?;
        for &len in fields {
            super::string(&mut self.raw_allocations, len)?;
        }
        Ok(())
    }

    pub(super) fn output(
        &mut self,
        artists: &[ArtistDbRow],
        releases: &[ReleaseDbRow],
        tracks: &[TrackDbRow],
    ) -> Result<(), BudgetExceeded> {
        for artist in artists {
            self.output_artist(artist)?;
        }
        for release in releases {
            let id = release.artist_mbid.as_deref().unwrap_or("");
            let sort_len = artists
                .iter()
                .rev()
                .find(|artist| artist.mbid == id)
                .map_or_else(
                    || optional_len(&release.artist_name),
                    |artist| artist.sort_name.len(),
                );
            self.output_release(release, sort_len)?;
        }
        for track in tracks {
            self.output_track(track)?;
        }
        Ok(())
    }

    // Each invocation represents one occurrence, including duplicate output.
    // A failed charge leaves the previous total unchanged.
    pub(super) fn row(&mut self, fields: &[usize]) -> Result<(), BudgetExceeded> {
        let bytes = fields
            .iter()
            .try_fold(0usize, |sum, &len| sum.checked_add(len))
            .ok_or(BudgetExceeded)?;
        let total = self.total.checked_add(bytes).ok_or(BudgetExceeded)?;
        if bytes > self.per_row || total > self.total_limit {
            return Err(BudgetExceeded);
        }
        self.total = total;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arithmetic_overflow_fails_without_changing_total() {
        let mut budget = SnapshotBytes::new(usize::MAX, usize::MAX);
        budget.row(&[1]).unwrap();
        assert_eq!(budget.row(&[usize::MAX, 1]), Err(BudgetExceeded));
        assert_eq!(budget.row(&[usize::MAX]), Err(BudgetExceeded));
        assert_eq!(budget.total, 1);
    }
}
