//! `GET /v1/share/{kind}/{mbid}`: the few catalogue facts a link preview
//! needs, for a signed-out caller. One primary-key or index read of the
//! MusicBrainz mirror per request; nothing about a member and nothing about
//! what is playable.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error};

use crate::{
    catalogue::{is_catalogue_mbid, with_artist_join, ART_PLACEHOLDER},
    postgres::PgQuery,
};

pub const PREFIX: &str = "/v1/share/";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Track,
    Album,
    Artist,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Track => "track",
            Kind::Album => "album",
            Kind::Artist => "artist",
        }
    }

    /// The `/v1/art` entity whose cover the card shows.
    fn art(self) -> &'static str {
        match self {
            Kind::Track => "release",
            Kind::Album => "release-group",
            Kind::Artist => "artist",
        }
    }
}

/// A validated share path: a known kind and a lowercase MBID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: Kind,
    pub mbid: String,
}

impl Target {
    /// The kind is a recording, release group or artist MBID. Anything else,
    /// including a further segment, is not a share path.
    pub fn parse(path: &str) -> Option<Self> {
        let (kind, mbid) = path.strip_prefix(PREFIX)?.split_once('/')?;
        let kind = [Kind::Track, Kind::Album, Kind::Artist]
            .into_iter()
            .find(|candidate| candidate.name() == kind)?;
        is_catalogue_mbid(mbid).then(|| Self {
            kind,
            mbid: mbid.to_ascii_lowercase(),
        })
    }

    pub fn cache_path(&self) -> String {
        format!("share/{}/{}", self.kind.name(), self.mbid)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Share {
    pub kind: Kind,
    pub mbid: String,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<i16>,
    pub art_url: String,
}

// Every statement answers title, artist, album, year and the MBID whose
// cover the card shows, so one row mapper serves all three kinds.
const ARTIST_SQL: &str = "SELECT name AS title, NULL::text AS artist, NULL::text AS album, \
     NULL::smallint AS year, mbid::text AS art FROM mb_artist WHERE mbid = $1::text::uuid";
// A version page shares its release id; the card names the album.
const ALBUM_SQL: &str = "SELECT g.name AS title, a.name AS artist, NULL::text AS album, \
     (SELECT min(r.year) FROM mb_release r WHERE r.release_group_mbid = g.mbid) AS year, \
     g.mbid::text AS art FROM mb_release_group g LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     WHERE g.mbid = COALESCE((SELECT release_group_mbid FROM mb_release WHERE mbid = $1::text::uuid), \
       $1::text::uuid)";

/// The recording's earliest release by year gives the album, year and cover.
/// Its artist is the one the member catalogue names, so a card never reads
/// "Various Artists" where the track has a performer.
fn track_sql() -> &'static str {
    static SQL: OnceLock<String> = OnceLock::new();
    with_artist_join(
        &SQL,
        "SELECT rec.title, a.name AS artist, r.title AS album, r.year, r.mbid::text AS art \
         FROM mb_recording rec LEFT JOIN LATERAL (SELECT r1.mbid, r1.title, r1.year, r1.artist_mbid \
         FROM mb_track t JOIN mb_release r1 ON r1.mbid = t.release_mbid \
         WHERE t.recording_mbid = rec.mbid ORDER BY r1.year ASC NULLS LAST, r1.mbid ASC LIMIT 1) r \
         ON true",
        "WHERE rec.mbid = $1::text::uuid",
    )
}

/// `None` when the MBID is unknown.
pub async fn read(db: &impl PgQuery, target: &Target) -> Result<Option<Share>, Error> {
    let sql = match target.kind {
        Kind::Track => track_sql(),
        Kind::Album => ALBUM_SQL,
        Kind::Artist => ARTIST_SQL,
    };
    let rows = db.query_typed(sql, &[(&target.mbid, Type::TEXT)]).await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let art: Option<String> = row.try_get("art")?;
    Ok(Some(Share {
        kind: target.kind,
        mbid: target.mbid.clone(),
        title: row.try_get("title")?,
        artist: row.try_get("artist")?,
        album: row.try_get("album")?,
        year: row.try_get("year")?,
        art_url: art.map_or_else(
            || ART_PLACEHOLDER.to_owned(),
            |id| format!("/v1/art/{}/{id}/500", target.kind.art()),
        ),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MBID: &str = "76df3287-6cda-33eb-8e9a-044b5e15ffdd";

    #[test]
    fn only_a_known_kind_and_one_mbid_parse() {
        let upper = MBID.to_ascii_uppercase();
        let target = Target::parse(&format!("/v1/share/album/{upper}")).unwrap();
        assert_eq!((target.kind, target.mbid.as_str()), (Kind::Album, MBID));
        assert_eq!(
            Target::parse(&format!("/v1/share/track/{MBID}"))
                .unwrap()
                .cache_path(),
            format!("share/track/{MBID}")
        );
        for bad in [
            format!("/v1/share/playlist/{MBID}"),
            format!("/v1/share/release/{MBID}"),
            format!("/v1/share/Track/{MBID}"),
            format!("/v1/share/track/{MBID}/"),
            format!("/v1/share/track/{MBID}/extra"),
            format!("/v1/share//{MBID}"),
            "/v1/share/track/not-a-uuid".to_owned(),
            "/v1/share/track/".to_owned(),
            "/v1/share/track".to_owned(),
            "/v1/share/".to_owned(),
            format!("/v1/share{MBID}"),
            format!("/v2/share/track/{MBID}"),
        ] {
            assert!(Target::parse(&bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_wire_shape_is_the_contract_and_round_trips_the_cache() {
        let share = Share {
            kind: Kind::Track,
            mbid: MBID.to_owned(),
            title: "Song".to_owned(),
            artist: Some("Artist".to_owned()),
            album: None,
            year: Some(1999),
            art_url: format!("/v1/art/release/{MBID}/500"),
        };
        let json = serde_json::to_value(&share).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "kind": "track", "mbid": MBID, "title": "Song", "artist": "Artist",
                "album": null, "year": 1999, "art_url": format!("/v1/art/release/{MBID}/500"),
            })
        );
        assert_eq!(serde_json::from_value::<Share>(json).unwrap(), share);
    }
}
