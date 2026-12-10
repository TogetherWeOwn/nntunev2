//! The protected piece player's switch and the API-to-Stream open call
//! (`docs/playback-leases.md`, "Protected pieces").

use crate::handlers::Store;
use serde::{Deserialize, Serialize};

pub const PROTOCOL: u8 = 2;

/// `PROTECTED_PLAYER`: who may start protected plays and read pieces.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ProtectedPlayer {
    #[default]
    Off,
    /// Admins, and the user ids in `PROTECTED_PLAYER_ALLOW`.
    Admin(Vec<String>),
    On,
}

impl ProtectedPlayer {
    /// Anything but an exact `admin` or `on` reads as off.
    pub fn parse(mode: Option<&str>, allow: Option<&str>) -> Self {
        match mode {
            Some("admin") => Self::Admin(
                allow
                    .into_iter()
                    .flat_map(|list| list.split(','))
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
                    .map(str::to_owned)
                    .collect(),
            ),
            Some("on") => Self::On,
            _ => Self::Off,
        }
    }

    pub fn is_off(&self) -> bool {
        *self == Self::Off
    }

    /// The role is read fresh and a failed read refuses.
    pub(crate) async fn allows(&self, store: &impl Store, user_id: &str) -> bool {
        match self {
            Self::Off => false,
            Self::On => true,
            Self::Admin(allow) => {
                allow.iter().any(|id| id == user_id)
                    || store
                        .user_role(user_id)
                        .await
                        .is_ok_and(|role| crate::admin::is_admin_role(role.as_deref()))
            }
        }
    }
}

/// A public key as lowercase hex of the 65-byte uncompressed SEC1 point.
/// Stream checks the point itself.
pub fn is_public_key_hex(text: &str) -> bool {
    text.len() == 130
        && text.starts_with("04")
        && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The body of `POST /internal/play-open`, which Stream verifies byte for byte.
#[derive(Serialize)]
pub struct PlayOpen<'a> {
    pub user_id: &'a str,
    pub play_id: &'a str,
    pub epoch: u64,
    pub track_id: &'a str,
    pub client_pub: &'a str,
    pub expires_at: u64,
}

/// Stream's `200` reply, reduced to the key it must hand the client.
pub fn server_pub(reply: &[u8]) -> Option<String> {
    #[derive(Deserialize)]
    struct Opened {
        server_pub: String,
        protocol: u8,
    }
    let opened = serde_json::from_slice::<Opened>(reply).ok()?;
    (opened.protocol == PROTOCOL && is_public_key_hex(&opened.server_pub))
        .then_some(opened.server_pub)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exact_modes_open_the_switch_and_ids_are_split_on_commas() {
        let allow = Some(" a ,b,,");
        for mode in [None, Some(""), Some("ON"), Some("true"), Some("admin ")] {
            assert_eq!(ProtectedPlayer::parse(mode, allow), ProtectedPlayer::Off);
        }
        assert_eq!(
            ProtectedPlayer::parse(Some("on"), allow),
            ProtectedPlayer::On
        );
        assert_eq!(
            ProtectedPlayer::parse(Some("admin"), allow),
            ProtectedPlayer::Admin(vec!["a".into(), "b".into()])
        );
    }

    #[test]
    fn keys_are_exact_lowercase_uncompressed_hex() {
        let key = format!("04{}", "ab".repeat(64));
        assert!(is_public_key_hex(&key));
        for bad in [
            key[..128].to_string(),
            format!("{key}0"),
            key.to_uppercase(),
            format!("02{}", &key[2..]),
            format!("04{}", "zz".repeat(64)),
        ] {
            assert!(!is_public_key_hex(&bad), "{bad}");
        }
        let reply = |key: &str, protocol: u8| {
            format!(r#"{{"server_pub":"{key}","protocol":{protocol}}}"#).into_bytes()
        };
        assert_eq!(server_pub(&reply(&key, PROTOCOL)), Some(key.clone()));
        assert_eq!(server_pub(&reply(&key, PROTOCOL + 1)), None);
        assert_eq!(server_pub(&reply("04", PROTOCOL)), None);
    }
}
