//! Lyrics cache records and takedown inputs.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq)]
pub enum Lookup {
    Found(Lyrics),
    Missing,
    Removed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Lyrics {
    pub(crate) lrclib_id: i64,
    instrumental: bool,
    lines: Vec<Line>,
    plain: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Takedown {
    pub(crate) requesting_org: String,
    pub(crate) requested_at_ms: i64,
    pub(crate) lrclib_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Line {
    #[serde(rename = "tMs")]
    t_ms: u32,
    text: String,
}
