//! Matching: resolves each planned [`Candidate`] to one MusicBrainz
//! recording through the request matcher in `nntune-music-source`, then
//! re-checks the blocklist against that recording's full artist credit.
//!
//! A valid recording MBID is used as given once the mirror confirms it.
//! Anything else goes through [`match_track`]: an ISRC that names exactly
//! one recording matches, and artist-and-title entries carry no length,
//! so they wait for admin review unless an ISRC settles them. The matcher
//! never guesses. Nothing calls this yet; the feed stays dormant.

use crate::plan::Candidate;
use crate::settings::Settings;
use crate::{is_mbid, FeedError};
use nntune_music_source::{
    match_track, Isrc, MatchBasis, MatchOutcome, MbEvidence, ReviewReason, SourceId, SourceTrack,
};

#[cfg(test)]
mod tests;

/// A mirror recording with every artist on its credit.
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

impl Basis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Mbid => "mbid",
            Self::Isrc => "isrc",
            Self::ArtistTitle => "artist_title",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Resolution {
    Matched {
        recording_mbid: String,
        basis: Basis,
    },
    /// The matched recording credits a blocked artist.
    BlockedArtist,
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

fn review(reason: ReviewReason) -> Resolution {
    Resolution::Review(vec![reason])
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
        None => {
            let track = source_track(candidate);
            let evidence = mirror.evidence(&track).await?;
            match match_track(&track, &evidence) {
                MatchOutcome::RecordingMatch {
                    recording_mbid,
                    basis,
                } => (
                    recording_mbid,
                    match basis {
                        MatchBasis::Isrc => Basis::Isrc,
                        MatchBasis::ArtistTitleLength => Basis::ArtistTitle,
                    },
                ),
                // Needs a barcode, which no chart supplies.
                MatchOutcome::Match { recording_mbid, .. } => (recording_mbid, Basis::Isrc),
                MatchOutcome::NeedsReview { reasons } => return Ok(Resolution::Review(reasons)),
            }
        }
    };
    let Some(credit) = mirror.recording(&mbid).await? else {
        return Ok(review(ReviewReason::NoCandidate));
    };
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
