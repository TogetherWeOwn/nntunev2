use crate::handlers::Store;
use serde::{Deserialize, Serialize};

pub const PROTOCOL: u8 = 3;
pub const LEGACY_PROTOCOL: u8 = 2;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ProtectedPlayer {
    #[default]
    Off,
    Admin(Vec<String>),
    On,
}

impl ProtectedPlayer {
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

pub fn is_public_key_hex(text: &str) -> bool {
    text.len() == 130
        && text.starts_with("04")
        && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Serialize)]
pub struct PlayOpen<'a> {
    pub protocol: u8,
    pub user_id: &'a str,
    pub play_id: &'a str,
    pub epoch: u64,
    pub track_id: &'a str,
    pub client_pub: &'a str,
    pub expires_at: u64,
}

pub fn server_pub(reply: &[u8], expected: u8) -> Option<String> {
    #[derive(Deserialize)]
    struct Opened {
        server_pub: String,
        protocol: u8,
    }
    let opened = serde_json::from_slice::<Opened>(reply).ok()?;
    (opened.protocol == expected && is_public_key_hex(&opened.server_pub))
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
        assert_eq!(
            server_pub(&reply(&key, PROTOCOL), PROTOCOL),
            Some(key.clone())
        );
        assert_eq!(server_pub(&reply(&key, PROTOCOL + 1), PROTOCOL), None);
        assert_eq!(server_pub(&reply("04", PROTOCOL), PROTOCOL), None);
    }
}
