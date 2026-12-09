//! Bounded owned snapshot construction for the dormant production adapter and staging.
//!
//! The caller must independently bound database collection and input storage.
//! Logical byte limits do not bound allocator capacity or other runtime
//! allocations. Charges are cumulative; discard the budget after an error.

use nntune_subsonic::construction_budget::{BudgetExceeded, ConstructionBudget};
use nntune_subsonic::library::{Album, Artist, Song, NOW};

use crate::catalogue::{ArtistDbRow, ReleaseDbRow, TrackDbRow};
use crate::subsonic_dispatch::snapshot_order::OrderWork;
use crate::subsonic_dispatch::{FLAC_CONTENT_TYPE, FLAC_SUFFIX};

#[path = "subsonic_raw_fixture_plan.rs"]
mod raw_fixture_plan;
#[path = "subsonic_snapshot_bytes.rs"]
mod snapshot_bytes;
#[path = "subsonic_snapshot_work.rs"]
mod snapshot_work;

use snapshot_work::check_order_work;

fn vec_of<T>(b: &mut ConstructionBudget, n: usize) -> Result<(), BudgetExceeded> {
    if n == 0 || std::mem::size_of::<T>() == 0 {
        return Ok(());
    }
    b.charge(n, std::mem::size_of::<T>(), std::mem::align_of::<T>())
}

fn string(b: &mut ConstructionBudget, len: usize) -> Result<(), BudgetExceeded> {
    if len == 0 {
        return Ok(());
    }
    b.charge(len, 1, 1)
}

fn opt(b: &mut ConstructionBudget, s: &Option<String>) -> Result<(), BudgetExceeded> {
    string(b, s.as_deref().map_or(0, str::len))
}

/// Charge output vectors and string copies, without allocating or admitting rows.
/// The future constructor must reserve the planned capacities before copying.
pub fn plan_snapshot_output(
    budget: &mut ConstructionBudget,
    artists: &[ArtistDbRow],
    releases: &[ReleaseDbRow],
    tracks: &[TrackDbRow],
) -> Result<(), BudgetExceeded> {
    vec_of::<Artist>(budget, artists.len())?;
    vec_of::<Album>(budget, releases.len())?;
    vec_of::<Song>(budget, tracks.len())?;
    for a in artists {
        string(budget, a.mbid.len())?;
        string(budget, a.name.len())?;
    }
    for r in releases {
        let artist_id = r.artist_mbid.as_deref().unwrap_or("");
        string(budget, r.mbid.len())?;
        string(budget, r.title.len())?;
        opt(budget, &r.artist_name)?;
        string(budget, artist_id.len())?;
        string(budget, NOW.len())?;
        // The existing mapper keeps the last artist with a duplicate ID.
        let sort_len = match artists.iter().rev().find(|a| a.mbid == artist_id) {
            Some(a) => a.sort_name.len(),
            None => r.artist_name.as_deref().map_or(0, str::len),
        };
        string(budget, sort_len)?;
    }
    for t in tracks {
        string(budget, t.recording_mbid.len())?;
        string(budget, t.title.len())?;
        string(budget, t.release_title.len())?;
        opt(budget, &t.artist_name)?;
        string(budget, t.release_mbid.len())?; // cover art
        string(budget, FLAC_CONTENT_TYPE.len())?;
        string(budget, FLAC_SUFFIX.len())?;
        string(budget, NOW.len())?;
        string(budget, t.release_mbid.len())?; // album ID
        opt(budget, &t.artist_mbid)?;
    }
    Ok(())
}

// This receipt owns its rows and exclusively borrows the ledger for their
// entire lifetime. It deliberately has no mutable row access or constructor
// accepting caller-owned vectors. Logical byte limits are not an upper bound
// on allocator capacity.
#[allow(dead_code)]
struct OwnedRawRows<'a> {
    budget: &'a mut ConstructionBudget,
    order_work: OrderWork,
    artists: Vec<ArtistDbRow>,
    releases: Vec<ReleaseDbRow>,
    tracks: Vec<TrackDbRow>,
}

#[allow(dead_code)]
impl<'a> OwnedRawRows<'a> {
    fn try_copy(
        budget: &'a mut ConstructionBudget,
        artists: &[ArtistDbRow],
        releases: &[ReleaseDbRow],
        tracks: &[TrackDbRow],
    ) -> Result<Self, BudgetExceeded> {
        // This legacy path admits only empty rows; nonempty copies require
        // explicit logical limits through try_copy_bounded.
        if !artists.is_empty() || !releases.is_empty() || !tracks.is_empty() {
            return Err(BudgetExceeded);
        }
        Ok(Self {
            budget,
            order_work: OrderWork {
                comparisons: 0,
                artist_row_probes: 0,
            },
            artists: Vec::new(),
            releases: Vec::new(),
            tracks: Vec::new(),
        })
    }

    // Logical limits are checked for every raw and output occurrence before
    // allocating the owned copies. The receipt never admits borrowed storage.
    fn try_copy_bounded(
        budget: &'a mut ConstructionBudget,
        artists: &[ArtistDbRow],
        releases: &[ReleaseDbRow],
        tracks: &[TrackDbRow],
        work: OrderWork,
        per_row: usize,
        total: usize,
    ) -> Result<Self, BudgetExceeded> {
        let order_work = check_order_work(artists.len(), releases.len(), tracks.len(), work)?;
        let mut plan = ConstructionBudget::new(usize::MAX);
        let mut bytes = snapshot_bytes::SnapshotBytes::new(per_row, total);
        plan.charge_payload_bytes(bytes.raw_and_output(artists, releases, tracks)?)?;
        vec_of::<ArtistDbRow>(&mut plan, artists.len())?;
        vec_of::<ReleaseDbRow>(&mut plan, releases.len())?;
        vec_of::<TrackDbRow>(&mut plan, tracks.len())?;
        plan_snapshot_output(&mut plan, artists, releases, tracks)?;
        budget.charge_payload_bytes(plan.charged())?;
        fn copy(value: &str) -> Result<String, BudgetExceeded> {
            let mut result = String::new();
            result
                .try_reserve_exact(value.len())
                .map_err(|_| BudgetExceeded)?;
            result.push_str(value);
            Ok(result)
        }
        fn optional(value: &Option<String>) -> Result<Option<String>, BudgetExceeded> {
            value.as_deref().map(copy).transpose()
        }
        fn vector<T>(len: usize) -> Result<Vec<T>, BudgetExceeded> {
            let mut result = Vec::new();
            result.try_reserve_exact(len).map_err(|_| BudgetExceeded)?;
            Ok(result)
        }
        let mut owned_artists = vector(artists.len())?;
        let mut owned_releases = vector(releases.len())?;
        let mut owned_tracks = vector(tracks.len())?;
        for row in artists {
            owned_artists.push(ArtistDbRow {
                mbid: copy(&row.mbid)?,
                name: copy(&row.name)?,
                sort_name: copy(&row.sort_name)?,
                artist_type: optional(&row.artist_type)?,
                country: optional(&row.country)?,
            });
        }
        for row in releases {
            owned_releases.push(ReleaseDbRow {
                mbid: copy(&row.mbid)?,
                title: copy(&row.title)?,
                release_type: optional(&row.release_type)?,
                year: row.year,
                artist_mbid: optional(&row.artist_mbid)?,
                artist_name: optional(&row.artist_name)?,
            });
        }
        for row in tracks {
            owned_tracks.push(TrackDbRow {
                release_mbid: copy(&row.release_mbid)?,
                recording_mbid: copy(&row.recording_mbid)?,
                title: copy(&row.title)?,
                duration_ms: row.duration_ms,
                medium_no: row.medium_no,
                track_no: row.track_no,
                release_title: copy(&row.release_title)?,
                artist_mbid: optional(&row.artist_mbid)?,
                artist_name: optional(&row.artist_name)?,
            });
        }
        Ok(Self {
            budget,
            order_work,
            artists: owned_artists,
            releases: owned_releases,
            tracks: owned_tracks,
        })
    }

    fn build(self) -> Result<Snapshot, BudgetExceeded> {
        let (artists, releases, tracks) = self.rows();
        map_snapshot(artists, releases, tracks, self.order_work)
    }

    fn rows(&self) -> (&[ArtistDbRow], &[ReleaseDbRow], &[TrackDbRow]) {
        (&self.artists, &self.releases, &self.tracks)
    }
}

pub(crate) type Snapshot = (Vec<Artist>, Vec<Album>, Vec<Song>);

/// Even an empty borrowed slice can have a retained, allocated backing vector.
/// Without a raw-row receipt no input is admitted.
pub fn reject_unproven_rows(
    _artists: &[ArtistDbRow],
    _releases: &[ReleaseDbRow],
    _tracks: &[TrackDbRow],
) -> Result<(), BudgetExceeded> {
    Err(BudgetExceeded)
}

/// Construct only when retained raw allocations have a trustworthy receipt.
/// No such receipt is currently available: all inputs are rejected before
/// any charge or allocation. This entry point is not connected to the mount.
pub fn build_bounded_snapshot(
    budget: &mut ConstructionBudget,
    artists: &[ArtistDbRow],
    releases: &[ReleaseDbRow],
    tracks: &[TrackDbRow],
    work: OrderWork,
) -> Result<Snapshot, BudgetExceeded> {
    reject_unproven_rows(artists, releases, tracks)?;
    construct_snapshot(budget, artists, releases, tracks, work)
}

/// Copy bounded rows into an owned receipt and construct a detached snapshot.
/// The logical byte limits cover the raw copy and each output occurrence.
/// The caller must separately bound the database query and its input storage.
/// This does not bound allocator capacity or mount the adapter. On error,
/// discard the construction budget; successful charges are not rolled back.
pub fn build_owned_bounded_snapshot(
    budget: &mut ConstructionBudget,
    artists: &[ArtistDbRow],
    releases: &[ReleaseDbRow],
    tracks: &[TrackDbRow],
    work: OrderWork,
    per_row: usize,
    total: usize,
) -> Result<Snapshot, BudgetExceeded> {
    OwnedRawRows::try_copy_bounded(budget, artists, releases, tracks, work, per_row, total)?.build()
}

fn construct_snapshot(
    budget: &mut ConstructionBudget,
    artists: &[ArtistDbRow],
    releases: &[ReleaseDbRow],
    tracks: &[TrackDbRow],
    work: OrderWork,
) -> Result<Snapshot, BudgetExceeded> {
    let work = check_order_work(artists.len(), releases.len(), tracks.len(), work)?;
    plan_snapshot_output(budget, artists, releases, tracks)?;
    map_snapshot(artists, releases, tracks, work)
}

fn map_snapshot(
    artists: &[ArtistDbRow],
    releases: &[ReleaseDbRow],
    tracks: &[TrackDbRow],
    work: OrderWork,
) -> Result<Snapshot, BudgetExceeded> {
    use crate::subsonic_dispatch::snapshot_order::order_snapshot;
    let (mut out_artists, mut out_albums, mut out_songs) = map_rows(artists, releases, tracks)?;
    order_snapshot(
        &mut out_artists,
        &mut out_albums,
        &mut out_songs,
        artists,
        work,
    )
    .map_err(|_| BudgetExceeded)?;
    Ok((out_artists, out_albums, out_songs))
}

/// Build rows that a paged read already returned in their final order, so no sort is charged.
/// The raw rows and every output copy count against the same per-row and total byte limits as
/// [`build_owned_bounded_snapshot`]. Callers keep each set to a page: releases are matched to
/// artists and tracks by scanning.
pub fn build_paged_snapshot(
    budget: &mut ConstructionBudget,
    artists: &[ArtistDbRow],
    releases: &[ReleaseDbRow],
    tracks: &[TrackDbRow],
    per_row: usize,
    total: usize,
) -> Result<Snapshot, BudgetExceeded> {
    let mut plan = ConstructionBudget::new(usize::MAX);
    let mut bytes = snapshot_bytes::SnapshotBytes::new(per_row, total);
    plan.charge_payload_bytes(bytes.raw_and_output(artists, releases, tracks)?)?;
    vec_of::<ArtistDbRow>(&mut plan, artists.len())?;
    vec_of::<ReleaseDbRow>(&mut plan, releases.len())?;
    vec_of::<TrackDbRow>(&mut plan, tracks.len())?;
    plan_snapshot_output(&mut plan, artists, releases, tracks)?;
    budget.charge_payload_bytes(plan.charged())?;
    map_rows(artists, releases, tracks)
}

fn map_rows(
    artists: &[ArtistDbRow],
    releases: &[ReleaseDbRow],
    tracks: &[TrackDbRow],
) -> Result<Snapshot, BudgetExceeded> {
    fn copy(s: &str) -> Result<String, BudgetExceeded> {
        let mut out = String::new();
        out.try_reserve_exact(s.len()).map_err(|_| BudgetExceeded)?;
        out.push_str(s);
        Ok(out)
    }
    fn vector<T>(len: usize) -> Result<Vec<T>, BudgetExceeded> {
        let mut out = Vec::new();
        out.try_reserve_exact(len).map_err(|_| BudgetExceeded)?;
        Ok(out)
    }
    let mut out_artists = vector(artists.len())?;
    let mut out_albums = vector(releases.len())?;
    let mut out_songs = vector(tracks.len())?;
    for a in artists {
        out_artists.push(Artist {
            id: copy(&a.mbid)?,
            name: copy(&a.name)?,
        });
    }
    for r in releases {
        let artist_id = r.artist_mbid.as_deref().unwrap_or("");
        let artist = r.artist_name.as_deref().unwrap_or("");
        let sort = artists
            .iter()
            .rev()
            .find(|a| a.mbid == artist_id)
            .map_or(artist, |a| a.sort_name.as_str());
        let mut duration = 0i64;
        for t in tracks.iter().filter(|t| t.release_mbid == r.mbid) {
            duration = duration
                .checked_add(i64::from(t.duration_ms.unwrap_or(0)) / 1000)
                .ok_or(BudgetExceeded)?;
        }
        out_albums.push(Album {
            id: copy(&r.mbid)?,
            name: copy(&r.title)?,
            artist: copy(artist)?,
            artist_id: copy(artist_id)?,
            duration,
            created: copy(NOW)?,
            year: r.year.map(i64::from),
            release_date: None,
            curated_at: None,
            artist_sort_name: copy(sort)?,
        });
    }
    for t in tracks {
        let duration = i64::from(t.duration_ms.unwrap_or(0)) / 1000;
        let year = releases
            .iter()
            .rev()
            .find(|r| r.mbid == t.release_mbid)
            .and_then(|r| r.year)
            .map(i64::from)
            .unwrap_or(0);
        out_songs.push(Song {
            id: copy(&t.recording_mbid)?,
            title: copy(&t.title)?,
            album: copy(&t.release_title)?,
            artist: copy(t.artist_name.as_deref().unwrap_or(""))?,
            track: t.track_no.map(i64::from).unwrap_or(0),
            year,
            genre: String::new(),
            cover_art: copy(&t.release_mbid)?,
            size: duration
                .checked_mul(crate::ledger::STREAM_BYTES_PER_SEC as i64)
                .ok_or(BudgetExceeded)?,
            content_type: copy(FLAC_CONTENT_TYPE)?,
            suffix: copy(FLAC_SUFFIX)?,
            duration,
            disc: t.medium_no.map(i64::from).unwrap_or(1),
            created: copy(NOW)?,
            album_id: copy(&t.release_mbid)?,
            artist_id: copy(t.artist_mbid.as_deref().unwrap_or(""))?,
        });
    }
    Ok((out_artists, out_albums, out_songs))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artist(mbid: &str, name: &str, sort: &str) -> ArtistDbRow {
        ArtistDbRow {
            mbid: mbid.into(),
            name: name.into(),
            sort_name: sort.into(),
            artist_type: None,
            country: None,
        }
    }
    fn release(mbid: &str, artist: Option<(&str, &str)>) -> ReleaseDbRow {
        ReleaseDbRow {
            mbid: mbid.into(),
            title: "T".into(),
            release_type: None,
            year: None,
            artist_mbid: artist.map(|a| a.0.into()),
            artist_name: artist.map(|a| a.1.into()),
        }
    }
    fn track(release: &str) -> TrackDbRow {
        TrackDbRow {
            release_mbid: release.into(),
            recording_mbid: "rec".into(),
            title: "tt".into(),
            duration_ms: None,
            medium_no: None,
            track_no: None,
            release_title: "".into(),
            artist_mbid: None,
            artist_name: None,
        }
    }

    #[test]
    fn owned_copy_rejects_each_unproven_nonempty_input_without_charging() {
        let artists = [artist("", "", "")];
        let releases = [release("", None)];
        let tracks = [track("")];
        let mut budget = ConstructionBudget::new(usize::MAX);
        budget.charge(1, 1, 1).unwrap();
        let prior = budget.charged();
        for (a, r, t) in [
            (artists.as_slice(), &[][..], &[][..]),
            (&[][..], releases.as_slice(), &[][..]),
            (&[][..], &[][..], tracks.as_slice()),
        ] {
            assert!(OwnedRawRows::try_copy(&mut budget, a, r, t).is_err());
            assert_eq!(budget.charged(), prior);
        }
    }

    #[test]
    fn builder_rejects_unproven_rows_before_charging() {
        let work = crate::subsonic_dispatch::snapshot_order::OrderWork {
            comparisons: usize::MAX,
            artist_row_probes: usize::MAX,
        };
        let mut budget = ConstructionBudget::new(usize::MAX);
        assert!(
            build_bounded_snapshot(&mut budget, &[artist("a", "n", "s")], &[], &[], work).is_err()
        );
        assert_eq!(budget.charged(), 0);
        let empty_artists: Vec<ArtistDbRow> = Vec::with_capacity(1);
        let empty_releases: Vec<ReleaseDbRow> = Vec::with_capacity(1);
        let empty_tracks: Vec<TrackDbRow> = Vec::with_capacity(1);
        for (artists, releases, tracks) in [
            (empty_artists.as_slice(), &[][..], &[][..]),
            (&[][..], empty_releases.as_slice(), &[][..]),
            (&[][..], &[][..], empty_tracks.as_slice()),
        ] {
            assert!(build_bounded_snapshot(&mut budget, artists, releases, tracks, work).is_err());
            assert_eq!(budget.charged(), 0);
        }
    }

    const OWNED_WORK: crate::subsonic_dispatch::snapshot_order::OrderWork =
        crate::subsonic_dispatch::snapshot_order::OrderWork {
            comparisons: usize::MAX,
            artist_row_probes: usize::MAX,
        };

    #[test]
    fn owned_snapshot_is_detached_from_input() {
        let mut budget = ConstructionBudget::new(usize::MAX);
        let snapshot = {
            let artists = [artist("a", "n", "s")];
            build_owned_bounded_snapshot(&mut budget, &artists, &[], &[], OWNED_WORK, 3, 5).unwrap()
        };
        assert_eq!(snapshot.0[0].id, "a");
        assert_eq!(snapshot.0[0].name, "n");
    }

    #[test]
    fn owned_snapshot_matches_mapper_with_duplicate_tracks_at_byte_limit() {
        let artists = [artist("a", "N", "sort"), artist("a", "L", "last")];
        let releases = [release("r", Some(("a", "N")))];
        let mut tracks = [track("r"), track("r")];
        tracks[0].artist_mbid = Some("a".into());
        tracks[0].artist_name = Some("N".into());
        // Raw: artists 12, release 4, tracks 8 + 6. Output: artists 4,
        // release 8 + NOW, tracks 9 + 7 plus their fixed strings.
        let fixed = FLAC_CONTENT_TYPE.len() + FLAC_SUFFIX.len() + NOW.len();
        let total = 12 + 4 + 8 + 6 + 4 + 8 + NOW.len() + 9 + 7 + 2 * fixed;
        let build = |budget: &mut ConstructionBudget, limit| {
            build_owned_bounded_snapshot(
                budget, &artists, &releases, &tracks, OWNED_WORK, total, limit,
            )
        };
        let mut budget = ConstructionBudget::new(usize::MAX);
        let actual = build(&mut budget, total).unwrap();
        let expected = crate::subsonic_dispatch::build_snapshot(&artists, &releases, &tracks);
        assert_eq!(format!("{actual:?}"), format!("{expected:?}"));

        let mut short = ConstructionBudget::new(usize::MAX);
        assert!(build(&mut short, total - 1).is_err());
        assert_eq!(short.charged(), 0);
    }
}
