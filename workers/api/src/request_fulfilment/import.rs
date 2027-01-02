//! Only the verified decoded audio and storage scope determine [`ShareKey`].
//! Tags, fingerprints and declared hashes cannot authorize sharing.
//! Cover selection depends on decoding each picture separately.

use std::io::Cursor;

use image::{ImageError, ImageFormat, ImageReader, Limits};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Where stored audio may be shared: one environment's library.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Scope {
    pub environment: String,
    pub library: String,
}

/// The decoded audio exactly: a SHA-256 over every sample in stream order, and
/// the format that gives those samples their meaning. Nothing is normalised.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Decoded {
    pub sha256: [u8; 32],
    pub sample_rate: u32,
    pub bits_per_sample: u8,
    pub channels: u8,
    /// WAVEFORMATEXTENSIBLE_CHANNEL_MASK as the file gives it; none without one.
    pub channel_mask: Option<u32>,
    /// Samples per channel.
    pub samples: u64,
}

/// What decoding a received FLAC established.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Audio {
    /// Every frame decoded, and the sample count and MD5 its STREAMINFO
    /// declares agree with the samples.
    Verified(Decoded),
    /// Decoded, but nothing in the file confirms the samples are complete.
    Unverified,
    /// Not audio this library can store.
    Invalid,
}

/// The exact identity one stored object is shared under.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct ShareKey {
    pub scope: Scope,
    pub audio: Decoded,
}

/// How a new import's audio is stored.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Storage {
    /// In the one object of this identity, made by whichever import is first.
    Shared(ShareKey),
    /// In an object of its own that nothing else ever shares.
    Alone,
    /// Not at all: the import fails.
    Refused,
}

pub fn storage(scope: &Scope, audio: Audio) -> Storage {
    match audio {
        Audio::Verified(audio) => Storage::Shared(ShareKey {
            scope: scope.clone(),
            audio,
        }),
        Audio::Unverified => Storage::Alone,
        Audio::Invalid => Storage::Refused,
    }
}

/// One picture a received FLAC carries: its picture type, the MIME type it
/// claims and its bytes. The claim is evidence only; the bytes decide.
#[derive(Clone, Copy, Debug)]
pub struct Picture<'a> {
    pub picture_type: u32,
    pub mime: &'a str,
    pub data: &'a [u8],
}

/// Bytes that are exactly one whole JPEG or PNG and decode within the cover
/// limits. Only [`covers`] makes one, so these are the only bytes an
/// import may record with `flac_import_record_picture` and upload as a cover.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cover<'a> {
    picture_type: u8,
    content_type: &'static str,
    width: u32,
    height: u32,
    sha256: [u8; 32],
    bytes: &'a [u8],
}

impl<'a> Cover<'a> {
    pub fn picture_type(&self) -> u8 {
        self.picture_type
    }

    /// From the decoded format, never from the label.
    pub fn content_type(&self) -> &'static str {
        self.content_type
    }

    pub fn dimensions(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    pub fn sha256(&self) -> [u8; 32] {
        self.sha256
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
}

/// Why a picture is not a cover. It stays in the import's evidence either way.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotCover {
    /// FLAC's `-->` MIME type: the bytes are a link, which is never fetched.
    Link,
    /// Not one of FLAC's picture types 0 to 20.
    PictureType,
    /// An earlier picture of the same type is the cover.
    Repeated,
    /// Not exactly one whole JPEG or PNG: other bytes or formats, a truncated
    /// image, or anything after the image's end.
    NotImage,
    /// A side of zero or more than [`MAX_SIDE`] pixels.
    Dimensions,
    /// More than [`MAX_PIXELS`] pixels, or more than [`MAX_DECODE_BYTES`] to
    /// decode.
    TooLarge,
    /// The image data does not decode.
    Undecodable,
}

// The MB art worker's limits for release art.
const MAX_SIDE: u32 = 8_000;
const MAX_PIXELS: u64 = 8_000_000;
const MAX_DECODE_BYTES: u64 = 48_000_000;

/// The cover each picture is, in the order the file carries them. The first
/// cover of a picture type is that type's cover.
pub fn covers<'a>(pictures: &[Picture<'a>]) -> Vec<Result<Cover<'a>, NotCover>> {
    let mut taken = [false; 21];
    pictures
        .iter()
        .map(|picture| {
            let kind = u8::try_from(picture.picture_type)
                .ok()
                .filter(|&kind| kind <= 20)
                .ok_or(NotCover::PictureType)?;
            if taken[usize::from(kind)] {
                return Err(NotCover::Repeated);
            }
            let cover = cover(kind, picture)?;
            taken[usize::from(kind)] = true;
            Ok(cover)
        })
        .collect()
}

fn cover<'a>(picture_type: u8, picture: &Picture<'a>) -> Result<Cover<'a>, NotCover> {
    if picture.mime == "-->" {
        return Err(NotCover::Link);
    }
    let bytes = picture.data;
    let format = image::guess_format(bytes).map_err(|_| NotCover::NotImage)?;
    let (content_type, end) = match format {
        ImageFormat::Jpeg => ("image/jpeg", jpeg_end(bytes)),
        ImageFormat::Png => ("image/png", png_end(bytes)),
        _ => return Err(NotCover::NotImage),
    };
    if end != Some(bytes.len()) {
        return Err(NotCover::NotImage);
    }
    let reader = || ImageReader::with_format(Cursor::new(bytes), format);
    let (width, height) = reader()
        .into_dimensions()
        .map_err(|_| NotCover::Undecodable)?;
    if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
        return Err(NotCover::Dimensions);
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(NotCover::TooLarge);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    let mut reader = reader();
    reader.limits(limits);
    reader.decode().map_err(|error| match error {
        ImageError::Limits(_) => NotCover::TooLarge,
        _ => NotCover::Undecodable,
    })?;
    Ok(Cover {
        picture_type,
        content_type,
        width,
        height,
        sha256: Sha256::digest(bytes).into(),
        bytes,
    })
}

/// Where the JPEG that starts `bytes` ends: after its EOI marker.
fn jpeg_end(bytes: &[u8]) -> Option<usize> {
    let mut at = 2;
    loop {
        if *bytes.get(at)? != 0xff {
            return None;
        }
        let marker = loop {
            at += 1;
            match *bytes.get(at)? {
                0xff => {}
                marker => break marker,
            }
        };
        at += 1;
        match marker {
            0xd9 => return Some(at),
            0x01 | 0xd0..=0xd7 => continue,
            0x00 | 0xd8 => return None,
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes([*bytes.get(at)?, *bytes.get(at + 1)?]));
        at = at.checked_add(length).filter(|_| length >= 2)?;
        if marker == 0xda {
            // Entropy-coded data runs to the next marker that is not a
            // stuffed 0xff or a restart.
            loop {
                at += bytes.get(at..)?.iter().position(|&b| b == 0xff)?;
                match *bytes.get(at + 1)? {
                    0x00 | 0xd0..=0xd7 => at += 2,
                    _ => break,
                }
            }
        }
    }
}

/// Where the PNG that starts `bytes` ends: after its IEND chunk.
fn png_end(bytes: &[u8]) -> Option<usize> {
    let mut at = 8;
    loop {
        let length = u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?);
        let kind = bytes.get(at + 4..at + 8)?;
        at = at
            .checked_add(12)?
            .checked_add(usize::try_from(length).ok()?)?;
        if kind == b"IEND" {
            return Some(at);
        }
    }
}
