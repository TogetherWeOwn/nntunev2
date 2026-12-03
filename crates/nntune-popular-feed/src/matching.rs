//! Matching: resolves each planned [`Candidate`] to one MusicBrainz
//! recording through the request matcher in `nntune-music-source`, then
//! re-checks the blocklist against that recording's full artist credit.
//!
//! A mirror-confirmed recording MBID is used as given; otherwise
//! [`match_track`] decides. Charts carry no length, so artist-and-title
//! rows wait for admin review unless an ISRC settles them. Dormant.

use crate::plan::Candidate;
use crate::settings::Settings;
use crate::{is_mbid, FeedError};
use nntune_music_source::{
    match_track, Isrc, MatchBasis, MatchOutcome, MbEvidence, ReviewReason, SourceId, SourceTrack,
};

#[cfg(test)]
mod tests;

/// A recording and every artist MBID on its credit, merged-away IDs too.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Credit {
    /// The canonical MBID, after any merge redirect.
    pub recording_mbid: String,
    pub artist_mbids: Vec<String>,
}

/// MusicBrainz mirror reads, filled in by the wiring slice.
#[allow(async_fn_in_trait)] // Isolate-local I/O.
pub trait Mirror {
    /// The recording and its full artist credit; `None` when the mirror
    /// lacks it.
    async fn recording(&self, mbid: &str) -> Result<Option<Credit>, FeedError>;
    /// Recordings carrying the track's ISRC, and those whose artist and
    /// title match its text.
    async fn evidence(&self, track: &SourceTrack) -> Result<MbEvidence, FeedError>;
}

/// How a candidate reached its recording.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Basis {
    Mbid,
    Isrc,
    ArtistTitle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    Matched {
        recording_mbid: String,
        basis: Basis,
    },
    /// The matched recording credits a blocked artist.
    BlockedArtist,
    /// The chart's recording MBID and its ISRC name different recordings
    /// (merged sightings of two edits); waits for admin review.
    IdConflict,
    /// Waits for admin review; reasons are sorted and unique.
    Review(Vec<ReviewReason>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Resolved {
    pub candidate: Candidate,
    pub resolution: Resolution,
}

/// The matcher's view of a chart entry. Charts give no length, album or
/// barcode; the source ID is a stable local label, never sent anywhere.
fn source_track(c: &Candidate) -> SourceTrack {
    let e = &c.entry;
    SourceTrack {
        source_id: SourceId::parse(&format!("popular-feed.{}", e.position))
            .expect("a prefixed integer is a valid source id"),
        album_source_id: None,
        isrc: e.isrc.as_deref().and_then(|i| Isrc::parse(i).ok()),
        upc: None,
        artist: e.artist.clone(),
        title: e.title.clone(),
        album: None,
        disc_number: None,
        track_number: None,
        duration_ms: None,
    }
}

/// The matcher's recording for the entry's ISRC and text, or its reasons.
async fn by_matcher<M: Mirror>(
    candidate: &Candidate,
    mirror: &M,
) -> Result<Result<(String, Basis), Vec<ReviewReason>>, FeedError> {
    let track = source_track(candidate);
    let evidence = mirror.evidence(&track).await?;
    Ok(match match_track(&track, &evidence) {
        MatchOutcome::RecordingMatch {
            recording_mbid,
            basis: MatchBasis::Isrc,
        } => Ok((recording_mbid, Basis::Isrc)),
        MatchOutcome::RecordingMatch { recording_mbid, .. } => {
            Ok((recording_mbid, Basis::ArtistTitle))
        }
        // Needs a barcode, which no chart supplies.
        MatchOutcome::Match { recording_mbid, .. } => Ok((recording_mbid, Basis::Isrc)),
        MatchOutcome::NeedsReview { reasons } => Err(reasons),
    })
}

/// Resolves one candidate. Mirror failures are returned, not reviewed.
pub async fn resolve<M: Mirror>(
    candidate: &Candidate,
    settings: &Settings,
    mirror: &M,
) -> Result<Resolution, FeedError> {
    let given = candidate
        .entry
        .recording_mbid
        .as_deref()
        .filter(|m| is_mbid(m));
    let (mbid, basis) = match given {
        Some(mbid) => (mbid.to_owned(), Basis::Mbid),
        None => match by_matcher(candidate, mirror).await? {
            Ok(found) => found,
            Err(reasons) => return Ok(Resolution::Review(reasons)),
        },
    };
    let Some(credit) = mirror.recording(&mbid).await? else {
        return Ok(Resolution::Review(vec![ReviewReason::NoCandidate]));
    };
    // A merged candidate may carry an MBID from one chart and an ISRC from
    // another; when the ISRC names a recording, both must agree.
    if basis == Basis::Mbid && source_track(candidate).isrc.is_some() {
        if let Ok((other, _)) = by_matcher(candidate, mirror).await? {
            let other = mirror.recording(&other).await?;
            if other.map(|c| c.recording_mbid) != Some(credit.recording_mbid.clone()) {
                return Ok(Resolution::IdConflict);
            }
        }
    }
    let artists = credit
        .artist_mbids
        .iter()
        .chain(&candidate.entry.artist_mbids);
    if artists
        .map(|a| a.to_ascii_lowercase())
        .any(|a| settings.blocked_artists.contains(&a))
    {
        return Ok(Resolution::BlockedArtist);
    }
    Ok(Resolution::Matched {
        recording_mbid: credit.recording_mbid,
        basis,
    })
}

/// Resolves every planned pick in order. The first mirror failure ends
/// the run so nothing half-matched is enqueued.
pub async fn resolve_all<M: Mirror>(
    picked: Vec<Candidate>,
    settings: &Settings,
    mirror: &M,
) -> Result<Vec<Resolved>, FeedError> {
    let mut out = Vec::with_capacity(picked.len());
    for candidate in picked {
        let resolution = resolve(&candidate, settings, mirror).await?;
        out.push(Resolved {
            candidate,
            resolution,
        });
    }
    Ok(out)
}

/// Matched recording MBIDs in pick order, each once: the enqueue input.
pub fn matched(resolved: &[Resolved]) -> Vec<&str> {
    let mut out: Vec<&str> = Vec::new();
    for r in resolved {
        if let Resolution::Matched { recording_mbid, .. } = &r.resolution {
            if !out.contains(&recording_mbid.as_str()) {
                out.push(recording_mbid);
            }
        }
    }
    out
}
