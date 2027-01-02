use serde::Deserialize;

const MAX_WINDOW_SECS: u64 = 1800;
pub(super) const TONE_A: (usize, &str) = (
    177_175,
    "c935d3368a1f2f22ca87b8ccfa6b9facae070e6e07be1e16abff513835a5f259",
);
pub(super) const TONE_B: (usize, &str) = (
    176_198,
    "282e10c51971566914e576c6f562ab02226186bad3a591174ec1d4f35f732f37",
);

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) const PATH: &str = "/v1/admin/music-fixture/upload";
#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub(crate) const BODY_CAP: usize = if TONE_A.0 > TONE_B.0 {
    TONE_A.0
} else {
    TONE_B.0
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub(crate) owner: String,
    expires_at: u64,
    tracks: [Track; 2],
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Track {
    release: String,
    recording: String,
    disc: i32,
    track: i32,
    title: String,
    artist: String,
    album: String,
}

fn positive_number(value: i32) -> bool {
    (1..=999).contains(&value)
}

fn title(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 160 && !value.chars().any(char::is_control)
}

fn uuid(value: &str) -> bool {
    crate::meter_sink::is_uuid_shaped(value) && !value.bytes().any(|byte| byte.is_ascii_uppercase())
}

fn plan(raw: &str, now: u64) -> Option<Plan> {
    if raw.len() > 4096 {
        return None;
    }
    let plan: Plan = serde_json::from_str(raw).ok()?;
    let [a, b] = &plan.tracks;
    (crate::ledger::is_valid_key_field(&plan.owner, 128)
        && (1..=MAX_WINDOW_SECS).contains(&plan.expires_at.saturating_sub(now))
        && a.recording != b.recording
        && (a.release.as_str(), a.disc, a.track) != (b.release.as_str(), b.disc, b.track)
        && plan.tracks.iter().all(|track| {
            uuid(&track.release)
                && uuid(&track.recording)
                && positive_number(track.disc)
                && positive_number(track.track)
                && [&track.title, &track.artist, &track.album]
                    .into_iter()
                    .all(|value| title(value))
        }))
    .then_some(plan)
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
impl Plan {
    pub(crate) fn load(
        env: &worker::Env,
        config: &crate::handlers::Config,
        now: u64,
    ) -> Option<Self> {
        use crate::ingest_session_stage_policy::worker::secret;
        let armed = |name| env.var(name).ok().is_some_and(|var| var.to_string() == "1");
        if config.origin != "https://nntune.com"
            || !armed("MUSIC_P1_FIXTURE_ENABLED")
            || armed(crate::music_source_runtime::FLAG_VAR)
            || config.headless_playback
        {
            return None;
        }
        plan(&secret(env, "MUSIC_P1_FIXTURE_PLAN")?, now)
    }

    pub(crate) async fn publish(
        &self,
        env: &worker::Env,
        body: Vec<u8>,
    ) -> Result<(), crate::handlers::Response> {
        use crate::handlers::{invalid_request, not_found, unavailable};
        use crate::request_fulfilment::{
            runtime_ingest::{ProgrammaticSink, Tags},
            stored_import, VerifiedFile,
        };
        use sha2::{Digest, Sha256};

        if super::runtime_ingest::clock() >= self.expires_at {
            return Err(not_found());
        }
        let digest = super::pull::hex(&Sha256::digest(&body));
        let index = [TONE_A, TONE_B]
            .iter()
            .position(|(bytes, sha)| body.len() == *bytes && digest == *sha)
            .ok_or_else(invalid_request)?;
        let track = &self.tracks[index];
        let ticket = format!("music-p1-{}", track.recording);
        let sink = ProgrammaticSink::connect(env, &self.owner)
            .await
            .map_err(|_| unavailable())?;
        if sink
            .status(&ticket)
            .await
            .map_err(|_| unavailable())?
            .is_some()
        {
            return Ok(());
        }
        let tags = Tags {
            release: track.release.clone(),
            recording: track.recording.clone(),
            disc: track.disc,
            track: track.track,
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
        };
        let received = VerifiedFile {
            bytes: body.len() as u64,
            sha256: digest,
        };
        let chunks = || futures_util::stream::iter([Ok(body.clone())]);
        let import = stored_import::import(chunks(), &received).await;
        let import = import.map_err(|_| invalid_request())?;
        let stored = stored_import::stored_digest(chunks(), &import.storage).await;
        let imported = stored_import::Imported {
            received,
            stored: stored.map_err(|_| invalid_request())?,
            import,
            proof: None,
        };
        sink.ingest(&ticket, &tags, &imported, async || Ok(chunks()))
            .await
            .map(drop)
            .map_err(|_| unavailable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use sha2::{Digest, Sha256};

    #[test]
    fn protected_plan_binds_two_distinct_cc0_fixtures_to_a_short_window() {
        let track = |recording, number| {
            json!({
                "release": "00000000-0000-4000-8000-000000000001",
                "recording": recording, "disc": 1, "track": number,
                "title": "Synthetic tone", "artist": "NNTune", "album": "Acceptance"
            })
        };
        let a = track("00000000-0000-4000-8000-000000000002", 1);
        let b = track("00000000-0000-4000-8000-000000000003", 2);
        let raw = |expires, second| {
            json!({"owner":"fixture-owner", "expires_at":expires, "tracks":[a,second]}).to_string()
        };
        assert_eq!(plan(&raw(1810, &b), 10).unwrap().owner, "fixture-owner");
        assert!(plan(&raw(1811, &b), 10).is_none());
        assert!(plan(&raw(10, &b), 10).is_none());
        assert!(plan(&raw(20, &a), 10).is_none());
        for (body, fixture) in [
            (
                include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-a.flac")
                    .as_slice(),
                TONE_A,
            ),
            (
                include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-b.flac")
                    .as_slice(),
                TONE_B,
            ),
        ] {
            assert_eq!(body.len(), fixture.0);
            assert_eq!(super::super::pull::hex(&Sha256::digest(body)), fixture.1);
        }
    }
}
