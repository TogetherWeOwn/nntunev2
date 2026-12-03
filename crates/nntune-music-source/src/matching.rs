//! MusicBrainz matcher input (mirror evidence) and output types.
//!
//! The caller looks up mirror rows for a [`crate::SourceTrack`] and hands
//! them over as [`MbEvidence`]; the matcher is pure and deterministic and
//! never guesses. Precedence, strongest first:
//!
//! 1. UPC/barcode → one release, then disc + track number, confirmed by
//!    the ISRC on that position's recording → [`MatchOutcome::Match`].
//! 2. ISRC alone → one recording → [`MatchOutcome::RecordingMatch`].
//! 3. Artist + title + length near-exact → one recording →
//!    [`MatchOutcome::RecordingMatch`].
//!
//! Anything ambiguous or contradictory is [`MatchOutcome::NeedsReview`]
//! for the super admin, with every reason found.

/// One recording row from the mirror (`mb_recording` + `mb_recording_isrc`
/// + the artist credit name).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbRecording {
    pub recording_mbid: String,
    pub artist_name: String,
    pub title: String,
    pub length_ms: Option<u32>,
    pub isrcs: Vec<String>,
}

/// One track position on a release (`mb_track` joined to its recording).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbReleaseTrack {
    pub medium_no: u32,
    pub track_no: u32,
    pub recording_mbid: String,
    pub length_ms: Option<u32>,
    pub isrcs: Vec<String>,
}

/// One release with its barcode and full tracklist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbRelease {
    pub release_mbid: String,
    pub barcode: String,
    pub tracks: Vec<MbReleaseTrack>,
}

/// Mirror rows for one source track. Each list may be empty (for example,
/// `releases_for_barcode` stays empty while the mirror has no barcodes).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MbEvidence {
    /// Releases whose barcode equals the source UPC.
    pub releases_for_barcode: Vec<MbRelease>,
    /// Recordings carrying the source ISRC.
    pub recordings_for_isrc: Vec<MbRecording>,
    /// Recordings whose artist and title match the source text.
    pub recordings_for_artist_title: Vec<MbRecording>,
}

/// How a recording-level match was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatchBasis {
    Isrc,
    ArtistTitleLength,
}

impl MatchBasis {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Isrc => "isrc",
            Self::ArtistTitleLength => "artist_title_length",
        }
    }
}

/// Why a track waits for super-admin review. `as_str` codes are stable
/// for storage.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ReviewReason {
    /// No path produced a candidate.
    NoCandidate,
    /// More than one release carries the barcode and the position does
    /// not single one out.
    BarcodeAmbiguous,
    /// The source track has no disc/track number for the barcode path.
    BarcodePositionMissing,
    /// The release has no track at the source disc/track number.
    BarcodePositionNotOnRelease,
    /// The release track's recording does not carry the source ISRC.
    BarcodeIsrcMismatch,
    /// The barcode path had no source ISRC to confirm the position.
    BarcodeIsrcMissing,
    /// The ISRC maps to more than one recording.
    IsrcAmbiguous,
    /// An ISRC-confirmed recording's length disagrees with the source.
    IsrcLengthMismatch,
    /// More than one recording matches artist + title + length.
    ArtistTitleAmbiguous,
    /// Artist + title matched but a length is unknown on either side.
    ArtistTitleLengthUnknown,
    /// An artist + title candidate carries only ISRCs other than the source's.
    ArtistTitleIsrcConflict,
}

impl ReviewReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NoCandidate => "no_candidate",
            Self::BarcodeAmbiguous => "barcode_ambiguous",
            Self::BarcodePositionMissing => "barcode_position_missing",
            Self::BarcodePositionNotOnRelease => "barcode_position_not_on_release",
            Self::BarcodeIsrcMismatch => "barcode_isrc_mismatch",
            Self::BarcodeIsrcMissing => "barcode_isrc_missing",
            Self::IsrcAmbiguous => "isrc_ambiguous",
            Self::IsrcLengthMismatch => "isrc_length_mismatch",
            Self::ArtistTitleAmbiguous => "artist_title_ambiguous",
            Self::ArtistTitleLengthUnknown => "artist_title_length_unknown",
            Self::ArtistTitleIsrcConflict => "artist_title_isrc_conflict",
        }
    }
}

/// The matcher's verdict.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchOutcome {
    /// Release + position + recording, confirmed by ISRC.
    Match {
        release_mbid: String,
        recording_mbid: String,
        medium_no: u32,
        track_no: u32,
    },
    /// Recording only (no confirmed release position).
    RecordingMatch {
        recording_mbid: String,
        basis: MatchBasis,
    },
    /// Not safe to decide automatically; reasons are sorted and unique.
    NeedsReview { reasons: Vec<ReviewReason> },
}
