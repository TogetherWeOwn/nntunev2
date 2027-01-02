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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbRelease {
    pub release_mbid: String,
    pub barcode: String,
    pub tracks: Vec<MbReleaseTrack>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MbEvidence {
    /// Releases whose barcode equals the source UPC.
    pub releases_for_barcode: Vec<MbRelease>,
    /// Recordings carrying the source ISRC.
    pub recordings_for_isrc: Vec<MbRecording>,
    /// Recordings whose artist and title match the source text.
    pub recordings_for_artist_title: Vec<MbRecording>,
}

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

/// An ISRC recording may differ from the source by at most this much.
pub const ISRC_LENGTH_TOLERANCE_MS: u32 = 5_000;
/// Artist + title matches must agree on length within this much.
pub const ARTIST_TITLE_LENGTH_TOLERANCE_MS: u32 = 2_000;

use std::collections::BTreeMap;

use crate::Isrc;

enum Step {
    Decided(MatchOutcome),
    Conflict(ReviewReason),
    Inconclusive(Option<ReviewReason>),
}

/// Match one source track against its mirror evidence. Pure and
/// deterministic: duplicate rows are merged and evidence order never
/// changes the result.
pub fn match_track(source: &crate::SourceTrack, evidence: &MbEvidence) -> MatchOutcome {
    let mut reasons = Vec::new();
    let lengths = all_lengths(evidence);
    let steps: [&dyn Fn() -> Step; 3] = [
        &|| barcode_step(source, &evidence.releases_for_barcode, &lengths),
        &|| isrc_step(source, &evidence.recordings_for_isrc, &lengths),
        &|| artist_title_step(source, &evidence.recordings_for_artist_title, &lengths),
    ];
    for step in steps {
        match step() {
            Step::Decided(outcome) => return outcome,
            Step::Conflict(reason) => {
                reasons.push(reason);
                return review(reasons);
            }
            Step::Inconclusive(reason) => reasons.extend(reason),
        }
    }
    if reasons.is_empty() {
        reasons.push(ReviewReason::NoCandidate);
    }
    review(reasons)
}

fn review(mut reasons: Vec<ReviewReason>) -> MatchOutcome {
    reasons.sort();
    reasons.dedup();
    MatchOutcome::NeedsReview { reasons }
}

type Lengths<'a> = BTreeMap<&'a str, Vec<u32>>;

fn all_lengths(evidence: &MbEvidence) -> Lengths<'_> {
    let tracks = evidence.releases_for_barcode.iter().flat_map(|r| &r.tracks);
    let tracks = tracks.map(|t| (t.recording_mbid.as_str(), t.length_ms));
    let rows = evidence
        .recordings_for_isrc
        .iter()
        .chain(&evidence.recordings_for_artist_title);
    let rows = rows.map(|r| (r.recording_mbid.as_str(), r.length_ms));
    let mut map = Lengths::new();
    for (mbid, length) in tracks.chain(rows) {
        map.entry(mbid).or_default().extend(length);
    }
    map
}

#[derive(PartialEq)]
enum Fit {
    Unknown,
    Close,
    Far,
    Mixed,
}

fn fit(lengths: &Lengths, mbid: &str, duration_ms: Option<u32>, tolerance_ms: u32) -> Fit {
    let known = lengths.get(mbid).map_or(&[][..], Vec::as_slice);
    let Some(d) = duration_ms.filter(|_| !known.is_empty()) else {
        return Fit::Unknown;
    };
    match known
        .iter()
        .filter(|l| l.abs_diff(d) > tolerance_ms)
        .count()
    {
        0 => Fit::Close,
        n if n == known.len() => Fit::Far,
        _ => Fit::Mixed,
    }
}

struct Merged<'a> {
    mbid: &'a str,
    isrcs: Vec<Isrc>,
}

fn merge<'a>(rows: impl Iterator<Item = (&'a str, &'a [String])>) -> Vec<Merged<'a>> {
    let mut by_mbid: BTreeMap<&str, Vec<Isrc>> = BTreeMap::new();
    for (mbid, isrcs) in rows {
        let parsed = isrcs.iter().filter_map(|raw| Isrc::parse(raw).ok());
        by_mbid.entry(mbid).or_default().extend(parsed);
    }
    let merged = by_mbid.into_iter().map(|(mbid, mut isrcs)| {
        isrcs.sort();
        isrcs.dedup();
        Merged { mbid, isrcs }
    });
    merged.collect()
}

fn recordings<'a>(rows: impl Iterator<Item = &'a MbRecording>) -> Vec<Merged<'a>> {
    merge(rows.map(|r| (r.recording_mbid.as_str(), r.isrcs.as_slice())))
}

fn barcode_step(source: &crate::SourceTrack, releases: &[MbRelease], lengths: &Lengths) -> Step {
    let Some(upc) = &source.upc else {
        return Step::Inconclusive(None);
    };
    let mut by_release: BTreeMap<&str, Vec<&MbReleaseTrack>> = BTreeMap::new();
    for release in releases.iter().filter(|r| upc.same_product(&r.barcode)) {
        by_release
            .entry(&release.release_mbid)
            .or_default()
            .extend(&release.tracks);
    }
    if by_release.is_empty() {
        return Step::Inconclusive(None);
    }
    let (Some(disc), Some(track)) = (source.disc_number, source.track_number) else {
        return Step::Inconclusive(Some(ReviewReason::BarcodePositionMissing));
    };
    let Some(isrc) = &source.isrc else {
        return Step::Inconclusive(Some(ReviewReason::BarcodeIsrcMissing));
    };
    let (mut confirmed, mut mismatch, mut length_conflict) = (Vec::new(), false, false);
    for (release_mbid, tracks) in by_release {
        let at = tracks
            .into_iter()
            .filter(|t| t.medium_no == disc && t.track_no == track);
        let at = merge(at.map(|t| (t.recording_mbid.as_str(), t.isrcs.as_slice())));
        match at.as_slice() {
            [] => {}
            [m] if m.isrcs.contains(isrc) => {
                match fit(
                    lengths,
                    m.mbid,
                    source.duration_ms,
                    ISRC_LENGTH_TOLERANCE_MS,
                ) {
                    Fit::Far | Fit::Mixed => length_conflict = true,
                    _ => confirmed.push((release_mbid, m.mbid)),
                }
            }
            _ => mismatch = true,
        }
    }
    if length_conflict {
        return Step::Conflict(ReviewReason::IsrcLengthMismatch);
    }
    match confirmed.as_slice() {
        [(release, recording)] if !mismatch => Step::Decided(MatchOutcome::Match {
            release_mbid: (*release).to_owned(),
            recording_mbid: (*recording).to_owned(),
            medium_no: disc,
            track_no: track,
        }),
        [] if !mismatch => Step::Conflict(ReviewReason::BarcodePositionNotOnRelease),
        [] => Step::Conflict(ReviewReason::BarcodeIsrcMismatch),
        _ => Step::Conflict(ReviewReason::BarcodeAmbiguous),
    }
}

fn isrc_step(source: &crate::SourceTrack, rows: &[MbRecording], lengths: &Lengths) -> Step {
    let Some(isrc) = &source.isrc else {
        return Step::Inconclusive(None);
    };
    let mut candidates = recordings(rows.iter());
    candidates.retain(|m| m.isrcs.contains(isrc));
    match candidates.as_slice() {
        [] => Step::Inconclusive(None),
        [m] => match fit(
            lengths,
            m.mbid,
            source.duration_ms,
            ISRC_LENGTH_TOLERANCE_MS,
        ) {
            Fit::Far | Fit::Mixed => Step::Conflict(ReviewReason::IsrcLengthMismatch),
            _ => Step::Decided(MatchOutcome::RecordingMatch {
                recording_mbid: m.mbid.to_owned(),
                basis: MatchBasis::Isrc,
            }),
        },
        _ => Step::Conflict(ReviewReason::IsrcAmbiguous),
    }
}

fn fold(text: &str) -> String {
    let mapped: String = text
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            '\u{2018}' | '\u{2019}' | '\u{02bc}' => '\'',
            '\u{201c}' | '\u{201d}' => '"',
            '\u{2010}'..='\u{2015}' => '-',
            c if c.is_whitespace() => ' ',
            c => c,
        })
        .collect();
    mapped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn artist_title_step(source: &crate::SourceTrack, rows: &[MbRecording], lengths: &Lengths) -> Step {
    let (artist, title) = (fold(&source.artist), fold(&source.title));
    let same_text = |r: &&MbRecording| fold(&r.artist_name) == artist && fold(&r.title) == title;
    let candidates = recordings(rows.iter().filter(same_text));
    if candidates.is_empty() {
        return Step::Inconclusive(None);
    }
    let Some(duration) = source.duration_ms else {
        return Step::Inconclusive(Some(ReviewReason::ArtistTitleLengthUnknown));
    };
    let (mut close, mut unknown, mut mixed, mut isrc_conflict) = (Vec::new(), false, false, false);
    for m in candidates {
        let length_fit = fit(
            lengths,
            m.mbid,
            Some(duration),
            ARTIST_TITLE_LENGTH_TOLERANCE_MS,
        );
        if length_fit == Fit::Far {
            continue;
        }
        if source
            .isrc
            .as_ref()
            .is_some_and(|i| !m.isrcs.is_empty() && !m.isrcs.contains(i))
        {
            isrc_conflict = true;
        } else if length_fit == Fit::Unknown {
            unknown = true;
        } else if length_fit == Fit::Mixed {
            mixed = true;
        } else {
            close.push(m);
        }
    }
    match close.as_slice() {
        _ if isrc_conflict => Step::Inconclusive(Some(ReviewReason::ArtistTitleIsrcConflict)),
        _ if mixed => Step::Inconclusive(Some(ReviewReason::ArtistTitleAmbiguous)),
        [m] if !unknown => Step::Decided(MatchOutcome::RecordingMatch {
            recording_mbid: m.mbid.to_owned(),
            basis: MatchBasis::ArtistTitleLength,
        }),
        [_, _, ..] => Step::Inconclusive(Some(ReviewReason::ArtistTitleAmbiguous)),
        _ if unknown => Step::Inconclusive(Some(ReviewReason::ArtistTitleLengthUnknown)),
        _ => Step::Inconclusive(None),
    }
}

const EDITION_WORDS: [&str; 10] = [
    "explicit",
    "edited",
    "clean",
    "deluxe",
    "remaster",
    "remastered",
    "expanded",
    "anniversary",
    "bonus",
    "edition",
];

fn has_edition_word(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut words = lower.split(|c: char| !c.is_alphanumeric());
    words.any(|w| EDITION_WORDS.contains(&w))
}

/// An album title without its edition labels: bracketed groups and a
/// trailing " - " part that carry an edition word ("(Explicit)", "(Deluxe)",
/// " - Remastered 2011"). A " - " part without one stays, as it is part of
/// the name. Never returns an empty title.
pub fn without_edition(title: &str) -> String {
    let (mut out, mut group, mut depth) = (String::new(), String::new(), 0_u32);
    for c in title.chars() {
        match c {
            '(' | '[' => {
                depth += 1;
                group.push(c);
            }
            ')' | ']' if depth > 0 => {
                depth -= 1;
                group.push(c);
                if depth == 0 {
                    if !has_edition_word(&group) {
                        out.push_str(&group);
                    }
                    group.clear();
                }
            }
            c if depth > 0 => group.push(c),
            c => out.push(c),
        }
    }
    out.push_str(&group);
    let mut kept = out.trim();
    if let Some((head, tail)) = kept.rsplit_once(" - ") {
        if has_edition_word(tail) {
            kept = head.trim();
        }
    }
    let kept = kept.split_whitespace().collect::<Vec<_>>().join(" ");
    if kept.is_empty() {
        title.trim().to_owned()
    } else {
        kept
    }
}

/// Whether two track titles name the same track once edition labels such as
/// "(Remastered 2022)" are set aside. A version that is another recording,
/// such as "(Instrumental)", still differs.
pub fn same_title(a: &str, b: &str) -> bool {
    fold(&without_edition(a)) == fold(&without_edition(b))
}

/// Whether two titles are the same words. Unlike [`same_title`], an edition
/// label such as "(Clean)" has to match too.
pub fn exact_title(a: &str, b: &str) -> bool {
    fold(a) == fold(b)
}

/// One track of a release the mirror knows no ISRC for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbListedTrack {
    pub medium_no: u32,
    pub track_no: u32,
    pub recording_mbid: String,
    /// The recording's title, which is what matching and publication use.
    pub title: String,
    /// The title the edition prints at this position, read only while the
    /// mirror confirms its printed titles.
    pub printed: Option<String>,
    pub length_ms: Option<u32>,
}

/// What a delivered FLAC says it is: the title tag the source wrote into it and
/// the length of its decoded audio.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeardTrack {
    pub title: Option<String>,
    pub length_ms: Option<u32>,
}

/// How a delivered file stands against the track listed at its position,
/// ordered from best to worst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Heard {
    Confirmed,
    Unknown,
    Contradicted,
}

impl MbListedTrack {
    /// Use the title and length rules from [`tracklist_confirms`].
    /// Any contradiction rules out a match. Equal lengths alone cannot
    /// distinguish a song from its instrumental version.
    pub fn heard(&self, file: &HeardTrack) -> Heard {
        let title = (file.title.as_deref()).map(|t| fold(t) == fold(&self.title));
        let length = (file.length_ms.zip(self.length_ms))
            .map(|(a, b)| a.abs_diff(b) <= ARTIST_TITLE_LENGTH_TOLERANCE_MS);
        match (title, length) {
            (Some(false), _) | (_, Some(false)) => Heard::Contradicted,
            (Some(true), Some(true)) => Heard::Confirmed,
            _ => Heard::Unknown,
        }
    }
}

/// A release whose tracks carry no ISRC at all, and its album artist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MbTracklist {
    pub release_mbid: String,
    pub artist: String,
    pub tracks: Vec<MbListedTrack>,
    /// Recordings the release group's other editions carry and this release
    /// does not, such as the clean take of an explicit track. `None` when
    /// there are too many to compare, which leaves every position unresolved.
    pub elsewhere: Option<Vec<MbListedTrack>>,
}

impl MbTracklist {
    /// Whether two different recordings, both on this release or one on another
    /// edition of it, share a title and lengths close enough that one source
    /// track could pass for either, so title, length and position cannot say
    /// which is which.
    pub fn has_lookalikes(&self) -> bool {
        let Some(elsewhere) = &self.elsewhere else {
            return true;
        };
        let tracks = &self.tracks;
        tracks.iter().enumerate().any(|(i, a)| {
            (tracks[i + 1..].iter().chain(elsewhere)).any(|b| {
                !a.recording_mbid.eq_ignore_ascii_case(&b.recording_mbid)
                    && fold(&a.title) == fold(&b.title)
                    && (a.length_ms.zip(b.length_ms))
                        .is_none_or(|(x, y)| x.abs_diff(y) <= 2 * ARTIST_TITLE_LENGTH_TOLERANCE_MS)
            })
        })
    }
}

/// A barcode group needs matching positions, folded titles and artist names.
/// Each length must be known on both sides and within tolerance,
/// and no two recordings may be interchangeable.
pub fn tracklist_confirms(album: &[crate::SourceTrack], release: &MbTracklist) -> bool {
    if release.tracks.is_empty() || album.len() != release.tracks.len() || release.has_lookalikes()
    {
        return false;
    }
    let artist = fold(&release.artist);
    release.tracks.iter().all(|mb| {
        let mut here = album
            .iter()
            .filter(|s| s.disc_number == Some(mb.medium_no) && s.track_number == Some(mb.track_no));
        let (Some(s), None) = (here.next(), here.next()) else {
            return false;
        };
        let near = s
            .duration_ms
            .zip(mb.length_ms)
            .is_some_and(|(a, b)| a.abs_diff(b) <= ARTIST_TITLE_LENGTH_TOLERANCE_MS);
        near && fold(&s.title) == fold(&mb.title) && fold(&s.artist) == artist
    }) && {
        let mut at: Vec<_> = release
            .tracks
            .iter()
            .map(|t| (t.medium_no, t.track_no))
            .collect();
        at.sort_unstable();
        at.windows(2).all(|w| w[0] != w[1])
    }
}

/// The source track at the release position of `recording`.
pub fn track_of_recording<'a>(
    album: &'a [crate::SourceTrack],
    release: &MbTracklist,
    recording: &str,
) -> Option<&'a crate::SourceTrack> {
    let mut at = release
        .tracks
        .iter()
        .filter(|t| t.recording_mbid.eq_ignore_ascii_case(recording));
    let (Some(mb), None) = (at.next(), at.next()) else {
        return None;
    };
    album
        .iter()
        .find(|s| s.disc_number == Some(mb.medium_no) && s.track_number == Some(mb.track_no))
}

#[cfg(test)]
#[path = "matching_tests.rs"]
mod tests;
