//! A PR preview's music source: two CC0 tones in process, armed only by [`test_source_armed`].
//! Each step is unproven for integration with the real source; production never arms it.

use nntune_music_source::link::MAX_LINK_LIFETIME_S;
use nntune_music_source::{
    FetchJob, FetchKind, FetchRequest, FileId, JobFile, JobId, JobState, MusicSource,
    MusicSourceError, SearchQuery, SignedLink, SourceId, SourceTrack, Upc,
};

use super::music_fixture::{TONE_A, TONE_B};

const SWITCH_VALUE: &str = "cc0-tones";
/// Never resolves: the `.invalid` TLD is reserved. A download of it is served
/// from [`BUCKET`] by [`marker_object`], never fetched.
pub(crate) const MARKER_ORIGIN: &str = "https://test-audio.invalid";

const ARTIST: &str = "Preview Quartet";
const ALBUM: &str = "Low Tide";
const ALBUM_ID: &str = "tones-low-tide";
/// Fake like the preview catalogue's own barcode; it names no real product.
const ALBUM_UPC: &str = "00000000000117";
/// Both tones' length, as they decode: 617,400 samples at 44.1 kHz. The
/// preview catalogue lists both recordings at it (site_catalogue.py), because
/// matching and placement hold a delivery to the catalogue's length.
const TONE_MS: u32 = 14_000;

struct Tone {
    object: &'static str,
    source_id: &'static str,
    title: &'static str,
    track: u32,
    fixture: (usize, &'static str),
}

/// The Low Tide single's two tracks, in catalogue order.
const TONES: [Tone; 2] = [
    Tone {
        object: "tone-a.flac",
        source_id: "tone-a",
        title: "Low Tide",
        track: 1,
        fixture: TONE_A,
    },
    Tone {
        object: "tone-b.flac",
        source_id: "tone-b",
        title: "Low Tide Edit",
        track: 2,
        fixture: TONE_B,
    },
];

/// True only for a preview test site: its own origin parses as a preview,
/// equals the app origin, and production's programmatic-ingest flag is absent.
pub(crate) fn preview_armed(
    test_site_origin: Option<&str>,
    rp_origin: Option<&str>,
    production_flag: Option<&str>,
) -> bool {
    test_site_origin.is_some_and(|site| {
        crate::ingest_session_http::preview_site(site).is_some()
            && rp_origin == Some(site)
            && production_flag.is_none()
    })
}

/// True only for a preview test site whose switch names the tones. Anything
/// else leaves the live source in charge.
pub(crate) fn test_source_armed(
    test_site_origin: Option<&str>,
    rp_origin: Option<&str>,
    switch: Option<&str>,
    production_flag: Option<&str>,
) -> bool {
    switch == Some(SWITCH_VALUE) && preview_armed(test_site_origin, rp_origin, production_flag)
}

/// The bucket object a marker link names; any other URL names none.
pub(crate) fn marker_object(url: &str) -> Option<&'static str> {
    let name = url.strip_prefix(MARKER_ORIGIN)?.strip_prefix('/')?;
    TONES.iter().find(|t| t.object == name).map(|t| t.object)
}

/// The bucket object a preview reference link names: a plain `.flac` name
/// under `references/`, where only the deploy's generated set is stored.
/// Any other URL, a tone's included, names none.
pub(crate) fn reference_object(url: &str) -> Option<&str> {
    let key = url.strip_prefix(MARKER_ORIGIN)?.strip_prefix('/')?;
    let name = key.strip_prefix("references/")?.strip_suffix(".flac")?;
    let plain = name
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-');
    (plain && (1..=96).contains(&name.len())).then_some(key)
}

fn fold(text: &str) -> String {
    let lower = text.to_lowercase();
    lower.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn track_of(tone: &Tone) -> Result<SourceTrack, MusicSourceError> {
    Ok(SourceTrack {
        source_id: SourceId::parse(tone.source_id)?,
        album_source_id: Some(SourceId::parse(ALBUM_ID)?),
        isrc: None,
        upc: Some(Upc::parse(ALBUM_UPC)?),
        artist: ARTIST.to_owned(),
        title: tone.title.to_owned(),
        album: Some(ALBUM.to_owned()),
        disc_number: Some(1),
        track_number: Some(tone.track),
        duration_ms: Some(TONE_MS),
    })
}

fn file_of(tone: &Tone) -> Result<JobFile, MusicSourceError> {
    Ok(JobFile {
        file_id: FileId::parse(tone.object)?,
        isrc: None,
        upc: None,
        disc_number: Some(1),
        track_number: Some(tone.track),
        duration_ms: Some(TONE_MS),
        bytes: Some(tone.fixture.0 as u64),
        sha256: Some(tone.fixture.1.to_owned()),
    })
}

/// A job id carries its kind and item, so the source holds no state.
fn job_id(kind: FetchKind, source_id: &SourceId) -> Result<JobId, MusicSourceError> {
    JobId::parse(&format!("tt-{}-{source_id}", kind.as_str()))
}

fn files_of(kind: FetchKind, source_id: &SourceId) -> Result<Vec<JobFile>, MusicSourceError> {
    let wanted = |tone: &&Tone| match kind {
        FetchKind::Album => source_id.as_str() == ALBUM_ID,
        FetchKind::Track => source_id.as_str() == tone.source_id,
    };
    let files: Vec<_> = TONES
        .iter()
        .filter(wanted)
        .map(file_of)
        .collect::<Result<_, _>>()?;
    match files.is_empty() {
        true => Err(MusicSourceError::NotFound),
        false => Ok(files),
    }
}

fn finished(kind: FetchKind, source_id: &SourceId) -> Result<FetchJob, MusicSourceError> {
    Ok(FetchJob {
        job_id: job_id(kind, source_id)?,
        kind,
        source_id: source_id.clone(),
        state: JobState::Completed {
            files: files_of(kind, source_id)?,
        },
    })
}

pub(crate) struct TestToneSource;

impl MusicSource for TestToneSource {
    /// A hit for the Low Tide single's artist with either track title, or for its
    /// barcode (both tracks). Anything else is a normal no-hit, so a request for
    /// it ends as not on the source.
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SourceTrack>, MusicSourceError> {
        let hits: Vec<&Tone> = match query {
            SearchQuery::Upc(upc) if upc.same_product(ALBUM_UPC) => TONES.iter().collect(),
            SearchQuery::ArtistTitle { artist, title } if fold(artist) == fold(ARTIST) => TONES
                .iter()
                .filter(|t| fold(t.title) == fold(title))
                .collect(),
            _ => Vec::new(),
        };
        hits.into_iter().map(track_of).collect()
    }

    async fn start_fetch(&self, request: &FetchRequest) -> Result<FetchJob, MusicSourceError> {
        finished(request.kind, &request.source_id)
    }

    async fn job_status(&self, job: &JobId) -> Result<FetchJob, MusicSourceError> {
        let rest = job.as_str().strip_prefix("tt-");
        let (kind, id) = rest
            .and_then(|r| r.split_once('-'))
            .ok_or(MusicSourceError::NotFound)?;
        let kind = match kind {
            "track" => FetchKind::Track,
            "album" => FetchKind::Album,
            _ => return Err(MusicSourceError::NotFound),
        };
        finished(kind, &SourceId::parse(id)?)
    }

    async fn signed_link(
        &self,
        job: &JobId,
        file: &FileId,
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, MusicSourceError> {
        let now_unix = now_unix();
        let JobState::Completed { files } = self.job_status(job).await?.state else {
            return Err(MusicSourceError::NotFound);
        };
        if !files.iter().any(|f| &f.file_id == file) {
            return Err(MusicSourceError::NotFound);
        }
        Ok(SignedLink {
            url: format!("{MARKER_ORIGIN}/{file}"),
            expires_at_unix: now_unix + MAX_LINK_LIFETIME_S / 2,
        })
    }
}

#[cfg(test)]
mod tests {
    use nntune_music_source::{Isrc, MusicSourceConfig};

    use super::*;

    const SITE: &str = "https://ts-nntunev2-pr123-web.example-sub.workers.dev";

    fn armed(
        site: Option<&str>,
        rp: Option<&str>,
        switch: Option<&str>,
        prod: Option<&str>,
    ) -> bool {
        test_source_armed(site, rp, switch, prod)
    }

    #[test]
    fn a_preview_arms_the_tones_only_with_every_condition_met() {
        assert!(armed(Some(SITE), Some(SITE), Some("cc0-tones"), None));
        assert!(!armed(Some(SITE), Some(SITE), Some("cc0-tones"), Some("1")));
        assert!(!armed(Some(SITE), Some(SITE), Some("cc0-tones"), Some("")));
        for switch in [
            None,
            Some(""),
            Some("1"),
            Some("CC0-TONES"),
            Some("cc0-tones "),
        ] {
            assert!(!armed(Some(SITE), Some(SITE), switch, None), "{switch:?}");
        }
        let other = "https://ts-nntunev2-pr124-web.example-sub.workers.dev";
        assert!(!armed(Some(SITE), Some(other), Some("cc0-tones"), None));
        assert!(!armed(Some(SITE), None, Some("cc0-tones"), None));
    }

    #[test]
    fn a_preview_on_its_own_source_is_still_a_preview_and_production_never_is() {
        assert!(preview_armed(Some(SITE), Some(SITE), None));
        assert!(!preview_armed(Some(SITE), Some(SITE), Some("1")));
        let other = "https://ts-nntunev2-pr124-web.example-sub.workers.dev";
        assert!(!preview_armed(Some(SITE), Some(other), None));
        assert!(!preview_armed(None, Some("https://nntune.com"), None));
        let prod = "https://nntune.com";
        assert!(!preview_armed(Some(prod), Some(prod), None));
    }

    #[test]
    fn production_and_non_preview_origins_never_arm_the_tones() {
        let prod = "https://nntune.com";
        for switch in [None, Some("cc0-tones")] {
            assert!(!armed(None, Some(prod), switch, None));
            assert!(!armed(None, Some(prod), switch, Some("1")));
            assert!(!armed(Some(prod), Some(prod), switch, None));
        }
        for site in [
            "https://nntune.com",
            "http://ts-nntunev2-pr123-web.example-sub.workers.dev",
            "https://ts-nntunev2-pr123-web.example-sub.workers.dev.evil.com",
            "https://ts-nntunev2-prx-web.example-sub.workers.dev",
            "https://ts-nntunev2-pr123-api.example-sub.workers.dev",
            "",
        ] {
            assert!(
                !armed(Some(site), Some(site), Some("cc0-tones"), None),
                "{site}"
            );
        }
    }

    fn artist_title(title: &str) -> SearchQuery {
        SearchQuery::artist_title("preview  QUARTET", title).unwrap()
    }

    #[tokio::test]
    async fn a_known_track_is_a_hit_and_anything_else_is_no_hit() {
        let hit = TestToneSource
            .search(&artist_title("Low Tide"))
            .await
            .unwrap();
        assert_eq!(hit.len(), 1);
        assert_eq!(hit[0].source_id.as_str(), "tone-a");
        let edit = TestToneSource
            .search(&artist_title("low tide edit"))
            .await
            .unwrap();
        assert_eq!(edit[0].source_id.as_str(), "tone-b");
        let upc = SearchQuery::Upc(Upc::parse("00000000000117").unwrap());
        assert_eq!(TestToneSource.search(&upc).await.unwrap().len(), 2);
        let stranger = SearchQuery::artist_title("Nobody", "Low Tide").unwrap();
        let isrc = SearchQuery::Isrc(Isrc::parse("USRC17607839").unwrap());
        let other_upc = SearchQuery::Upc(Upc::parse("00000000000042").unwrap());
        for none in [artist_title("Dawn"), stranger, isrc, other_upc] {
            assert!(TestToneSource.search(&none).await.unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn the_album_job_completes_at_once_with_the_tone_sizes_and_digests() {
        let request = FetchRequest {
            kind: FetchKind::Album,
            source_id: SourceId::parse(ALBUM_ID).unwrap(),
            client_ref: SourceId::parse("request-1").unwrap(),
            callback_url: None,
            live: true,
        };
        let started = TestToneSource.start_fetch(&request).await.unwrap();
        assert_eq!(
            TestToneSource.job_status(&started.job_id).await.unwrap(),
            started
        );
        let JobState::Completed { files } = started.state else {
            panic!("not complete");
        };
        let shown: Vec<_> = files
            .iter()
            .map(|f| (f.track_number, f.bytes, f.sha256.as_deref()))
            .collect();
        assert_eq!(
            shown,
            [
                (Some(1), Some(TONE_A.0 as u64), Some(TONE_A.1)),
                (Some(2), Some(TONE_B.0 as u64), Some(TONE_B.1)),
            ]
        );
        let unknown = FetchRequest {
            source_id: SourceId::parse("elsewhere").unwrap(),
            ..request
        };
        assert_eq!(
            TestToneSource.start_fetch(&unknown).await.unwrap_err(),
            MusicSourceError::NotFound
        );
    }

    #[test]
    fn each_tone_is_as_long_as_the_source_reports() {
        for bytes in [
            include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-a.flac")
                .as_slice(),
            include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-b.flac")
                .as_slice(),
        ] {
            let audio = super::super::fixtures::decoded_flac(bytes);
            let ms = audio.samples * 1000 / u64::from(audio.sample_rate);
            assert_eq!(ms, u64::from(TONE_MS));
        }
    }

    #[tokio::test]
    async fn links_are_usable_marker_urls_for_files_of_the_job_only() {
        let source_id = SourceId::parse("tone-b").unwrap();
        let job = job_id(FetchKind::Track, &source_id).unwrap();
        let now = || 1_000_000;
        let link = |file: &str| {
            let file = FileId::parse(file).unwrap();
            let job = job.clone();
            async move { TestToneSource.signed_link(&job, &file, &now).await }
        };
        let granted = link("tone-b.flac").await.unwrap();
        assert!(granted.is_usable(1_000_000) && granted.is_usable(1_000_000 + 120));
        assert_eq!(marker_object(&granted.url), Some("tone-b.flac"));
        assert!(link("tone-a.flac").await.is_err());
        let gone = JobId::parse("tt-track-nothing").unwrap();
        let file = FileId::parse("tone-a.flac").unwrap();
        assert!(TestToneSource
            .signed_link(&gone, &file, &now)
            .await
            .is_err());
    }

    #[test]
    fn only_the_two_marker_links_name_an_object() {
        let url = |name: &str| format!("{MARKER_ORIGIN}/{name}");
        assert_eq!(marker_object(&url("tone-a.flac")), Some("tone-a.flac"));
        assert_eq!(marker_object(&url("tone-b.flac")), Some("tone-b.flac"));
        for refused in [
            url("tone-c.flac"),
            url("../tone-a.flac"),
            url("tone-a.flac?x=1"),
            url(""),
            "https://source.example.com/tone-a.flac".to_owned(),
            "https://test-audio.invalid.evil.com/tone-a.flac".to_owned(),
            "http://test-audio.invalid/tone-a.flac".to_owned(),
        ] {
            assert_eq!(marker_object(&refused), None, "{refused}");
        }
    }

    #[test]
    fn only_a_plain_name_under_references_names_a_reference() {
        let url = |key: &str| format!("{MARKER_ORIGIN}/{key}");
        let key = "references/small-hours-1-1-1.flac";
        assert_eq!(reference_object(&url(key)), Some(key));
        for refused in [
            url("tone-a.flac"),
            url("references/.flac"),
            url("references/../tone-a.flac"),
            url("references/a/b.flac"),
            url("references/Creek.flac"),
            url("references/creek.flac?x=1"),
            url("references/creek.wav"),
            url(&format!("references/{}.flac", "a".repeat(97))),
            format!("https://masters.example.com/{key}"),
            format!("https://test-audio.invalid.evil.com/{key}"),
            format!("http://test-audio.invalid/{key}"),
        ] {
            assert_eq!(reference_object(&refused), None, "{refused}");
        }
        assert_eq!(marker_object(&url(key)), None);
    }

    #[test]
    fn the_handoff_accepts_a_marker_link_against_the_marker_origin() {
        let config = MusicSourceConfig::from_settings(MARKER_ORIGIN, SWITCH_VALUE).unwrap();
        let link = SignedLink {
            url: format!("{MARKER_ORIGIN}/tone-a.flac"),
            expires_at_unix: 1_000_300,
        };
        let request = super::super::download_request(&config, &link, 1_000_000).unwrap();
        assert_eq!(marker_object(&request.url), Some("tone-a.flac"));
    }
}
