//! Only exact samples matching the approved reference can fill a position.
//! The same samples may appear on several editions. Check every claim separately
//! so repeated tags cannot hide conflicts. Unreadable claims still count.

use nntune_music_source::matching::ARTIST_TITLE_LENGTH_TOLERANCE_MS;
use nntune_music_source::{exact_title, same_title, Isrc, Upc};
use serde::{Deserialize, Serialize};

use super::import::Decoded;
use crate::catalogue::is_catalogue_mbid;

/// A disc and track.
pub type At = (u32, u32);

/// An independent original belongs to a recording at one position. A mirror
/// refresh can reuse the position without retaining the recording.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reference {
    pub at: At,
    pub recording: String,
    pub audio: Decoded,
}

impl Reference {
    pub fn audio_at(all: &[Self], at: At, recording: &str) -> Option<Decoded> {
        all.iter()
            .find(|r| r.at == at && r.recording.eq_ignore_ascii_case(recording))
            .map(|r| r.audio)
    }
}

/// The original for this edition and position comes from an independent
/// channel ([`super::reference`]). Neither publication nor owner confirmation
/// can turn a delivery into its own reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slot {
    pub at: At,
    pub recording: String,
    pub title: String,
    /// The edition's own title here, while the mirror confirms it.
    pub printed: Option<String>,
    pub length_ms: Option<u32>,
    pub approved: Option<Decoded>,
}

impl Slot {
    fn named(&self, title: &str) -> bool {
        same_title(title, &self.title)
            || (self.printed.as_deref()).is_some_and(|printed| exact_title(title, printed))
    }
}

/// What a delivered file shows about itself.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Delivered {
    /// Its exact decoded samples, when a decoder verified every one.
    pub audio: Option<Decoded>,
    /// Its Vorbis comments in file order, names as written, repeats kept. A
    /// file whose metadata does not read whole has none and no `audio`.
    pub tags: Vec<(String, String)>,
    pub length_ms: Option<u32>,
    /// The position a fingerprint lane says it sounds most like.
    pub sounds_like: Option<At>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Placement {
    Place(Proof),
    /// Nothing shows it is something else, and nothing proves it is this.
    Review(Doubt),
    /// It is something else, so it never fills this position.
    Block(Conflict),
}

/// The file's exact samples are the audio approved at this position of this
/// edition. Only [`place`] makes one, and it holds only while that stays so.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Proof {
    release_mbid: String,
    // Existing jobs remain readable. An unbound proof cannot authorize publication.
    #[serde(default)]
    recording: String,
    at: At,
    audio: Decoded,
}

impl Proof {
    pub fn for_recording(&self, recording: &str) -> bool {
        !self.recording.is_empty() && self.recording.eq_ignore_ascii_case(recording)
    }

    pub fn approved_by(&self, release: &str, at: At, originals: &[Reference]) -> bool {
        self.holds(
            release,
            at,
            Reference::audio_at(originals, at, &self.recording).as_ref(),
        )
    }

    pub fn holds(&self, release_mbid: &str, at: At, approved: Option<&Decoded>) -> bool {
        self.release_mbid.eq_ignore_ascii_case(release_mbid)
            && !self.recording.is_empty()
            && self.at == at
            && approved == Some(&self.audio)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Doubt {
    /// A fingerprint says it sounds most like another position.
    SoundsLike(At),
    /// No decoder verified its samples.
    Unverified,
    /// No audio is approved here, so its tags and length nominate it only.
    NothingApproved,
    /// Audio is approved here and these samples differ from it, if only in one
    /// sample or the bit depth.
    NotTheApprovedAudio,
    /// A value of this claim does not read as one.
    Unreadable(Claim),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    NotListed,
    /// Its exact samples are the audio approved at this other position, which
    /// lists another recording.
    AudioOf(At),
    /// Its title is neither this recording's, edition labels aside, nor the one
    /// the edition prints here, or that printed title also names another
    /// recording listed at this other position.
    Title(Option<At>),
    /// Its length is too far from the length listed here.
    Length,
    /// A value of this claim names another disc, track, edition or recording.
    Claim(Claim),
}

/// What a comment can say a file is, besides its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Claim {
    Release,
    Barcode,
    Disc,
    Track,
    Recording,
    /// The mirror keeps no release-track ids, so one only has to read.
    ReleaseTrack,
    Isrc,
}

/// The comment names that carry each claim, compared without case.
const CLAIMS: [(&str, Claim); 9] = [
    ("MUSICBRAINZ_ALBUMID", Claim::Release),
    ("BARCODE", Claim::Barcode),
    ("UPC", Claim::Barcode),
    ("EAN", Claim::Barcode),
    ("DISCNUMBER", Claim::Disc),
    ("TRACKNUMBER", Claim::Track),
    ("MUSICBRAINZ_TRACKID", Claim::Recording),
    ("MUSICBRAINZ_RELEASETRACKID", Claim::ReleaseTrack),
    ("ISRC", Claim::Isrc),
];

/// An ISRC claimed for a recording, or a barcode claimed for a release. Only
/// the mirror can say whether it names something else ([`super::Mirror::misnamed`]).
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Code {
    pub claim: Claim,
    /// The ISRC in the mirror's shape, or the barcode as a GTIN-14.
    pub code: String,
    /// The recording or release MBID it is claimed for.
    pub of: String,
}

/// Every non-blank value a file's comments give for `name`, in file order.
fn values<'a>(file: &'a Delivered, name: &'a str) -> impl Iterator<Item = &'a str> {
    (file.tags.iter())
        .filter(move |(n, _)| n.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .filter(|v| !v.is_empty())
}

/// Every claimed value, in the order of [`CLAIMS`] and then the file.
fn claimed(file: &Delivered) -> impl Iterator<Item = (Claim, &str)> {
    (CLAIMS.iter()).flat_map(|&(name, claim)| values(file, name).map(move |v| (claim, v)))
}

/// One claimed value in a form that compares, or `None` when it does not read
/// as that claim. Positions stay digit strings, so no length overflows.
fn read(claim: Claim, value: &str) -> Option<String> {
    match claim {
        Claim::Disc | Claim::Track => {
            let (number, total) = match value.split_once('/') {
                Some((n, t)) => (n.trim_end_matches(SPACE), Some(t.trim_start_matches(SPACE))),
                None => (value, None),
            };
            let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
            (digits(number) && total.is_none_or(digits)).then(|| {
                let number = number.trim_start_matches('0');
                if number.is_empty() { "0" } else { number }.to_owned()
            })
        }
        Claim::Release | Claim::Recording | Claim::ReleaseTrack => {
            let id = value.to_ascii_lowercase();
            is_catalogue_mbid(&id).then_some(id)
        }
        Claim::Barcode => Upc::parse(value).ok().map(|u| u.gtin14()),
        Claim::Isrc => Isrc::parse(value).ok().map(|i| i.as_str().to_owned()),
    }
}

/// Whitespace a position may have around its `/`.
const SPACE: [char; 6] = [' ', '\t', '\n', '\r', '\u{b}', '\u{c}'];

/// An ISRC or barcode claimed at `here`, as the mirror checks it.
fn code(release_mbid: &str, here: &Slot, claim: Claim, code: String) -> Code {
    let of = match claim {
        Claim::Isrc => &here.recording,
        _ => release_mbid,
    };
    let of = of.to_ascii_lowercase();
    Code { claim, code, of }
}

/// The ISRCs and barcodes `file` claims at `at`, for [`super::Mirror::misnamed`].
pub fn codes(release_mbid: &str, slots: &[Slot], at: At, file: &Delivered) -> Vec<Code> {
    let Some(here) = slots.iter().find(|s| s.at == at) else {
        return Vec::new();
    };
    (claimed(file))
        .filter(|(claim, _)| matches!(claim, Claim::Isrc | Claim::Barcode))
        .filter_map(|(claim, v)| Some(code(release_mbid, here, claim, read(claim, v)?)))
        .collect()
}

/// `misnamed` holds the [`codes`] the mirror says name something else.
pub fn place(
    release_mbid: &str,
    slots: &[Slot],
    misnamed: &[Code],
    at: At,
    file: &Delivered,
) -> Placement {
    let Some(here) = slots.iter().find(|s| s.at == at) else {
        return Placement::Block(Conflict::NotListed);
    };
    let mut others = slots.iter().filter(|s| s.at != at);
    // An edition that repeats a recording has the same samples approved at
    // each of its positions; samples approved for another recording conflict.
    let taken = |s: &&Slot| {
        s.recording != here.recording && s.approved.is_some() && s.approved == file.audio
    };
    if let Some(other) = (others.clone()).find(taken) {
        return Placement::Block(Conflict::AudioOf(other.at));
    }
    // A printed title counts only when no other recording here answers to it.
    let another = |s: &Slot, title: &str| s.recording != here.recording && s.named(title);
    let ours = |title: &str| {
        same_title(title, &here.title)
            || (here.named(title) && !slots.iter().any(|s| another(s, title)))
    };
    if let Some(title) = values(file, "TITLE").find(|t| !ours(t)) {
        let other = others.find(|s| s.named(title)).map(|s| s.at);
        return Placement::Block(Conflict::Title(other));
    }
    let near = |(a, b): (u32, u32)| a.abs_diff(b) <= ARTIST_TITLE_LENGTH_TOLERANCE_MS;
    if !file.length_ms.zip(here.length_ms).is_none_or(near) {
        return Placement::Block(Conflict::Length);
    }
    let mut unreadable = None;
    for (claim, value) in claimed(file) {
        let Some(value) = read(claim, value) else {
            unreadable = unreadable.or(Some(claim));
            continue;
        };
        let fits = match claim {
            Claim::Disc => value == here.at.0.to_string(),
            Claim::Track => value == here.at.1.to_string(),
            Claim::Release => value.eq_ignore_ascii_case(release_mbid),
            Claim::Recording => value.eq_ignore_ascii_case(&here.recording),
            Claim::ReleaseTrack => true,
            Claim::Isrc | Claim::Barcode => {
                !misnamed.contains(&code(release_mbid, here, claim, value))
            }
        };
        if !fits {
            return Placement::Block(Conflict::Claim(claim));
        }
    }
    if let Some(claim) = unreadable {
        return Placement::Review(Doubt::Unreadable(claim));
    }
    let doubt = match (file.audio, here.approved, file.sounds_like) {
        (.., Some(like)) if like != at => Doubt::SoundsLike(like),
        (None, ..) => Doubt::Unverified,
        (Some(_), None, _) => Doubt::NothingApproved,
        (Some(audio), Some(approved), _) if audio != approved => Doubt::NotTheApprovedAudio,
        (Some(audio), Some(_), _) => {
            return Placement::Place(Proof {
                release_mbid: release_mbid.to_owned(),
                recording: here.recording.clone(),
                at,
                audio,
            })
        }
    };
    Placement::Review(doubt)
}
