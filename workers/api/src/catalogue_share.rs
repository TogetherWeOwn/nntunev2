use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use tokio_postgres::{types::Type, Error};

use crate::{
    catalogue::{
        display_title_join, is_catalogue_mbid, track_title, track_titles, with_artist_join,
        Edition, TrackTitles, ART_PLACEHOLDER,
    },
    member_playlists::Place,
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

    fn art(self) -> &'static str {
        match self {
            Kind::Track => "release",
            Kind::Album => "release-group",
            Kind::Artist => "artist",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub kind: Kind,
    pub mbid: String,
    pub edition: Option<Edition>,
}

impl Target {
    pub fn parse(path: &str) -> Option<Self> {
        let (path, query) = path.split_once('?').unwrap_or((path, ""));
        let edition = Edition::from_query(query)?;
        let (kind, mbid) = path.strip_prefix(PREFIX)?.split_once('/')?;
        let kind = [Kind::Track, Kind::Album, Kind::Artist]
            .into_iter()
            .find(|candidate| candidate.name() == kind)?;
        (is_catalogue_mbid(mbid) && (kind == Kind::Track || edition.is_none())).then(|| Self {
            edition,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub release_mbid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub place: Option<Place>,
    pub title: String,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub year: Option<i16>,
    pub art_url: String,
}

const ARTIST_SQL: &str = "SELECT name AS title, NULL::text AS artist, NULL::text AS album, \
     NULL::smallint AS year, mbid::text AS art FROM mb_artist WHERE mbid = $1::text::uuid";
const ALBUM_SQL: &str = "SELECT g.name AS title, a.name AS artist, NULL::text AS album, \
     (SELECT min(r.year) FROM mb_release r WHERE r.release_group_mbid = g.mbid) AS year, \
     g.mbid::text AS art FROM mb_release_group g LEFT JOIN mb_artist a ON a.mbid = g.artist_mbid \
     WHERE g.mbid = COALESCE((SELECT release_group_mbid FROM mb_release WHERE mbid = $1::text::uuid), \
       $1::text::uuid)";

// An old link may omit the release, or a release may list the song twice. Only a
// single surviving occurrence identifies a song. Never break ties by date or id.
fn track_sql(titles: TrackTitles) -> &'static str {
    static SQL: OnceLock<String> = OnceLock::new();
    static RECORDED: OnceLock<String> = OnceLock::new();
    let sql = with_artist_join(
        &SQL,
        concat!(
            "SELECT ",
            track_title!(),
            " AS title, a.name AS artist, r.title AS album, r.year, \
         r.mbid::text AS art, t.medium_no, t.track_no FROM mb_recording rec \
         JOIN mb_track t ON t.recording_mbid = rec.mbid \
         JOIN mb_release r ON r.mbid = t.release_mbid",
            display_title_join!()
        ),
        "WHERE rec.mbid = $1::text::uuid AND ($2::text IS NULL OR r.mbid = $2::text::uuid) \
         AND ($3::smallint IS NULL OR (t.medium_no = $3 AND t.track_no = $4)) LIMIT 2",
    );
    titles.shown(&RECORDED, sql)
}

pub async fn read(db: &impl PgQuery, target: &Target) -> Result<Option<Share>, Error> {
    let rows = match target.kind {
        Kind::Track => {
            let release = target.edition.as_ref().map(|e| e.release.as_str());
            let (disc, track) = target.edition.as_ref().and_then(|e| e.place).unzip();
            db.query_typed(
                track_sql(track_titles(db).await),
                &[
                    (&target.mbid, Type::TEXT),
                    (&release, Type::TEXT),
                    (&disc, Type::INT2),
                    (&track, Type::INT2),
                ],
            )
            .await?
        }
        Kind::Album => {
            db.query_typed(ALBUM_SQL, &[(&target.mbid, Type::TEXT)])
                .await?
        }
        Kind::Artist => {
            db.query_typed(ARTIST_SQL, &[(&target.mbid, Type::TEXT)])
                .await?
        }
    };
    let [row] = rows.as_slice() else {
        return Ok(None);
    };
    let art: Option<String> = row.try_get("art")?;
    Ok(Some(Share {
        kind: target.kind,
        mbid: target.mbid.clone(),
        release_mbid: art.clone().filter(|_| target.kind == Kind::Track),
        place: if target.kind == Kind::Track {
            Some(Place {
                medium_no: row.try_get("medium_no")?,
                track_no: row.try_get("track_no")?,
            })
        } else {
            None
        },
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
            format!("/v1/share/album/{MBID}?release={MBID}"),
            format!("/v1/share/track/{MBID}?release={MBID}&track=2"),
            format!("/v1/share/track/{MBID}?release={MBID}&release={MBID}"),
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
            release_mbid: Some(MBID.to_owned()),
            place: Some(Place {
                medium_no: 2,
                track_no: 3,
            }),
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
                "kind": "track", "mbid": MBID, "release_mbid": MBID, "place": {"medium_no":2,"track_no":3}, "title": "Song", "artist": "Artist",
                "album": null, "year": 1999, "art_url": format!("/v1/art/release/{MBID}/500"),
            })
        );
        assert_eq!(serde_json::from_value::<Share>(json).unwrap(), share);
    }
}
