//! Validated identifiers: ISRC, UPC/EAN barcode and source job/file ids.

use serde::{Deserialize, Serialize};

use crate::MusicSourceError;

/// An ISRC in the mirror shape: 2 letters, 3 alphanumerics, 7 digits,
/// uppercase, hyphens removed (`US-RC1-76-07839` → `USRC17607839`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Isrc(String);

impl Isrc {
    pub fn parse(raw: &str) -> Result<Self, MusicSourceError> {
        let code: String = raw
            .trim()
            .chars()
            .filter(|c| *c != '-')
            .collect::<String>()
            .to_ascii_uppercase();
        let b = code.as_bytes();
        let ok = b.len() == 12
            && b[..2].iter().all(u8::is_ascii_uppercase)
            && b[2..5]
                .iter()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
            && b[5..].iter().all(u8::is_ascii_digit);
        if ok {
            Ok(Self(code))
        } else {
            Err(MusicSourceError::InvalidInput("not an ISRC"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A release barcode: UPC-A (12), EAN-13 (13), EAN-8 (8) or GTIN-14
/// digits. Compare with [`Upc::same_product`], which zero-pads both sides
/// to GTIN-14 so a UPC-A and its EAN-13 spelling are equal.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Upc(String);

impl Upc {
    pub fn parse(raw: &str) -> Result<Self, MusicSourceError> {
        let digits = raw.trim();
        if matches!(digits.len(), 8 | 12 | 13 | 14) && digits.bytes().all(|b| b.is_ascii_digit()) {
            Ok(Self(digits.to_owned()))
        } else {
            Err(MusicSourceError::InvalidInput("not a UPC/EAN barcode"))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Zero-padded GTIN-14 form.
    pub fn gtin14(&self) -> String {
        format!("{:0>14}", self.0)
    }

    /// True when `other` (e.g. a mirror barcode string) names the same
    /// product. Unparseable barcodes never match.
    pub fn same_product(&self, other: &str) -> bool {
        Upc::parse(other).is_ok_and(|o| o.gtin14() == self.gtin14())
    }
}

macro_rules! opaque_id {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        pub struct $name(String);

        impl $name {
            /// 1..=128 of `[A-Za-z0-9._-]`, so the id is safe as a URL
            /// path segment and in logs.
            pub fn parse(raw: &str) -> Result<Self, MusicSourceError> {
                let ok = !raw.is_empty()
                    && raw.len() <= 128
                    && raw != "."
                    && raw != ".."
                    && raw.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
                if ok {
                    Ok(Self(raw.to_owned()))
                } else {
                    Err(MusicSourceError::InvalidInput(concat!("bad ", stringify!($name))))
                }
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
    };
}

opaque_id!(
    /// A source-assigned fetch job id.
    JobId
);
opaque_id!(
    /// A source-assigned file id within a finished job.
    FileId
);
opaque_id!(
    /// A source catalogue id for a track or album.
    SourceId
);

macro_rules! string_conversions {
    ($($name:ident),*) => {$(
        impl TryFrom<String> for $name {
            type Error = MusicSourceError;
            fn try_from(raw: String) -> Result<Self, Self::Error> {
                Self::parse(&raw)
            }
        }
        impl From<$name> for String {
            fn from(id: $name) -> String {
                id.0
            }
        }
        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }
    )*};
}

string_conversions!(Isrc, Upc, JobId, FileId, SourceId);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isrc_normalises_and_validates() {
        assert_eq!(
            Isrc::parse(" us-rc1-76-07839 ").unwrap().as_str(),
            "USRC17607839"
        );
        for bad in [
            "",
            "USRC1760783",
            "USRC176078390",
            "1SRC17607839",
            "USRC1760783X",
        ] {
            assert!(Isrc::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn upc_compares_as_gtin14() {
        let upc_a = Upc::parse("075678164125").unwrap();
        assert!(upc_a.same_product("0075678164125"));
        assert!(upc_a.same_product("00075678164125"));
        assert!(!upc_a.same_product("075678164126"));
        assert!(!upc_a.same_product(""));
        assert!(Upc::parse("12345").is_err());
        assert!(Upc::parse("07567816412a").is_err());
    }

    #[test]
    fn opaque_ids_are_path_safe() {
        assert!(JobId::parse("job_01H-x.y").is_ok());
        for bad in [
            "",
            ".",
            "..",
            "a/b",
            "a?b",
            "a b",
            "a%2Fb",
            &"x".repeat(129),
        ] {
            assert!(JobId::parse(bad).is_err(), "{bad}");
        }
        let json: Result<FileId, _> = serde_json::from_str("\"../etc\"");
        assert!(json.is_err());
    }
}
