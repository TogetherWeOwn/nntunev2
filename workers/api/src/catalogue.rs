/// The one definition of the title a member sees for recording `rec`: MusicBrainz's own
/// title, except a symbol-only one ("🔴"), which `mb_recording_display_title` (migration 0088)
/// replaces with the recording's alias ("Red Bar"). Every read that shows a recording's title
/// joins [`display_title_join`] and selects [`display_title`]; matching against sources keeps
/// `rec.title`. Macros, not functions, so `const` statements can `concat!` them.
macro_rules! display_title {
    () => {
        "coalesce(dt.title, rec.title)"
    };
}
macro_rules! display_title_join {
    () => {
        " LEFT JOIN mb_recording_display_title dt ON dt.recording_mbid = rec.mbid"
    };
}
/// Names the performer of `rec` as `a` and `ra`: the artist of release `r`, or, on a
/// compilation, the artist credited on most of the recording's other release groups.
macro_rules! recording_artist_join {
    () => {
        " LEFT JOIN LATERAL (SELECT CASE \
     WHEN r.artist_mbid <> '89ad4ac3-39f7-470e-963a-56509c546377' THEN r.artist_mbid \
     ELSE coalesce((SELECT s.artist_mbid FROM (SELECT tr.artist_mbid, tr.year, \
     coalesce(tr.release_group_mbid, tr.mbid) AS grp FROM mb_track ot \
     JOIN mb_release tr ON tr.mbid = ot.release_mbid WHERE ot.recording_mbid = rec.mbid \
     AND tr.artist_mbid <> '89ad4ac3-39f7-470e-963a-56509c546377') s \
     JOIN mb_artist ta ON ta.mbid = s.artist_mbid \
     GROUP BY s.artist_mbid HAVING count(DISTINCT s.grp) > 1 \
     ORDER BY count(DISTINCT s.grp) DESC, min(s.year) NULLS LAST, s.artist_mbid LIMIT 1), \
     r.artist_mbid) END AS mbid) ra ON true \
     LEFT JOIN mb_artist a ON a.mbid = ra.mbid "
    };
}
/// [`TrackTitles::shown`] removes the printed title unless the mirror confirms it.
/// `to_jsonb(t)` tolerates a missing title column during rollout or rollback.
/// The display choice never affects release selection or ordering.
macro_rules! track_title {
    () => {
        "coalesce(/* titles:begin */to_jsonb(t) ->> 'title', /* titles:end */dt.title, rec.title)"
    };
}
pub(crate) use {display_title, display_title_join, recording_artist_join, track_title};

use serde::{Deserialize, Serialize};
use std::sync::OnceLock;

pub const CATALOGUE_MAX_PAGE_SIZE: usize = 50;

pub const CATALOGUE_RELEASE_TRACKS_MAX: u32 = 1000;

pub(crate) const VARIOUS_ARTISTS_MBID: &str = "89ad4ac3-39f7-470e-963a-56509c546377";

pub fn is_catalogue_mbid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, &byte) in bytes.iter().enumerate() {
        match i {
            8 | 13 | 18 | 23 => {
                if byte != b'-' {
                    return false;
                }
            }
            _ => {
                if !byte.is_ascii_hexdigit() {
                    return false;
                }
            }
        }
    }
    true
}

pub fn release_art_path(release_mbid: &str) -> Option<String> {
    is_catalogue_mbid(release_mbid).then(|| format!("/v1/releases/{release_mbid}/art"))
}

pub(crate) const ART_PUBLIC_PREFIX: &str = "/v1/art/";
pub(crate) const ART_PLACEHOLDER: &str = "/v1/art/placeholder";

pub(crate) fn public_art_url(origin: &str, kind: &str, mbid: &str, size: &str) -> String {
    if !is_catalogue_mbid(mbid) {
        return format!("{origin}{ART_PLACEHOLDER}");
    }
    format!(
        "{origin}{ART_PUBLIC_PREFIX}{kind}/{}/{size}",
        mbid.to_ascii_lowercase()
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistDbRow {
    pub mbid: String,
    pub name: String,
    pub sort_name: String,
    pub artist_type: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseDbRow {
    pub mbid: String,
    pub title: String,
    pub release_type: Option<String>,
    pub year: Option<i16>,
    pub artist_mbid: Option<String>,
    pub artist_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseWithGroup {
    pub row: ReleaseDbRow,
    pub release_group_mbid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackDbRow {
    pub release_mbid: String,
    pub recording_mbid: String,
    pub title: String,
    pub duration_ms: Option<i32>,
    pub medium_no: Option<i16>,
    pub track_no: Option<i16>,
    pub release_title: String,
    pub artist_mbid: Option<String>,
    pub artist_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseTrackDbRow {
    pub recording_mbid: String,
    pub title: String,
    pub duration_ms: Option<i32>,
    pub medium_no: Option<i16>,
    pub track_no: Option<i16>,
    pub artist_mbid: Option<String>,
    pub artist_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryPageRow {
    pub job_id: String,
    pub release_mbid: Option<String>,
    pub recording_mbids: Vec<String>,
    pub recording_mbid: Option<String>,
    pub recording_ord: i64,
    pub recording_job_match: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryRecordingHit {
    pub recording_mbid: String,
    pub title: Option<String>,
    pub duration_ms: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryTrackHit {
    pub release_mbid: String,
    pub recording_mbid: String,
    pub medium_no: Option<i16>,
    pub track_no: Option<i16>,
    pub artist_mbid: Option<String>,
    pub artist_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryReleaseHit {
    pub release_mbid: String,
    pub title: Option<String>,
    pub artist_mbid: Option<String>,
    pub artist_name: Option<String>,
    #[serde(default)]
    pub performers: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryDbRow {
    pub job_id: String,
    pub release_mbid: Option<String>,
    pub recording_mbids: Vec<String>,
    pub recording_mbid: Option<String>,
    pub recording_ord: i64,
    pub recording_job_match: bool,
    pub recording_title: Option<String>,
    pub duration_ms: Option<i32>,
    pub medium_no: Option<i16>,
    pub track_no: Option<i16>,
    pub release_title: Option<String>,
    pub artist_mbid: Option<String>,
    pub artist_name: Option<String>,
    pub album_artist_mbid: Option<String>,
    pub album_artist_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ArtistResponse {
    pub mbid: String,
    pub name: String,
    pub sort_name: String,
    #[serde(rename = "type")]
    pub artist_type: Option<String>,
    pub country: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseResponse {
    pub mbid: String,
    pub title: String,
    pub release_type: Option<String>,
    pub year: Option<i16>,
    pub artist_mbid: Option<String>,
    pub artist: Option<String>,
    pub release_group_mbid: Option<String>,
    pub art_url: Option<String>,
    pub cover_dominant_color: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TrackResponse {
    pub mbid: String,
    pub title: String,
    /// `None` when the copy that plays is on a release the catalogue has no row for.
    pub release_mbid: Option<String>,
    pub release: Option<String>,
    pub artist_mbid: Option<String>,
    pub artist: Option<String>,
    pub artists: Vec<crate::catalogue_credit::CreditedArtist>,
    pub artist_credit: Option<String>,
    pub duration_ms: Option<i32>,
    pub track_no: Option<i16>,
    pub medium_no: Option<i16>,
    pub art_url: Option<String>,
    pub cover_dominant_color: Option<String>,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct LibraryEntry {
    pub id: String,
    pub like_target_id: Option<String>,
    pub occurrence_key: String,
    pub recording_mbids: Vec<String>,
    pub release_mbid: Option<String>,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub artist_mbid: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_artist: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album_artist_mbid: Option<String>,
    pub release: Option<String>,
    pub duration_ms: Option<i32>,
    pub track_no: Option<i16>,
    pub medium_no: Option<i16>,
    pub art_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReleaseDetail {
    pub release: ReleaseResponse,
    pub tracks: Vec<TrackResponse>,
}

pub fn artist_response(row: &ArtistDbRow) -> ArtistResponse {
    ArtistResponse {
        mbid: row.mbid.clone(),
        name: row.name.clone(),
        sort_name: row.sort_name.clone(),
        artist_type: row.artist_type.clone(),
        country: row.country.clone(),
    }
}

pub fn release_response(release: &ReleaseWithGroup) -> ReleaseResponse {
    let row = &release.row;
    ReleaseResponse {
        mbid: row.mbid.clone(),
        title: row.title.clone(),
        release_type: row.release_type.clone(),
        year: row.year,
        artist_mbid: row.artist_mbid.clone(),
        artist: row.artist_name.clone(),
        release_group_mbid: release.release_group_mbid.clone(),
        art_url: release_art_path(&row.mbid),
        cover_dominant_color: None,
    }
}

impl TrackResponse {
    fn single_credit(mut self) -> Self {
        let credit = crate::catalogue_credit::Credit::single(
            self.artist_mbid.as_deref(),
            self.artist.as_deref(),
        );
        (self.artists, self.artist_credit) = (credit.artists, credit.artist_credit);
        self
    }

    /// Plays `copy` and shows its release, cover and place. A release other than the row's has
    /// no title until [`Self::set_title`].
    pub(crate) fn show_playing(&mut self, copy: &Audio) {
        self.track_id.clone_from(&copy.track_id);
        if let Some(release) = &copy.release {
            if self.release_mbid.as_ref() != Some(release) {
                self.release_mbid = Some(release.clone());
                self.release = None;
                self.art_url = release_art_path(release);
            }
            // The mirror's row may describe another occurrence than the copy.
            (self.medium_no, self.track_no) = copy.position.unzip();
        }
    }

    /// A release the catalogue does not know gives the song no album, cover or place.
    pub(crate) fn set_title(&mut self, titles: &crate::catalogue_detail::Titles) {
        if let Some((title, _, release, _)) = titles.get(&self.mbid) {
            self.title.clone_from(title);
            self.release.clone_from(release);
            if release.is_none() {
                (self.release_mbid, self.art_url) = (None, None);
                (self.medium_no, self.track_no) = (None, None);
            }
        }
    }
}

pub fn track_response(row: &TrackDbRow, available: bool) -> TrackResponse {
    TrackResponse {
        mbid: row.recording_mbid.clone(),
        title: row.title.clone(),
        release_mbid: Some(row.release_mbid.clone()),
        release: Some(row.release_title.clone()),
        artist_mbid: row.artist_mbid.clone(),
        artist: row.artist_name.clone(),
        artists: Vec::new(),
        artist_credit: None,
        duration_ms: row.duration_ms,
        track_no: row.track_no,
        medium_no: row.medium_no,
        art_url: release_art_path(&row.release_mbid),
        cover_dominant_color: None,
        available,
        track_id: None,
        explicit: None,
    }
    .single_credit()
}

pub fn library_entry(row: &LibraryDbRow) -> LibraryEntry {
    let id = row.recording_mbid.as_ref().unwrap_or(&row.job_id);
    LibraryEntry {
        id: id.clone(),
        like_target_id: if row.recording_mbid.is_none() || row.recording_job_match {
            crate::target_identity::valid_target_id(id).then(|| id.clone())
        } else {
            enrichment_key(id)
        },
        occurrence_key: format!("{}:{}", row.job_id, row.recording_ord),
        recording_mbids: row.recording_mbids.clone(),
        release_mbid: row.release_mbid.clone(),
        title: row.recording_title.clone(),
        artist: row.artist_name.clone(),
        artist_mbid: row.artist_mbid.clone(),
        album_artist: row.album_artist_name.clone(),
        album_artist_mbid: row.album_artist_mbid.clone(),
        release: row.release_title.clone(),
        duration_ms: row.duration_ms,
        track_no: row.track_no,
        medium_no: row.medium_no,
        art_url: row.release_mbid.as_deref().and_then(release_art_path),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Audio {
    pub release: Option<String>,
    pub track_id: Option<String>,
    /// Disc and track number on `release`, when the source says.
    pub position: Option<(i16, i16)>,
}

/// A recording at one listed position. Neither an unplaced copy nor a different
/// position of the same recording can play this track.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ReleasePosition<'a> {
    pub release: &'a str,
    pub recording: &'a str,
    pub medium_no: i16,
    pub track_no: i16,
}

impl ReleasePosition<'_> {
    pub fn audio(self, available: &Playable) -> Option<&Audio> {
        available.copies(self.recording).iter().find(|copy| {
            copy.release.as_deref() == Some(self.release)
                && copy.position == Some((self.medium_no, self.track_no))
        })
    }

    pub fn complete(positions: &[Self], available: &Playable) -> bool {
        !positions.is_empty() && positions.iter().all(|p| p.audio(available).is_some())
    }
}

/// What a caller can play, by recording. An original and its remaster share
/// recording MBIDs but are different audio, so a recording holds one copy per
/// release position, earliest published first.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Playable(std::collections::HashMap<String, Vec<Audio>>);

impl Playable {
    pub fn add(&mut self, recording: String, audio: Audio) {
        self.0.entry(recording).or_default().push(audio);
    }

    /// Adds the copies of recordings that aren't here yet.
    pub fn add_missing(&mut self, more: Self) {
        for (recording, copies) in more.0 {
            self.0.entry(recording).or_insert(copies);
        }
    }

    pub fn contains(&self, recording: &str) -> bool {
        self.0.contains_key(recording)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// How many copies there are, over all recordings.
    pub fn len(&self) -> usize {
        self.0.values().map(Vec::len).sum()
    }

    pub fn recordings(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    pub fn copies(&self, recording: &str) -> &[Audio] {
        self.0.get(recording).map_or(&[], Vec::as_slice)
    }

    pub fn audio(&self, recording: &str, release: Option<&str>) -> Option<&Audio> {
        let copies = self.copies(recording);
        copies
            .iter()
            .find(|a| release.is_some() && a.release.as_deref() == release)
            .or(copies.first())
    }

    pub fn track_id(&self, recording: &str, release: Option<&str>) -> Option<String> {
        self.audio(recording, release)?.track_id.clone()
    }

    /// A saved song without a position may use any copy on its release.
    pub fn on_release(&self, recording: &str, release: &str) -> Option<&Audio> {
        self.copies(recording)
            .iter()
            .find(|a| a.release.as_deref() == Some(release))
    }
}

impl FromIterator<(String, Audio)> for Playable {
    fn from_iter<I: IntoIterator<Item = (String, Audio)>>(iter: I) -> Self {
        let mut playable = Self::default();
        iter.into_iter().for_each(|(r, a)| playable.add(r, a));
        playable
    }
}

impl FromIterator<(String, Option<String>)> for Playable {
    fn from_iter<I: IntoIterator<Item = (String, Option<String>)>>(iter: I) -> Self {
        iter.into_iter()
            .map(|(recording, track_id)| {
                let (release, position) = (None, None);
                let audio = Audio {
                    release,
                    track_id,
                    position,
                };
                (recording, audio)
            })
            .collect()
    }
}

impl<const N: usize> From<[(String, Option<String>); N]> for Playable {
    fn from(copies: [(String, Option<String>); N]) -> Self {
        copies.into_iter().collect()
    }
}

/// The place that tells `track` apart on its release. None for a song the release lists once, which
/// stays that song when MusicBrainz renumbers it.
fn place_apart(track: &ReleaseTrackDbRow, tracks: &[ReleaseTrackDbRow]) -> Option<(i16, i16)> {
    let mut same = (tracks.iter()).filter(|t| t.recording_mbid == track.recording_mbid);
    let repeated = same.nth(1).is_some();
    track.medium_no.zip(track.track_no).filter(|_| repeated)
}

pub fn assemble_release_detail(
    release: &ReleaseWithGroup,
    tracks: &[ReleaseTrackDbRow],
    available: &Playable,
) -> ReleaseDetail {
    let detail = release_response(release);
    let release = &release.row;
    let copy = |track: &ReleaseTrackDbRow| {
        ReleasePosition {
            recording: &track.recording_mbid,
            release: &release.mbid,
            medium_no: track.medium_no?,
            track_no: track.track_no?,
        }
        .audio(available)
    };
    ReleaseDetail {
        tracks: tracks
            .iter()
            .map(|track| TrackResponse {
                mbid: track.recording_mbid.clone(),
                title: track.title.clone(),
                release_mbid: Some(release.mbid.clone()),
                release: Some(release.title.clone()),
                artist_mbid: track
                    .artist_mbid
                    .clone()
                    .or_else(|| release.artist_mbid.clone()),
                artist: track
                    .artist_mbid
                    .as_ref()
                    .map_or(&release.artist_name, |_| &track.artist_name)
                    .clone(),
                artists: Vec::new(),
                artist_credit: None,
                duration_ms: track.duration_ms,
                track_no: track.track_no,
                medium_no: track.medium_no,
                art_url: detail.art_url.clone(),
                cover_dominant_color: detail.cover_dominant_color.clone(),
                available: copy(track).is_some(),
                track_id: copy(track).and_then(|a| a.track_id.clone()),
                explicit: None,
            })
            .map(TrackResponse::single_credit)
            .collect(),
        release: detail,
    }
}

pub fn enrichment_key(raw: &str) -> Option<String> {
    is_catalogue_mbid(raw).then(|| raw.to_ascii_lowercase())
}

pub fn assemble_library_rows(
    page: &[LibraryPageRow],
    recordings: &[LibraryRecordingHit],
    tracks: &[LibraryTrackHit],
    releases: &[LibraryReleaseHit],
) -> Vec<LibraryDbRow> {
    use std::collections::HashMap;
    let recording_by_mbid: HashMap<String, &LibraryRecordingHit> = recordings
        .iter()
        .filter_map(|hit| enrichment_key(&hit.recording_mbid).map(|key| (key, hit)))
        .collect();
    let mut track_by_pair: HashMap<(String, String), Vec<&LibraryTrackHit>> = HashMap::new();
    for hit in tracks {
        let Some(release) = enrichment_key(&hit.release_mbid) else {
            continue;
        };
        let Some(recording) = enrichment_key(&hit.recording_mbid) else {
            continue;
        };
        track_by_pair
            .entry((release, recording))
            .or_default()
            .push(hit);
    }
    for hits in track_by_pair.values_mut() {
        hits.sort_by_key(|hit| (hit.medium_no, hit.track_no));
    }
    let mut consumed: HashMap<(String, String, String), usize> = HashMap::new();
    let mut take_track_hit =
        |job: &str, release: &str, recording: &str| -> Option<&LibraryTrackHit> {
            let pair = (release.to_string(), recording.to_string());
            let hits = track_by_pair.get(&pair)?;
            let key = (job.to_string(), release.to_string(), recording.to_string());
            let used = consumed.entry(key).or_insert(0);
            let hit = hits.get((*used).min(hits.len().saturating_sub(1))).copied();
            *used += 1;
            hit
        };
    let release_by_mbid: HashMap<String, &LibraryReleaseHit> = releases
        .iter()
        .filter_map(|hit| enrichment_key(&hit.release_mbid).map(|key| (key, hit)))
        .collect();
    page.iter()
        .map(|row| {
            let recording_key = row.recording_mbid.as_deref().and_then(enrichment_key);
            let release_key = row.release_mbid.as_deref().and_then(enrichment_key);
            let recording_hit = recording_key
                .as_deref()
                .and_then(|key| recording_by_mbid.get(key));
            let release_hit = release_key
                .as_deref()
                .and_then(|key| release_by_mbid.get(key));
            let track_hit = match (&release_key, &recording_key) {
                (Some(release), Some(recording)) => take_track_hit(&row.job_id, release, recording),
                _ => None,
            };
            let release_artist = (
                release_hit.and_then(|hit| hit.artist_mbid.clone()),
                release_hit.and_then(|hit| hit.artist_name.clone()),
            );
            let ((artist_mbid, artist_name), (album_artist_mbid, album_artist_name)) =
                match track_hit.filter(|hit| hit.artist_mbid.is_some()) {
                    Some(hit) if hit.artist_mbid != release_artist.0 => (
                        (hit.artist_mbid.clone(), hit.artist_name.clone()),
                        release_artist,
                    ),
                    _ => (release_artist, (None, None)),
                };
            LibraryDbRow {
                job_id: row.job_id.clone(),
                release_mbid: row.release_mbid.clone(),
                recording_mbids: row.recording_mbids.clone(),
                recording_mbid: row.recording_mbid.clone(),
                recording_ord: row.recording_ord,
                recording_job_match: row.recording_job_match,
                recording_title: recording_hit.and_then(|hit| hit.title.clone()),
                duration_ms: recording_hit.and_then(|hit| hit.duration_ms),
                medium_no: track_hit.and_then(|hit| hit.medium_no),
                track_no: track_hit.and_then(|hit| hit.track_no),
                release_title: release_hit.and_then(|hit| hit.title.clone()),
                artist_mbid,
                artist_name,
                album_artist_mbid,
                album_artist_name,
            }
        })
        .collect()
}

///   The ordering names the computed `matched_last` output column
///   because Postgres rejects expressions in a `UNION` `ORDER BY` (`(x IS
///   NULL)` is an expression, not a result column — and naming the bare
///   `release_mbid` column would sort matched rows by release text instead
///   of job recency).
pub fn library_page_statement() -> &'static str {
    include_str!("library_page.sql").trim_end()
}

macro_rules! library_track_arm {
    () => {
        concat!(
            "SELECT 'track' AS kind, t.recording_mbid::text AS recording_mbid, \
         NULL::text AS recording_title, NULL::integer AS duration_ms, \
         t.release_mbid::text AS release_mbid, t.medium_no, t.track_no, \
         NULL::text AS release_title, ra.mbid::text AS artist_mbid, a.name AS artist_name \
         FROM mb_track t JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
         JOIN mb_release r ON r.mbid = t.release_mbid",
            recording_artist_join!(),
            "WHERE t.release_mbid = ANY($1::uuid[]) AND t.recording_mbid = ANY($2::uuid[])"
        )
    };
}

pub fn library_enrichment_statement() -> &'static str {
    concat!(
        "WITH releases AS (",
        include_str!("library_release_enrichment.sql"),
        ")\n",
        "SELECT 'recording' AS kind, rec.mbid::text AS recording_mbid,\n",
        "       ",
        display_title!(),
        " AS recording_title, rec.duration_ms, NULL::text AS release_mbid,\n",
        "       NULL::smallint AS medium_no, NULL::smallint AS track_no,\n",
        "       NULL::text AS release_title, NULL::text AS artist_mbid, NULL::text AS artist_name\n",
        "FROM mb_recording rec",
        display_title_join!(),
        " WHERE rec.mbid = ANY($2::uuid[])\n",
        "UNION ALL\n",
        library_track_arm!(),
        "\nUNION ALL\n",
        "SELECT 'release', NULL, NULL, NULL, release_mbid, NULL, NULL,\n",
        "       release_title, artist_mbid, artist_name FROM releases"
    )
}

pub fn library_releases_statement() -> &'static str {
    concat!(
        "SELECT r.mbid::text AS release_mbid, r.title AS release_title, \
         r.artist_mbid::text AS artist_mbid, a.name AS artist_name, \
         CASE WHEN r.artist_mbid = '89ad4ac3-39f7-470e-963a-56509c546377' THEN \
         (SELECT json_agg(json_build_array(t.recording_mbid, ra.mbid, a.name))::text \
         FROM mb_track t JOIN mb_recording rec ON rec.mbid = t.recording_mbid",
        recording_artist_join!(),
        "WHERE t.release_mbid = r.mbid AND ra.mbid <> r.artist_mbid AND a.name IS NOT NULL) \
         END AS performers \
         FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
         WHERE r.mbid = ANY($1::uuid[])"
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembershipReleaseRow {
    pub release_mbid: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MembershipTrackPairRow {
    pub release_mbid: String,
    pub recording_mbid: String,
}

pub fn member_release_mbids(rows: &[MembershipReleaseRow]) -> Vec<String> {
    let mut mbids: Vec<String> = rows
        .iter()
        .filter_map(|row| enrichment_key(&row.release_mbid))
        .collect();
    mbids.sort();
    mbids.dedup();
    mbids
}

pub fn member_pair_arrays(rows: &[MembershipTrackPairRow]) -> Vec<(String, String)> {
    let mut pairs: Vec<(String, String)> = rows
        .iter()
        .filter_map(|row| {
            enrichment_key(&row.release_mbid).and_then(|release| {
                enrichment_key(&row.recording_mbid).map(|recording| (release, recording))
            })
        })
        .collect();
    pairs.sort();
    pairs.dedup();
    pairs
}

pub fn member_pair_columns(pairs: &[(String, String)]) -> (Vec<String>, Vec<String>) {
    let mut sorted: Vec<(String, String)> = pairs.to_vec();
    sorted.sort();
    sorted.dedup();
    let releases: Vec<String> = sorted.iter().map(|pair| pair.0.clone()).collect();
    let recordings: Vec<String> = sorted.iter().map(|pair| pair.1.clone()).collect();
    debug_assert_eq!(releases.len(), recordings.len());
    (releases, recordings)
}

pub fn retain_member_track_occurrences(
    rows: Vec<TrackDbRow>,
    pairs: &[(String, String)],
) -> Vec<TrackDbRow> {
    use std::collections::HashSet;
    let owned: HashSet<&(String, String)> = pairs.iter().collect();
    rows.into_iter()
        .filter(|row| {
            enrichment_key(&row.release_mbid)
                .and_then(|release| {
                    enrichment_key(&row.recording_mbid).map(|recording| (release, recording))
                })
                .is_some_and(|pair| owned.contains(&pair))
        })
        .collect()
}

pub fn catalogue_member_releases_statement() -> &'static str {
    "SELECT DISTINCT release_mbid FROM library \
     WHERE (user_id = $1 OR user_id IS NULL) AND release_mbid IS NOT NULL \
     ORDER BY release_mbid ASC"
}

pub fn catalogue_member_track_pairs_statement() -> &'static str {
    "SELECT DISTINCT l.release_mbid AS release_mbid, u.recording_mbid AS recording_mbid \
     FROM library l \
     JOIN LATERAL (SELECT value AS recording_mbid \
     FROM unnest(l.recording_mbids) AS u2(value)) AS u ON true \
     WHERE (l.user_id = $1 OR l.user_id IS NULL) AND l.release_mbid IS NOT NULL \
     AND coalesce(cardinality(l.recording_mbids), 0) > 0 \
     ORDER BY release_mbid ASC, recording_mbid ASC"
}

pub fn catalogue_release_membership_statement() -> &'static str {
    "SELECT 1 FROM library WHERE (user_id = $1 OR user_id IS NULL) AND lower(release_mbid) = $2 LIMIT 1"
}

pub fn member_track_target_statement() -> &'static str {
    "SELECT 1 FROM library WHERE (user_id = $1 OR user_id IS NULL) AND (job_id = $2 OR ($2 ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$' AND EXISTS (SELECT 1 FROM unnest(recording_mbids) AS m WHERE lower(m) = lower($2)))) LIMIT 1"
}

pub const NORMALIZED_LIBRARY_PRESENT: &str = "SELECT to_regclass('public.libraries') IS NOT NULL
         OR to_regclass('public.library_tracks') IS NOT NULL";

pub fn owned_track_target_statement() -> &'static str {
    "SELECT 1 FROM public.libraries l
     JOIN public.library_tracks lt ON lt.library_id = l.id
     WHERE l.user_id = $1 AND l.deleting_at IS NULL AND lt.track_id = $2::text::uuid
     LIMIT 1"
}

pub fn legacy_owned_track_target_statement() -> &'static str {
    "SELECT 1 FROM library WHERE user_id = $1
     AND to_regclass('public.libraries') IS NULL
     AND to_regclass('public.library_tracks') IS NULL
     AND (job_id = $2 OR ($2 ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$' AND EXISTS (SELECT 1 FROM unnest(recording_mbids) AS m WHERE lower(m) = lower($2)))) LIMIT 1"
}

/// Whether private S3 storage holds a track named by its source job, track id or recording MBID.
pub fn private_source_statement() -> &'static str {
    "SELECT EXISTS (SELECT 1 FROM public.catalogue_s3_sources WHERE source_job_id = $1) \
     OR EXISTS (SELECT 1 FROM public.tracks t \
     JOIN public.catalogue_s3_sources s ON s.track_id = t.id \
     WHERE t.id = $2::text::uuid OR t.mbid = $2::text::uuid) AS held"
}

/// A track a member may like: a library job or recording of theirs or the shared library, or a
/// recording the shared catalogue has published. A publication held for its release or kept
/// in a member's own namespace does not count.
pub fn resolve_member_track_statement() -> &'static str {
    "SELECT CASE WHEN EXISTS (SELECT 1 FROM library WHERE (user_id = $1 OR user_id IS NULL) AND job_id = $2) THEN $2 WHEN $2 ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$' AND EXISTS (SELECT 1 FROM library l, unnest(l.recording_mbids) AS m WHERE (l.user_id = $1 OR l.user_id IS NULL) AND lower(m) = lower($2)) THEN lower($2) \
     WHEN EXISTS (SELECT 1 FROM public.tracks t JOIN public.catalogue_s3_sources s ON s.track_id = t.id \
     JOIN public.storage_validated_digest_winners w ON w.object_id = s.object_id \
     JOIN public.storage_library_namespaces n ON (n.id, n.environment_id) = (w.library_id, w.environment_id) \
     WHERE t.mbid = CASE WHEN $2 ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$' THEN $2::uuid END \
     AND s.accepted_seq > 0 AND n.owner_id IS NULL AND NOT w.quarantined AND w.deleting_at IS NULL) THEN lower($2) \
     ELSE NULL END AS target_id"
}

pub fn member_target_statement(kind: crate::target_identity::TargetKind) -> &'static str {
    match kind {
        crate::target_identity::TargetKind::Track => member_track_target_statement(),
        crate::target_identity::TargetKind::Release => catalogue_release_membership_statement(),
    }
}

pub fn artists_list_statement() -> &'static str {
    "SELECT mbid::text AS mbid, name, sort_name, type, country::text AS country \
     FROM mb_artist WHERE mbid IN (SELECT r.artist_mbid FROM mb_release r \
     WHERE r.mbid = ANY($1::uuid[])) ORDER BY mbid ASC LIMIT $2"
}

pub fn releases_list_statement() -> &'static str {
    "SELECT r.mbid::text AS mbid, r.title, r.release_type, r.year, \
     r.artist_mbid::text AS artist_mbid, a.name AS artist_name \
     FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
     WHERE r.mbid = ANY($1::uuid[]) ORDER BY r.mbid ASC LIMIT $2"
}

pub fn releases_list_with_group_statement() -> &'static str {
    "SELECT r.mbid::text AS mbid, r.title, r.release_type, r.year, \
     r.artist_mbid::text AS artist_mbid, a.name AS artist_name, \
     r.release_group_mbid::text AS release_group_mbid \
     FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
     WHERE r.mbid = ANY($1::uuid[]) ORDER BY r.mbid ASC LIMIT $2"
}

macro_rules! track_occurrences {
    ($inner:literal) => {
        concat!(
            "SELECT t.release_mbid::text AS release_mbid, \
             t.recording_mbid::text AS recording_mbid, ",
            track_title!(),
            " AS title, rec.duration_ms, t.medium_no, \
             t.track_no, r.title AS release_title, ra.mbid::text AS artist_mbid, \
             a.name AS artist_name FROM (",
            $inner,
            ") t JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
             JOIN mb_release r ON r.mbid = t.release_mbid",
            display_title_join!(),
            recording_artist_join!(),
            "ORDER BY t.release_mbid ASC, t.medium_no ASC, t.track_no ASC"
        )
    };
}

pub fn tracks_list_statement(titles: TrackTitles) -> &'static str {
    static RECORDED: OnceLock<String> = OnceLock::new();
    let sql = track_occurrences!(
        "SELECT t.* FROM mb_track t JOIN unnest($1::uuid[], $2::uuid[]) AS p(rel, rec) \
     ON t.release_mbid = p.rel AND t.recording_mbid = p.rec \
     ORDER BY t.release_mbid ASC, t.medium_no ASC, t.track_no ASC LIMIT $3"
    );
    titles.shown(&RECORDED, sql)
}

/// One release with its artist by MBID. Parameters: release MBID ($1, text
/// cast through `$1::text::uuid` so the driver binds a string while the
/// final cast still hits the primary-key index — the mirror worker's
/// `lookup_sql` idiom). The handler validates the shape first
/// ([`is_catalogue_mbid`]); zero rows means unknown (404), which doubles as
/// the detail read's existence probe.
pub fn release_read_statement() -> &'static str {
    "SELECT r.mbid::text AS mbid, r.title, r.release_type, r.year, \
     r.artist_mbid::text AS artist_mbid, a.name AS artist_name, \
     r.release_group_mbid::text AS release_group_mbid \
     FROM mb_release r LEFT JOIN mb_artist a ON a.mbid = r.artist_mbid \
     WHERE r.mbid = $1::text::uuid"
}

pub fn release_tracks_statement(titles: TrackTitles) -> &'static str {
    static RECORDED: OnceLock<String> = OnceLock::new();
    let sql = concat!(
        "SELECT t.recording_mbid::text AS recording_mbid, ",
        track_title!(),
        " AS title, rec.duration_ms, \
     t.medium_no, t.track_no, ra.mbid::text AS artist_mbid, a.name AS artist_name \
     FROM mb_track t JOIN mb_recording rec ON rec.mbid = t.recording_mbid \
     JOIN mb_release r ON r.mbid = t.release_mbid",
        display_title_join!(),
        recording_artist_join!(),
        "WHERE t.release_mbid = $1::text::uuid \
     ORDER BY t.medium_no ASC, t.track_no ASC, rec.mbid ASC LIMIT $2"
    );
    titles.shown(&RECORDED, sql)
}

pub fn recording_occurrence_statement(titles: TrackTitles) -> &'static str {
    static RECORDED: OnceLock<String> = OnceLock::new();
    let sql = track_occurrences!(
        "SELECT t.* FROM mb_track t WHERE t.recording_mbid = $1::text::uuid \
     ORDER BY t.release_mbid ASC, t.medium_no ASC, t.track_no ASC LIMIT 1"
    );
    titles.shown(&RECORDED, sql)
}

pub fn recordings_occurrence_statement(titles: TrackTitles) -> &'static str {
    static RECORDED: OnceLock<String> = OnceLock::new();
    let sql = track_occurrences!(
        "SELECT DISTINCT ON (t.recording_mbid) t.* FROM mb_track t \
     WHERE t.recording_mbid = ANY($1::text[]::uuid[]) \
     ORDER BY t.recording_mbid ASC, t.release_mbid ASC, t.medium_no ASC, t.track_no ASC"
    );
    titles.shown(&RECORDED, sql)
}

/// Whether the mirror vouches, at its checkpoint, for the tables replay fills (credits,
/// barcodes, redirects): `filled_sequence` equal to `sequence`. No migration adds that column
/// yet, and without it, or where the API may not read the state row, the mirror cannot say.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Filled {
    Vouched,
    Withdrawn,
    Unknown,
}

pub(crate) async fn filled(db: &impl crate::postgres::PgQuery) -> Filled {
    match vouches(db, "filled_sequence").await {
        Some(true) => Filled::Vouched,
        Some(false) => Filled::Withdrawn,
        None => Filled::Unknown,
    }
}

/// A rolled-back writer can advance the checkpoint without updating printed titles.
/// Use them only while `titles_sequence` matches `sequence`. Missing or unreadable
/// state leaves the recording titles in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackTitles {
    Printed,
    Recorded,
}

pub(crate) async fn track_titles(db: &impl crate::postgres::PgQuery) -> TrackTitles {
    match vouches(db, "titles_sequence").await {
        Some(true) => TrackTitles::Printed,
        _ => TrackTitles::Recorded,
    }
}

impl TrackTitles {
    /// `sql` as these titles read it: whole, or without what sits between its `titles` markers.
    pub(crate) fn shown(self, cell: &'static OnceLock<String>, sql: &'static str) -> &'static str {
        match self {
            Self::Printed => sql,
            Self::Recorded => cell.get_or_init(|| cut(sql, "titles")),
        }
    }
}

/// `sql` without each block between its `/* {marker}:begin */` and `/* {marker}:end */`.
pub(crate) fn cut(sql: &str, marker: &str) -> String {
    let (begin, end) = (
        format!("/* {marker}:begin */"),
        format!("/* {marker}:end */"),
    );
    let mut kept = String::with_capacity(sql.len());
    let mut rest = sql;
    while let Some((head, tail)) = rest.split_once(begin.as_str()) {
        kept.push_str(head);
        rest = tail.split_once(end.as_str()).map_or("", |(_, after)| after);
    }
    kept.push_str(rest);
    kept
}

const STATE_READABLE_SQL: &str =
    "SELECT coalesce(has_table_privilege(to_regclass('mb_cc0_refresh_state'), 'SELECT'), false) AS readable";
const VOUCHES_SQL: &str = "SELECT CASE WHEN j ? $1 \
     THEN coalesce(j ->> $1 = s.sequence::text, false) END AS vouched \
     FROM mb_cc0_refresh_state s, to_jsonb(s) j WHERE s.singleton";

/// Whether the mirror's state row vouches for `column` at its checkpoint; `None` where the
/// column is missing (0121 adds `titles_sequence`), without a row, or where the API may not
/// read it. `to_jsonb` reads the column only where it exists. The privilege is checked first
/// so the read never aborts the caller's transaction.
async fn vouches(db: &impl crate::postgres::PgQuery, column: &str) -> Option<bool> {
    use tokio_postgres::types::Type;
    let readable = db.query_typed_one(STATE_READABLE_SQL, &[]).await;
    if !readable.is_ok_and(|row| row.try_get("readable").unwrap_or(false)) {
        return None;
    }
    let row = db
        .query_typed_opt(VOUCHES_SQL, &[(&column, Type::TEXT)])
        .await;
    row.ok()??.try_get("vouched").ok()?
}

/// The kinds of MusicBrainz entity a member's link or request names, with their mirror table
/// and redirect table. Merged ids do not resolve yet: 0070 creates `mb_recording_redirect`
/// without a grant to the API, and no migration creates the other two redirect tables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Entity {
    Recording,
    Release,
    ReleaseGroup,
}

// One text each, so check_runtime_privileges.py can plan them as the login production uses.
macro_rules! held_sql {
    ($table:literal) => {
        concat!(
            "SELECT EXISTS (SELECT 1 FROM ",
            $table,
            " WHERE mbid = $1::text::uuid) AS held, \
             coalesce(has_table_privilege(to_regclass('",
            $table,
            "_redirect'), 'SELECT'), false) \
             AS redirects"
        )
    };
}
macro_rules! redirect_sql {
    ($table:literal, $target:literal) => {
        concat!(
            "SELECT e.mbid::text AS mbid FROM ",
            $table,
            "_redirect r JOIN ",
            $table,
            " e ON e.mbid = r.",
            $target,
            " WHERE r.old_mbid = $1::text::uuid"
        )
    };
}

// The compact reader loses access to the ordinary entity tables at cutover.
// Redirect tables and their grants remain in the public schema.
macro_rules! entity_queries {
    ($table:literal, $target:literal, $held:literal, $survivor:literal) => {
        (
            held_sql!($table),
            concat!(
                "SELECT EXISTS (SELECT 1 FROM mb_pruned.",
                $table,
                "_lookup(",
                $held,
                ")) AS held, coalesce(has_table_privilege(to_regclass('",
                $table,
                "_redirect'), 'SELECT'), false) AS redirects"
            ),
            redirect_sql!($table, $target),
            concat!(
                "SELECT e.mbid::text AS mbid FROM ",
                $table,
                "_redirect r CROSS JOIN LATERAL mb_pruned.",
                $table,
                "_lookup(",
                $survivor,
                ") e WHERE r.old_mbid = $1::text::uuid"
            ),
        )
    };
}

impl Entity {
    fn sql(self) -> (&'static str, &'static str, &'static str, &'static str) {
        match self {
            Self::Recording => entity_queries!(
                "mb_recording",
                "recording_mbid",
                "ARRAY[$1::text::uuid]",
                "ARRAY[r.recording_mbid]"
            ),
            Self::Release => entity_queries!(
                "mb_release",
                "release_mbid",
                "ARRAY[$1::text::uuid]",
                "ARRAY[r.release_mbid]"
            ),
            Self::ReleaseGroup => entity_queries!(
                "mb_release_group",
                "release_group_mbid",
                "$1::text::uuid",
                "r.release_group_mbid"
            ),
        }
    }
}

/// Follow one confirmed MusicBrainz redirect within the same entity kind.
/// An absent target or unconfirmed redirect resolves to nothing.
/// Saved references retain their original IDs.
pub(crate) async fn current(
    db: &impl crate::postgres::PgQuery,
    entity: Entity,
    mbid: &str,
) -> Result<Option<String>, tokio_postgres::Error> {
    use crate::postgres::MirrorQuery;
    use tokio_postgres::types::Type;
    let (held_sql, packed_held, redirect_sql, packed_redirect) = entity.sql();
    let Some(row) = db
        .query_mirror_opt(held_sql, packed_held, &[(&mbid, Type::TEXT)])
        .await?
    else {
        return Ok(None);
    };
    if row.try_get("held")? {
        return Ok(Some(mbid.to_ascii_lowercase()));
    }
    if !row.try_get::<_, bool>("redirects")? || filled(db).await != Filled::Vouched {
        return Ok(None);
    }
    db.query_mirror_opt(redirect_sql, packed_redirect, &[(&mbid, Type::TEXT)])
        .await?
        .map(|row| row.try_get("mbid"))
        .transpose()
}

pub const CATALOGUE_TRACKS_MAX_LIMIT: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct TrackCursor {
    pub release_mbid: String,
    pub medium_no: i16,
    pub track_no: i16,
}

const TRACK_CURSOR_VERSION: &str = "t1";

impl TrackCursor {
    pub fn after(row: &TrackDbRow) -> Option<Self> {
        Some(Self {
            release_mbid: enrichment_key(&row.release_mbid)?,
            medium_no: row.medium_no.filter(|n| *n >= 0)?,
            track_no: row.track_no.filter(|n| *n >= 0)?,
        })
    }

    pub fn encode(&self) -> String {
        crate::b64::encode(
            format!(
                "{TRACK_CURSOR_VERSION}:{}:{}:{}",
                self.release_mbid, self.medium_no, self.track_no
            )
            .as_bytes(),
        )
    }

    pub fn decode(raw: &str) -> Option<Self> {
        if raw.is_empty() || raw.len() > 96 {
            return None;
        }
        let text = String::from_utf8(crate::b64::decode(raw).ok()?).ok()?;
        let mut parts = text.split(':');
        let (Some(TRACK_CURSOR_VERSION), Some(release), Some(medium), Some(track), None) = (
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
            parts.next(),
        ) else {
            return None;
        };
        let cursor = Self {
            release_mbid: enrichment_key(release)?,
            medium_no: medium.parse().ok().filter(|n: &i16| *n >= 0)?,
            track_no: track.parse().ok().filter(|n: &i16| *n >= 0)?,
        };
        (cursor.encode() == raw).then_some(cursor)
    }
}

/// The edition a saved song names: the release it was saved on and, when the save named one,
/// its disc and track there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Edition {
    pub release: String,
    pub place: Option<(i16, i16)>,
}

impl Edition {
    /// A track read's `release=<mbid>`, with `disc=<n>&track=<n>` for a place. `None` for a
    /// malformed query, `Some(None)` for one that names no edition.
    pub fn from_query(query: &str) -> Option<Option<Self>> {
        let (mut release, mut disc, mut track) = (None, None, None);
        for pair in query.split('&').filter(|_| !query.is_empty()) {
            let (name, value) = pair.split_once('=')?;
            let number = || value.parse::<i16>().ok().filter(|n| *n >= 0);
            match name {
                "release" if release.is_none() && is_catalogue_mbid(value) => {
                    release = Some(value.to_ascii_lowercase());
                }
                "disc" if disc.is_none() => disc = Some(number()?),
                "track" if track.is_none() => track = Some(number()?),
                _ => return None,
            }
        }
        let place = match (disc, track) {
            (None, None) => None,
            (Some(disc), Some(track)) => Some((disc, track)),
            _ => return None,
        };
        match (release, place) {
            (None, None) => Some(None),
            (Some(release), place) => Some(Some(Self { release, place })),
            (None, Some(_)) => None,
        }
    }

    /// The song `ids` names as this edition lists it, and the place its copy must have. A song
    /// the release lists once needs none, as on the album page, and is found whatever its number.
    /// One it lists twice is found only at the place saved.
    pub fn track(
        &self,
        release: &ReleaseWithGroup,
        tracks: &[ReleaseTrackDbRow],
        ids: &[&str],
    ) -> Option<(TrackResponse, Option<(i16, i16)>)> {
        let detail = assemble_release_detail(release, tracks, &Playable::default());
        let mut on = (tracks.iter().zip(detail.tracks))
            .filter(|(row, _)| ids.contains(&row.recording_mbid.as_str()))
            .map(|(row, shown)| (shown, place_apart(row, tracks)))
            .filter(|(_, apart)| apart.is_none() || *apart == self.place);
        on.next().filter(|_| on.next().is_none())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TracksQuery {
    pub cursor: Option<TrackCursor>,
    pub limit: usize,
}

pub fn parse_tracks_query(query: &str) -> Option<TracksQuery> {
    let mut cursor = None;
    let mut limit = None;
    for pair in query.split('&').filter(|_| !query.is_empty()) {
        let (name, value) = pair.split_once('=')?;
        match name {
            "cursor" if cursor.is_none() => cursor = Some(TrackCursor::decode(value)?),
            "limit" if limit.is_none() => {
                if value.is_empty() || value.len() > 3 || !value.bytes().all(|b| b.is_ascii_digit())
                {
                    return None;
                }
                limit = Some(
                    value
                        .parse::<usize>()
                        .ok()
                        .filter(|n| (1..=CATALOGUE_TRACKS_MAX_LIMIT).contains(n))?,
                );
            }
            _ => return None,
        }
    }
    Some(TracksQuery {
        cursor,
        limit: limit.unwrap_or(CATALOGUE_MAX_PAGE_SIZE),
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackPage {
    pub rows: Vec<TrackDbRow>,
    pub next: Option<TrackCursor>,
}

pub fn cut_track_page(mut rows: Vec<TrackDbRow>, limit: usize) -> Option<TrackPage> {
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = match rows.last() {
        Some(last) if more => Some(TrackCursor::after(last)?),
        _ => None,
    };
    Some(TrackPage { rows, next })
}

pub fn page_tracks(
    rows: Vec<TrackDbRow>,
    cursor: Option<&TrackCursor>,
    limit: usize,
) -> Option<TrackPage> {
    let mut keyed: Vec<(TrackCursor, TrackDbRow)> = rows
        .into_iter()
        .filter_map(|row| TrackCursor::after(&row).map(|key| (key, row)))
        .filter(|(key, _)| cursor.is_none_or(|after| key > after))
        .collect();
    keyed.sort_by(|a, b| a.0.cmp(&b.0));
    keyed.dedup_by(|a, b| a.0 == b.0);
    keyed.truncate(limit.saturating_add(1));
    cut_track_page(keyed.into_iter().map(|(_, row)| row).collect(), limit)
}

pub fn first_member_occurrence(rows: Vec<TrackDbRow>, recording_mbid: &str) -> Option<TrackDbRow> {
    let key = enrichment_key(recording_mbid)?;
    rows.into_iter()
        .filter(|row| enrichment_key(&row.recording_mbid).as_deref() == Some(key.as_str()))
        .filter_map(|row| TrackCursor::after(&row).map(|position| (position, row)))
        .min_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, row)| row)
}

pub fn tracks_page_statement(titles: TrackTitles) -> &'static str {
    static RECORDED: OnceLock<String> = OnceLock::new();
    let sql = track_occurrences!(
        "SELECT t.* FROM mb_track t JOIN unnest($1::uuid[], $2::uuid[]) AS p(rel, rec) \
     ON t.release_mbid = p.rel AND t.recording_mbid = p.rec \
     WHERE $3::text IS NULL \
     OR (t.release_mbid, t.medium_no, t.track_no) > ($3::text::uuid, $4::int2, $5::int2) \
     ORDER BY t.release_mbid ASC, t.medium_no ASC, t.track_no ASC LIMIT $6"
    );
    titles.shown(&RECORDED, sql)
}

pub fn catalogue_member_pair_batch_statement() -> &'static str {
    "WITH batch AS (SELECT DISTINCT lower(release_mbid) COLLATE \"C\" AS release_mbid FROM library \
     WHERE (user_id = $1 OR user_id IS NULL) AND coalesce(cardinality(recording_mbids), 0) > 0 \
     AND release_mbid ~ '^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$' \
     AND ($2::text IS NULL OR lower(release_mbid) COLLATE \"C\" >= $2) ORDER BY 1 LIMIT $3) \
     SELECT DISTINCT b.release_mbid, lower(u.value) AS recording_mbid FROM batch b \
     JOIN library l ON (l.user_id = $1 OR l.user_id IS NULL) \
     AND lower(l.release_mbid) COLLATE \"C\" = b.release_mbid \
     CROSS JOIN LATERAL unnest(l.recording_mbids) AS u(value) ORDER BY 1, 2"
}

pub fn after_release(release_mbid: &str) -> Option<TrackCursor> {
    Some(TrackCursor {
        release_mbid: enrichment_key(release_mbid)?,
        medium_no: i16::MAX,
        track_no: i16::MAX,
    })
}

pub fn catalogue_member_recording_pairs_statement() -> &'static str {
    "SELECT DISTINCT l.release_mbid AS release_mbid, $2::text AS recording_mbid \
     FROM library l \
     WHERE (l.user_id = $1 OR l.user_id IS NULL) AND l.release_mbid IS NOT NULL \
     AND EXISTS (SELECT 1 FROM unnest(l.recording_mbids) AS m WHERE lower(m) = $2) \
     ORDER BY release_mbid ASC"
}

/// The checkpoints a mirror passes through, each with whether edition titles may show there, as
/// a temp `mb_cc0_refresh_state` that hides the database's own. 0121 adds `titles_sequence` and
/// `revision`. No migration adds `filled_sequence` yet.
#[cfg(all(test, feature = "postgres-tests"))]
pub(crate) mod checkpoints {
    pub(crate) const STEPS: [(&str, &str, bool); 10] = [
        (
            "before 0121",
            "DROP TABLE IF EXISTS pg_temp.mb_cc0_refresh_state;
             CREATE TEMP TABLE mb_cc0_refresh_state (singleton boolean PRIMARY KEY, sequence bigint);
             INSERT INTO pg_temp.mb_cc0_refresh_state VALUES (true, 6)",
            false,
        ),
        (
            "0121 confirms the titles",
            "ALTER TABLE pg_temp.mb_cc0_refresh_state
               ADD titles_sequence bigint, ADD filled_sequence bigint, ADD revision bigint;
             UPDATE pg_temp.mb_cc0_refresh_state
               SET sequence = 7, titles_sequence = 7, filled_sequence = 7, revision = 1",
            true,
        ),
        (
            "the fill lapses alone",
            "UPDATE pg_temp.mb_cc0_refresh_state SET filled_sequence = NULL, revision = 2",
            true,
        ),
        (
            "a rolled-back writer moves the sequence, the titles kept",
            "UPDATE pg_temp.mb_cc0_refresh_state SET sequence = 8, revision = 3",
            false,
        ),
        (
            "the fill is confirmed alone",
            "UPDATE pg_temp.mb_cc0_refresh_state SET filled_sequence = 8, revision = 4",
            false,
        ),
        (
            "a backfill confirms the titles at the same sequence",
            "UPDATE pg_temp.mb_cc0_refresh_state SET titles_sequence = 8, revision = 5",
            true,
        ),
        (
            "the titles are withdrawn",
            "UPDATE pg_temp.mb_cc0_refresh_state SET titles_sequence = NULL, revision = 6",
            false,
        ),
        (
            "the titles are confirmed again",
            "UPDATE pg_temp.mb_cc0_refresh_state SET titles_sequence = 8, revision = 7",
            true,
        ),
        (
            "no checkpoint row",
            "DELETE FROM pg_temp.mb_cc0_refresh_state",
            false,
        ),
        (
            "the row is back",
            "INSERT INTO pg_temp.mb_cc0_refresh_state VALUES (true, 8, 8, 8, 8)",
            true,
        ),
    ];

    /// A mirror at 0121 that vouches for its titles.
    pub(crate) const CONFIRMED: &str = "DROP TABLE IF EXISTS pg_temp.mb_cc0_refresh_state;
         CREATE TEMP TABLE mb_cc0_refresh_state (singleton boolean PRIMARY KEY, sequence bigint,
           titles_sequence bigint, filled_sequence bigint, revision bigint);
         INSERT INTO pg_temp.mb_cc0_refresh_state VALUES (true, 7, 7, 7, 1)";

    /// The last step, confirmed, read by `role`, which may read the session's temp tables and
    /// every table in `also` but not the checkpoint. `RESET ROLE` reads it again.
    pub(crate) fn unreadable(role: &str, also: &str) -> String {
        format!(
            "CREATE ROLE {role};
             DO $$ BEGIN EXECUTE format('GRANT USAGE ON SCHEMA %1$s TO {role};
               GRANT SELECT ON ALL TABLES IN SCHEMA {also}%1$s TO {role}',
               pg_my_temp_schema()::regnamespace); END $$;
             REVOKE SELECT ON pg_temp.mb_cc0_refresh_state FROM {role};
             SET ROLE {role}"
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD_MBID: &str = "12345678-1234-1234-1234-1234567890ab";
    const GOOD_MBID_UPPER: &str = "12345678-1234-1234-1234-1234567890AB";
    const GOOD_RELEASE: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    fn library_row() -> LibraryDbRow {
        LibraryDbRow {
            job_id: "job-1".to_string(),
            release_mbid: Some(GOOD_RELEASE.to_string()),
            recording_mbids: vec![GOOD_MBID.to_string()],
            recording_mbid: Some(GOOD_MBID.to_string()),
            recording_ord: 1,
            recording_job_match: false,
            recording_title: Some("Blue Monday".to_string()),
            duration_ms: Some(420_000),
            medium_no: Some(1),
            track_no: Some(3),
            release_title: Some("Power, Corruption & Lies".to_string()),
            artist_mbid: Some("artist-artist-artist-artist-artist00".to_string()),
            artist_name: Some("New Order".to_string()),
            album_artist_mbid: None,
            album_artist_name: None,
        }
    }

    #[test]
    fn library_occurrences_have_distinct_keys_and_unchanged_stream_ids() {
        let first = library_row();
        let mut repeated = first.clone();
        repeated.recording_ord = 2;
        let mut other_job = first.clone();
        other_job.job_id = "job-2".to_string();
        let entries: Vec<_> = [&first, &repeated, &other_job]
            .into_iter()
            .map(library_entry)
            .collect();
        assert_eq!(
            entries
                .iter()
                .map(|entry| entry.occurrence_key.as_str())
                .collect::<Vec<_>>(),
            vec!["job-1:1", "job-1:2", "job-2:1"]
        );
        for entry in entries {
            let json = serde_json::to_value(entry).unwrap();
            assert_eq!(json["id"], GOOD_MBID);
            assert_eq!(json["recording_mbids"], serde_json::json!([GOOD_MBID]));
            assert_eq!(json["release_mbid"], GOOD_RELEASE);
            assert!(json["occurrence_key"].as_str().is_some());
        }
        assert_eq!(library_entry(&first), library_entry(&first));
    }

    #[test]
    fn catalogue_page_bounds_are_pinned() {
        assert_eq!(CATALOGUE_MAX_PAGE_SIZE, 50);
        assert_eq!(CATALOGUE_RELEASE_TRACKS_MAX, 1000);
    }

    #[test]
    fn mbid_shape_accepts_canonical_forms_only() {
        assert!(is_catalogue_mbid(GOOD_MBID));
        assert!(is_catalogue_mbid(GOOD_MBID_UPPER));
        for bad in [
            "",
            "job-1",
            "12345678-1234-1234-1234-1234567890ab ",
            " 12345678-1234-1234-1234-1234567890ab",
            "123456781234123412341234567890ab",
            "12345678_1234_1234_1234_1234567890ab",
            "g2345678-1234-1234-1234-1234567890ab",
            "12345678-1234-1234-1234-1234567890abc",
            "12345678-1234-1234-1234-1234567890a",
            "/v1/releases/art",
            "..",
        ] {
            assert!(!is_catalogue_mbid(bad), "{bad:?} passed validation");
        }
    }

    #[test]
    fn library_entry_carries_m1_row_plus_enrichment() {
        let entry = library_entry(&library_row());
        assert_eq!(entry.id, GOOD_MBID);
        assert_eq!(entry.recording_mbids, vec![GOOD_MBID.to_string()]);
        assert_eq!(entry.release_mbid.as_deref(), Some(GOOD_RELEASE));
        assert_eq!(entry.title.as_deref(), Some("Blue Monday"));
        assert_eq!(entry.artist.as_deref(), Some("New Order"));
        assert_eq!(entry.release.as_deref(), Some("Power, Corruption & Lies"));
        assert_eq!(entry.duration_ms, Some(420_000));
        assert_eq!((entry.medium_no, entry.track_no), (Some(1), Some(3)));
        assert_eq!(
            entry.art_url.as_deref(),
            Some(format!("/v1/releases/{GOOD_RELEASE}/art").as_str())
        );
    }

    #[test]
    fn library_entry_unmatched_falls_back_to_job_id() {
        let row = LibraryDbRow {
            job_id: "job-9".to_string(),
            release_mbid: None,
            recording_mbids: Vec::new(),
            recording_mbid: None,
            recording_ord: 0,
            recording_job_match: false,
            recording_title: None,
            duration_ms: None,
            medium_no: None,
            track_no: None,
            release_title: None,
            artist_mbid: None,
            artist_name: None,
            album_artist_mbid: None,
            album_artist_name: None,
        };
        let entry = library_entry(&row);
        assert_eq!(entry.id, "job-9");
        assert!(entry.recording_mbids.is_empty());
        assert_eq!(entry.release_mbid, None);
        assert_eq!(entry.title, None);
        assert_eq!(entry.art_url, None);
    }

    #[test]
    fn library_entry_poisoned_release_mbid_yields_no_art_url() {
        let row = LibraryDbRow {
            release_mbid: Some("../../etc/passwd".to_string()),
            ..library_row()
        };
        let entry = library_entry(&row);
        assert_eq!(entry.release_mbid.as_deref(), Some("../../etc/passwd"));
        assert_eq!(entry.art_url, None);
    }

    #[test]
    fn release_detail_fills_track_context_from_release() {
        let release = ReleaseWithGroup {
            row: ReleaseDbRow {
                mbid: GOOD_RELEASE.to_string(),
                title: "Power, Corruption & Lies".to_string(),
                release_type: Some("Album".to_string()),
                year: Some(1983),
                artist_mbid: Some("artist-mbid-here-0000-000000000000".to_string()),
                artist_name: Some("New Order".to_string()),
            },
            release_group_mbid: Some(GOOD_MBID.to_string()),
        };
        let tracks = vec![ReleaseTrackDbRow {
            recording_mbid: GOOD_MBID.to_string(),
            title: "Blue Monday".to_string(),
            duration_ms: Some(420_000),
            medium_no: Some(1),
            track_no: Some(3),
            artist_mbid: None,
            artist_name: None,
        }];
        let unplaced = Playable::from([(GOOD_MBID.to_string(), Some("track-1".to_string()))]);
        assert!(!assemble_release_detail(&release, &tracks, &unplaced).tracks[0].available);
        let available = Playable::from_iter([(
            GOOD_MBID.to_string(),
            Audio {
                release: Some(GOOD_RELEASE.into()),
                position: Some((1, 3)),
                track_id: Some("track-1".into()),
            },
        )]);
        let detail = assemble_release_detail(&release, &tracks, &available);
        assert_eq!(detail.release.mbid, GOOD_RELEASE);
        assert_eq!(
            detail.release.release_group_mbid.as_deref(),
            Some(GOOD_MBID)
        );
        assert_eq!(
            detail.release.art_url.as_deref(),
            Some(format!("/v1/releases/{GOOD_RELEASE}/art").as_str())
        );
        assert_eq!(detail.tracks.len(), 1);
        let track = &detail.tracks[0];
        assert_eq!(track.mbid, GOOD_MBID);
        assert_eq!(track.release_mbid.as_deref(), Some(GOOD_RELEASE));
        assert_eq!(track.release.as_deref(), Some("Power, Corruption & Lies"));
        assert_eq!(track.artist.as_deref(), Some("New Order"));
        assert_eq!(track.art_url, detail.release.art_url);
        assert!(track.available);
        assert_eq!(track.track_id.as_deref(), Some("track-1"));
        assert!(assemble_release_detail(&release, &[], &available)
            .tracks
            .is_empty());
    }

    #[test]
    fn track_response_maps_occurrence_positions() {
        let row = TrackDbRow {
            release_mbid: GOOD_RELEASE.to_string(),
            recording_mbid: GOOD_MBID.to_string(),
            title: "Blue Monday".to_string(),
            duration_ms: Some(420_000),
            medium_no: Some(2),
            track_no: Some(7),
            release_title: "Substance".to_string(),
            artist_mbid: None,
            artist_name: None,
        };
        let track = track_response(&row, false);
        assert_eq!(track.mbid, GOOD_MBID);
        assert_eq!((track.medium_no, track.track_no), (Some(2), Some(7)));
        assert!(!track.available);
        assert_eq!(track.artist, None);
        assert_eq!(
            track.art_url.as_deref(),
            Some(format!("/v1/releases/{GOOD_RELEASE}/art").as_str())
        );
    }

    #[test]
    fn statements_never_touch_cover_archive_urls() {
        for statement in [
            library_page_statement(),
            library_enrichment_statement(),
            library_releases_statement(),
            artists_list_statement(),
            releases_list_statement(),
            releases_list_with_group_statement(),
            tracks_list_statement(TrackTitles::Printed),
            release_read_statement(),
            release_tracks_statement(TrackTitles::Printed),
            recording_occurrence_statement(TrackTitles::Printed),
        ] {
            assert!(
                !statement.contains("caa_url"),
                "catalogue read must not select CAA URLs"
            );
        }
    }

    #[test]
    fn every_title_read_shows_the_display_title() {
        assert!(library_enrichment_statement().contains(display_title!()));
        for statement in [
            tracks_list_statement,
            release_tracks_statement,
            recording_occurrence_statement,
            recordings_occurrence_statement,
            tracks_page_statement,
        ] {
            assert!(statement(TrackTitles::Printed).contains(track_title!()));
            let recorded = statement(TrackTitles::Recorded);
            assert!(recorded.contains(display_title!()) && !recorded.contains("to_jsonb"));
            assert!(recorded.contains(display_title_join!()));
        }
    }

    #[test]
    fn library_statement_keeps_unmatched_rows_and_orders_matched_first() {
        let statement = library_page_statement();
        assert!(statement.contains("UNION ALL"));
        assert_eq!(
            statement
                .matches("(l.user_id = $1 OR l.user_id IS NULL) AND")
                .count(),
            2
        );
        assert!(statement.contains("cardinality(l.recording_mbids)"));
        assert!(statement.contains("(l.release_mbid IS NULL) AS matched_last"));
        assert_eq!(statement.matches("l.idempotency_key").count(), 2);
        assert!(statement.ends_with(
            "ORDER BY matched_last ASC, job_id DESC, recording_ord ASC, idempotency_key ASC LIMIT $2"
        ));
        assert!(statement.contains("WITH ORDINALITY"));
    }

    #[test]
    fn library_statements_are_poison_proof_by_construction() {
        assert!(!library_page_statement().contains("::uuid"));
        assert!(!library_page_statement().contains("CASE"));
        for statement in [
            catalogue_member_releases_statement(),
            catalogue_member_track_pairs_statement(),
            catalogue_release_membership_statement(),
        ] {
            assert!(
                !statement.contains("::uuid"),
                "membership read must not cast stored text: {statement}"
            );
        }
        assert_eq!(
            library_enrichment_statement().matches("::uuid[]").count(),
            4,
            "enrichment must cast only its release and recording arrays"
        );
        assert_eq!(
            library_releases_statement().matches("::uuid[]").count(),
            1,
            "releases probe must cast exactly its MBID array"
        );
        assert_eq!(
            artists_list_statement().matches("::uuid[]").count(),
            1,
            "artist list must cast exactly its member release array"
        );
        assert_eq!(
            releases_list_statement().matches("::uuid[]").count(),
            1,
            "release list must cast exactly its member release array"
        );
        assert_eq!(
            tracks_list_statement(TrackTitles::Printed)
                .matches("::uuid[]")
                .count(),
            2,
            "track list must cast exactly its member pair columns"
        );
        assert_eq!(
            release_tracks_statement(TrackTitles::Printed)
                .matches("::text::uuid")
                .count(),
            1,
            "release tracks must cast exactly its release input"
        );
    }

    #[test]
    fn membership_reads_span_the_own_or_shared_ledger() {
        let releases = catalogue_member_releases_statement();
        assert!(releases.contains("(user_id = $1 OR user_id IS NULL) AND"));
        assert!(releases.contains("release_mbid IS NOT NULL"));
        assert!(releases.contains("ORDER BY release_mbid ASC"));
        assert!(
            !releases.contains("LIMIT"),
            "member releases must not cap the enumeration: {releases}"
        );
        let pairs = catalogue_member_track_pairs_statement();
        assert!(pairs.contains("(l.user_id = $1 OR l.user_id IS NULL) AND"));
        assert!(pairs.contains("unnest(l.recording_mbids)"));
        assert!(pairs.contains("ORDER BY release_mbid ASC, recording_mbid ASC"));
        assert!(
            !pairs.contains("LIMIT"),
            "member pairs must not cap the enumeration: {pairs}"
        );
        let membership = catalogue_release_membership_statement();
        assert!(membership.contains("(user_id = $1 OR user_id IS NULL) AND"));
        assert!(membership.contains("lower(release_mbid) = $2"));
        assert!(membership.ends_with("LIMIT 1"));
        for statement in [releases, pairs] {
            assert!(
                !statement.contains("mb_"),
                "app-side membership must not name mirror tables: {statement}"
            );
        }
    }

    #[test]
    fn member_helpers_keep_exact_pairs_only() {
        let releases = vec![
            MembershipReleaseRow {
                release_mbid: GOOD_RELEASE.to_string(),
            },
            MembershipReleaseRow {
                release_mbid: GOOD_RELEASE.to_ascii_uppercase(),
            },
            MembershipReleaseRow {
                release_mbid: "not-a-uuid".to_string(),
            },
        ];
        assert_eq!(
            member_release_mbids(&releases),
            vec![GOOD_RELEASE.to_string()]
        );
        let rows = vec![
            MembershipTrackPairRow {
                release_mbid: GOOD_RELEASE.to_string(),
                recording_mbid: GOOD_MBID.to_string(),
            },
            MembershipTrackPairRow {
                release_mbid: GOOD_RELEASE.to_ascii_uppercase(),
                recording_mbid: GOOD_MBID_UPPER.to_string(),
            },
            MembershipTrackPairRow {
                release_mbid: GOOD_RELEASE.to_string(),
                recording_mbid: "not-a-uuid".to_string(),
            },
            MembershipTrackPairRow {
                release_mbid: "not-a-uuid".to_string(),
                recording_mbid: GOOD_MBID.to_string(),
            },
        ];
        let pairs = member_pair_arrays(&rows);
        assert_eq!(
            pairs,
            vec![(GOOD_RELEASE.to_string(), GOOD_MBID.to_string())]
        );
        let (releases, recordings) = member_pair_columns(&pairs);
        assert_eq!(releases, vec![GOOD_RELEASE.to_string()]);
        assert_eq!(recordings, vec![GOOD_MBID.to_string()]);
        assert_eq!(
            member_pair_columns(&[]),
            (Vec::<String>::new(), Vec::<String>::new()),
            "no pairs bind two empty arrays (zero mirror rows)"
        );
        let member = TrackDbRow {
            release_mbid: GOOD_RELEASE.to_ascii_uppercase(),
            recording_mbid: GOOD_MBID_UPPER.to_string(),
            title: "Member".to_string(),
            duration_ms: None,
            medium_no: Some(1),
            track_no: Some(1),
            release_title: "Release".to_string(),
            artist_mbid: None,
            artist_name: None,
        };
        let cross_release = TrackDbRow {
            release_mbid: "bbbbbbbb-1111-2222-3333-444444444444".to_string(),
            recording_mbid: GOOD_MBID.to_string(),
            ..member.clone()
        };
        assert_eq!(
            retain_member_track_occurrences(vec![member.clone(), cross_release], &pairs),
            vec![member],
            "same recording on another release is a different occurrence"
        );
    }

    #[test]
    fn enrichment_key_normalizes_case_and_rejects_poison() {
        assert_eq!(
            enrichment_key(GOOD_MBID_UPPER),
            Some(GOOD_MBID.to_string()),
            "uppercase hex must meet lowercase mirror output on one key"
        );
        assert_eq!(enrichment_key(GOOD_MBID), Some(GOOD_MBID.to_string()));
        for bad in ["not-a-uuid", "", "../../etc/passwd", "job-1"] {
            assert_eq!(enrichment_key(bad), None, "{bad:?} must match nothing");
        }
    }

    fn page_row(job: &str, release: Option<&str>, rec: Option<&str>, ord: i64) -> LibraryPageRow {
        LibraryPageRow {
            job_id: job.to_string(),
            release_mbid: release.map(str::to_string),
            recording_mbids: rec.map(|m| vec![m.to_string()]).unwrap_or_default(),
            recording_mbid: rec.map(str::to_string),
            recording_ord: ord,
            recording_job_match: false,
        }
    }

    fn assembled_fixtures() -> Vec<LibraryDbRow> {
        let page = vec![
            page_row("job-1", Some(GOOD_RELEASE), Some(GOOD_MBID), 1),
            page_row(
                "job-2",
                Some(&GOOD_RELEASE.to_ascii_uppercase()),
                Some(GOOD_MBID_UPPER),
                1,
            ),
            page_row(
                "job-3",
                Some("bbbbbbbb-1111-2222-3333-444444444444"),
                Some("99999999-1111-2222-3333-444444444444"),
                1,
            ),
            page_row("job-4", Some("not-a-uuid"), Some("also-not-a-uuid"), 1),
            page_row("job-9", None, None, 0),
        ];
        let recordings = vec![LibraryRecordingHit {
            recording_mbid: GOOD_MBID.to_string(),
            title: Some("Blue Monday".to_string()),
            duration_ms: Some(420_000),
        }];
        let tracks = vec![
            LibraryTrackHit {
                release_mbid: GOOD_RELEASE.to_string(),
                recording_mbid: GOOD_MBID.to_string(),
                medium_no: Some(1),
                track_no: Some(3),
                artist_mbid: None,
                artist_name: None,
            },
            LibraryTrackHit {
                release_mbid: "bbbbbbbb-1111-2222-3333-444444444444".to_string(),
                recording_mbid: GOOD_MBID.to_string(),
                medium_no: Some(2),
                track_no: Some(7),
                artist_mbid: None,
                artist_name: None,
            },
        ];
        let releases = vec![LibraryReleaseHit {
            performers: None,
            release_mbid: GOOD_RELEASE.to_string(),
            title: Some("Power, Corruption & Lies".to_string()),
            artist_mbid: Some("artist-artist-artist-artist-artist00".to_string()),
            artist_name: Some("New Order".to_string()),
        }];
        assemble_library_rows(&page, &recordings, &tracks, &releases)
    }

    #[test]
    fn assemble_library_rows_preserves_order_and_enriches_exact_pairs() {
        let rows = assembled_fixtures();
        assert_eq!(rows.len(), 5);
        let jobs: Vec<&str> = rows.iter().map(|row| row.job_id.as_str()).collect();
        assert_eq!(jobs, vec!["job-1", "job-2", "job-3", "job-4", "job-9"]);
        let matched = &rows[0];
        assert_eq!(matched.recording_mbid.as_deref(), Some(GOOD_MBID));
        assert_eq!(matched.recording_title.as_deref(), Some("Blue Monday"));
        assert_eq!(matched.duration_ms, Some(420_000));
        assert_eq!((matched.medium_no, matched.track_no), (Some(1), Some(3)));
        assert_eq!(
            matched.release_title.as_deref(),
            Some("Power, Corruption & Lies")
        );
        assert_eq!(matched.artist_name.as_deref(), Some("New Order"));
        let upper = &rows[1];
        assert_eq!(upper.recording_title.as_deref(), Some("Blue Monday"));
        assert_eq!((upper.medium_no, upper.track_no), (Some(1), Some(3)));
        assert_eq!(upper.artist_name.as_deref(), Some("New Order"));
        let unknown = &rows[2];
        assert_eq!(
            unknown.recording_mbid.as_deref(),
            Some("99999999-1111-2222-3333-444444444444")
        );
        assert_eq!(unknown.recording_title, None);
        assert_eq!(unknown.medium_no, None);
        assert_eq!(unknown.release_title, None);
        let poisoned = &rows[3];
        assert_eq!(poisoned.recording_mbid.as_deref(), Some("also-not-a-uuid"));
        assert_eq!(poisoned.recording_title, None);
        assert_eq!(poisoned.release_title, None);
        let unmatched = &rows[4];
        assert_eq!(unmatched.recording_mbid, None);
        assert_eq!(unmatched.recording_ord, 0);
        assert!(unmatched.recording_mbids.is_empty());
        let mut exact_job = upper.clone();
        exact_job.recording_job_match = true;
        let mut unmatched = unmatched.clone();
        unmatched.job_id = GOOD_MBID_UPPER.to_owned();
        let rows = [upper, &exact_job, &unmatched, poisoned];
        let exact = Some(GOOD_MBID_UPPER);
        for (row, id) in rows.into_iter().zip([Some(GOOD_MBID), exact, exact, None]) {
            let json = serde_json::to_value(library_entry(row)).unwrap();
            assert_eq!(json.get("like_target_id"), Some(&serde_json::json!(id)));
        }
    }

    #[test]
    fn assemble_library_rows_deals_repeated_recordings_in_album_order() {
        let page = vec![
            page_row("job-1", Some(GOOD_RELEASE), Some(GOOD_MBID), 1),
            page_row("job-1", Some(GOOD_RELEASE), Some(GOOD_MBID), 2),
            page_row("job-1", Some(GOOD_RELEASE), Some(GOOD_MBID), 3),
        ];
        let tracks = vec![
            LibraryTrackHit {
                release_mbid: GOOD_RELEASE.to_string(),
                recording_mbid: GOOD_MBID.to_string(),
                medium_no: Some(1),
                track_no: Some(10),
                artist_mbid: None,
                artist_name: None,
            },
            LibraryTrackHit {
                release_mbid: GOOD_RELEASE.to_string(),
                recording_mbid: GOOD_MBID.to_string(),
                medium_no: Some(1),
                track_no: Some(1),
                artist_mbid: None,
                artist_name: None,
            },
        ];
        let rows = assemble_library_rows(&page, &[], &tracks, &[]);
        assert_eq!(rows.len(), 3);
        let positions: Vec<(Option<i16>, Option<i16>)> = rows
            .iter()
            .map(|row| (row.medium_no, row.track_no))
            .collect();
        assert_eq!(
            positions,
            vec![(Some(1), Some(1)), (Some(1), Some(10)), (Some(1), Some(10))]
        );
    }

    #[test]
    fn assemble_library_rows_shares_canonical_position_across_jobs() {
        let page = vec![
            page_row("job-1", Some(GOOD_RELEASE), Some(GOOD_MBID), 1),
            page_row("job-2", Some(GOOD_RELEASE), Some(GOOD_MBID), 1),
        ];
        let tracks = vec![
            LibraryTrackHit {
                release_mbid: GOOD_RELEASE.to_string(),
                recording_mbid: GOOD_MBID.to_string(),
                medium_no: Some(1),
                track_no: Some(10),
                artist_mbid: None,
                artist_name: None,
            },
            LibraryTrackHit {
                release_mbid: GOOD_RELEASE.to_string(),
                recording_mbid: GOOD_MBID.to_string(),
                medium_no: Some(1),
                track_no: Some(1),
                artist_mbid: None,
                artist_name: None,
            },
        ];
        let rows = assemble_library_rows(&page, &[], &tracks, &[]);
        assert_eq!(rows.len(), 2);
        let positions: Vec<(Option<i16>, Option<i16>)> = rows
            .iter()
            .map(|row| (row.medium_no, row.track_no))
            .collect();
        assert_eq!(positions, vec![(Some(1), Some(1)), (Some(1), Some(1))]);
    }

    #[test]
    fn assemble_library_rows_needs_both_pair_halves_for_positions() {
        let page = vec![page_row("job-5", Some("not-a-uuid"), Some(GOOD_MBID), 1)];
        let recordings = vec![LibraryRecordingHit {
            recording_mbid: GOOD_MBID.to_string(),
            title: Some("Blue Monday".to_string()),
            duration_ms: Some(420_000),
        }];
        let tracks = vec![LibraryTrackHit {
            release_mbid: GOOD_RELEASE.to_string(),
            recording_mbid: GOOD_MBID.to_string(),
            medium_no: Some(1),
            track_no: Some(3),
            artist_mbid: None,
            artist_name: None,
        }];
        let rows = assemble_library_rows(&page, &recordings, &tracks, &[]);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].recording_title.as_deref(), Some("Blue Monday"));
        assert_eq!(rows[0].medium_no, None);
        assert_eq!(rows[0].release_title, None);
    }

    fn occurrence(release: u8, medium: i16, track: i16) -> TrackDbRow {
        TrackDbRow {
            release_mbid: format!("{release:08x}-0000-4000-8000-00000000abcd"),
            recording_mbid: format!(
                "{:08x}-1111-4111-8111-111111111111",
                u32::from(release) * 1000 + track as u32
            ),
            title: format!("t{release}-{medium}-{track}"),
            duration_ms: Some(1),
            medium_no: Some(medium),
            track_no: Some(track),
            release_title: "r".into(),
            artist_mbid: None,
            artist_name: None,
        }
    }

    #[test]
    fn track_cursor_round_trips_and_has_one_spelling() {
        let cursor = TrackCursor::after(&occurrence(7, 2, 11)).unwrap();
        assert_eq!(TrackCursor::decode(&cursor.encode()), Some(cursor.clone()));
        let upper = crate::b64::encode(
            format!("t1:{}:2:11", cursor.release_mbid.to_ascii_uppercase()).as_bytes(),
        );
        let release = &cursor.release_mbid;
        for forged in [
            String::new(),
            "not base64!".into(),
            upper,
            crate::b64::encode(format!("t2:{release}:2:11").as_bytes()),
            crate::b64::encode(format!("t1:{release}:02:11").as_bytes()),
            crate::b64::encode(format!("t1:{release}:+2:11").as_bytes()),
            crate::b64::encode(format!("t1:{release}:-1:11").as_bytes()),
            crate::b64::encode(format!("t1:{release}:2:11:9").as_bytes()),
            crate::b64::encode(format!("t1:{release}:2").as_bytes()),
            crate::b64::encode(b"t1:not-an-mbid:2:11"),
            crate::b64::encode(format!("t1:{release}:2:99999").as_bytes()),
            format!("{}=", cursor.encode()),
        ] {
            assert_eq!(TrackCursor::decode(&forged), None, "{forged}");
        }
    }

    #[test]
    fn tracks_query_accepts_only_cursor_and_bounded_limit() {
        let cursor = TrackCursor::after(&occurrence(1, 1, 1)).unwrap();
        let wire = cursor.encode();
        assert_eq!(
            parse_tracks_query(""),
            Some(TracksQuery {
                cursor: None,
                limit: CATALOGUE_MAX_PAGE_SIZE
            })
        );
        assert_eq!(
            parse_tracks_query("limit=1"),
            Some(TracksQuery {
                cursor: None,
                limit: 1
            })
        );
        assert_eq!(
            parse_tracks_query(&format!("cursor={wire}&limit=100")),
            Some(TracksQuery {
                cursor: Some(cursor.clone()),
                limit: 100
            })
        );
        assert_eq!(
            parse_tracks_query(&format!("cursor={wire}")),
            Some(TracksQuery {
                cursor: Some(cursor),
                limit: CATALOGUE_MAX_PAGE_SIZE
            })
        );
        for bad in [
            "limit=0".to_string(),
            "limit=101".into(),
            "limit=".into(),
            "limit=-1".into(),
            "limit=1e2".into(),
            "limit=0001".into(),
            "limit=1&limit=2".into(),
            format!("cursor={wire}&cursor={wire}"),
            "cursor=".into(),
            "cursor=abc".into(),
            "page=2".into(),
            "limit".into(),
            "limit=2&".into(),
            "&".into(),
        ] {
            assert_eq!(parse_tracks_query(&bad), None, "{bad}");
        }
    }

    #[test]
    fn repeated_pages_return_each_key_once_in_order() {
        let keys = [
            (9, 1, 4),
            (3, 2, 1),
            (3, 1, 2),
            (5, 1, 1),
            (3, 1, 1),
            (3, 1, 2),
        ];
        let rows: Vec<TrackDbRow> = keys
            .iter()
            .map(|(r, m, t)| occurrence(*r, *m, *t))
            .collect();
        let mut want: Vec<TrackCursor> = rows
            .iter()
            .map(|r| TrackCursor::after(r).unwrap())
            .collect();
        want.sort();
        want.dedup();
        for limit in [1, 2, want.len(), want.len() - 1] {
            let (mut seen, mut cursor) = (Vec::new(), None);
            loop {
                let page = page_tracks(rows.clone(), cursor.as_ref(), limit).unwrap();
                assert!(page.rows.len() <= limit);
                let last = page.rows.last().map(|r| TrackCursor::after(r).unwrap());
                seen.extend(page.rows.iter().map(|r| TrackCursor::after(r).unwrap()));
                match page.next {
                    Some(next) => {
                        assert_eq!(
                            Some(&next),
                            last.as_ref(),
                            "cursor is the last returned key"
                        );
                        cursor = Some(next);
                    }
                    None => break,
                }
            }
            assert_eq!(seen, want, "limit {limit}");
        }
        let two: Vec<TrackDbRow> = rows[..2].to_vec();
        assert_eq!(cut_track_page(two.clone(), 2).unwrap().next, None);
        assert!(cut_track_page(two, 1).unwrap().next.is_some());
    }

    #[test]
    fn first_member_occurrence_picks_the_lowest_key_of_that_recording() {
        let mut late = occurrence(9, 1, 1);
        let mut early = occurrence(4, 2, 3);
        let other = occurrence(2, 1, 1);
        let recording = "abcdef01-1111-4111-8111-111111111111";
        late.recording_mbid = recording.into();
        early.recording_mbid = recording.to_ascii_uppercase();
        let rows = vec![late, early.clone(), other];
        assert_eq!(
            first_member_occurrence(rows.clone(), recording),
            Some(early)
        );
        assert_eq!(
            first_member_occurrence(rows, "00000000-0000-4000-8000-000000000000"),
            None
        );
    }

    #[test]
    fn page_statements_keep_the_keyset_and_member_rules() {
        let page = tracks_page_statement(TrackTitles::Printed);
        assert!(page.contains("unnest($1::uuid[], $2::uuid[])"));
        assert!(page.contains(
            "(t.release_mbid, t.medium_no, t.track_no) > ($3::text::uuid, $4::int2, $5::int2)"
        ));
        assert!(page
            .contains("ORDER BY t.release_mbid ASC, t.medium_no ASC, t.track_no ASC LIMIT $6) t"));
        assert!(page.ends_with("ORDER BY t.release_mbid ASC, t.medium_no ASC, t.track_no ASC"));
        assert!(!page.contains("user_id") && !page.contains("caa_url"));
        let batch = catalogue_member_pair_batch_statement();
        assert!(batch.contains("(l.user_id = $1 OR l.user_id IS NULL)"));
        assert!(batch.contains("COLLATE \"C\" >= $2) ORDER BY 1 LIMIT $3) "));
        assert!(batch.find("LIMIT $3").unwrap() < batch.find("unnest").unwrap());
        assert!(!batch.contains("mb_"));
        let skip = after_release("AAAAAAAA-0000-4000-8000-000000000000").unwrap();
        assert_eq!(skip.release_mbid, "aaaaaaaa-0000-4000-8000-000000000000");
        assert_eq!(TrackCursor::decode(&skip.encode()), Some(skip.clone()));
        assert!(after_release("not-an-mbid").is_none());
        let member = catalogue_member_recording_pairs_statement();
        assert!(member.contains("(l.user_id = $1 OR l.user_id IS NULL) AND"));
        assert!(!member.contains("mb_"));
    }
}
