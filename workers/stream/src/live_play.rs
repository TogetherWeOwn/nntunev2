//! Live plays: `GET /play/{track_id}` with a `v5` grant streams the music
//! source's bytes for a track it is still downloading. This Worker verifies
//! the grant, then relays through the API service binding, which holds the
//! source key and checks the grant again. Ranges pass through untouched, so
//! the source's stable `Content-Range` total reaches the player as sent.
//! Service accounts are not metered by hours, so nothing is reported.

use crate::api_error::ApiError;
use crate::grant::{self, LiveGrant};

/// The API's relay route behind the service binding.
pub const RELAY_PATH: &str = "/internal/v1/live-play";

/// The grant for this exact track, or the refusal: `401` for a grant that
/// does not verify, `403` for a valid one naming another track.
pub fn authorize(
    token: &str,
    track_id: &str,
    secret: &[u8],
    now_unix: u64,
) -> Result<LiveGrant, ApiError> {
    let grant =
        grant::verify_live(token, secret, now_unix).map_err(|_| ApiError::unauthorized())?;
    if grant.track_id != track_id {
        return Err(ApiError::forbidden());
    }
    Ok(grant)
}

/// What the relay's status means for the player.
#[derive(Debug, PartialEq, Eq)]
pub enum Relayed {
    /// `200` or `206`: pass the body and its headers through.
    Body,
    /// A refusal in the shared envelope, with the one header it carries.
    Refuse(ApiError, Option<(&'static str, String)>),
}

pub fn relayed(status: u16, content_range: Option<&str>, retry_after: Option<&str>) -> Relayed {
    match status {
        200 | 206 => Relayed::Body,
        416 => Relayed::Refuse(
            ApiError::range_not_satisfiable(),
            content_range.map(|value| ("content-range", value.to_owned())),
        ),
        401 => Relayed::Refuse(ApiError::unauthorized(), None),
        404 => Relayed::Refuse(ApiError::not_found(), None),
        _ => Relayed::Refuse(
            ApiError::upstream_unavailable(),
            Some(("retry-after", retry_after.unwrap_or("1").to_owned())),
        ),
    }
}

/// The source's audio type, else FLAC: nothing but `audio/*` reaches the player.
pub fn content_type(upstream: Option<&str>) -> &str {
    upstream
        .filter(|value| value.len() <= 64 && value.starts_with("audio/") && value.is_ascii())
        .unwrap_or(crate::play_route::PLAY_CONTENT_TYPE)
}

#[cfg(target_arch = "wasm32")]
pub(crate) use worker_adapter::serve;

#[cfg(target_arch = "wasm32")]
mod worker_adapter {
    use worker::{
        Date, Env, Headers, Method, Request, RequestInit, RequestRedirect, Response, Result,
    };

    use super::*;
    use crate::runtime::{api_error_response, api_service};

    /// Authorize, then relay the range read and stream the answer back.
    pub(crate) async fn serve(
        req: &Request,
        env: &Env,
        track_id: &str,
        token: &str,
        secret: &str,
        trace_id: &str,
    ) -> Result<Response> {
        let now = Date::now().as_millis() / 1000;
        if let Err(error) = authorize(token, track_id, secret.as_bytes(), now) {
            return api_error_response(&error, None);
        }
        let unavailable = || api_error_response(&ApiError::upstream_unavailable(), None);
        let headers = Headers::new();
        headers.set("authorization", &format!("Bearer {token}"))?;
        headers.set(nntune_logging::TRACE_HEADER, trace_id)?;
        if let Some(range) = req.headers().get("range")? {
            headers.set("range", &range)?;
        }
        let mut init = RequestInit::new();
        init.with_method(Method::Get)
            .with_headers(headers)
            .with_redirect(RequestRedirect::Manual);
        let request = Request::new_with_init(&format!("https://nntune-api{RELAY_PATH}"), &init)?;
        let Ok(api) = api_service(env) else {
            return unavailable();
        };
        let Ok(mut upstream) = api.fetch_request(request).await else {
            return unavailable();
        };
        let header = |name| upstream.headers().get(name).ok().flatten();
        let status = upstream.status_code();
        let content_range = header("content-range");
        match relayed(
            status,
            content_range.as_deref(),
            header("retry-after").as_deref(),
        ) {
            Relayed::Body => {}
            Relayed::Refuse(error, extra) => {
                let extra = extra.as_ref().map(|(name, value)| (*name, value.as_str()));
                return api_error_response(&error, extra);
            }
        }
        let out = Headers::new();
        out.set("cache-control", "private, no-store")?;
        out.set("accept-ranges", "bytes")?;
        out.set("x-content-type-options", "nosniff")?;
        out.set(
            "content-type",
            content_type(header("content-type").as_deref()),
        )?;
        for name in ["content-length", "content-range"] {
            if let Some(value) = header(name) {
                out.set(name, &value)?;
            }
        }
        let stream = upstream.stream()?;
        Response::builder()
            .with_headers(out)
            .with_status(status)
            .from_stream(stream)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECRET: &[u8] = b"live-grant-test-secret-0123456789ab";
    const NOW: u64 = 1_800_000_000;
    const MBID: &str = "0a1b2c3d-0000-4000-8000-000000000001";

    fn grant(exp_unix: u64) -> LiveGrant {
        LiveGrant {
            user_id: "svc_01".into(),
            track_id: MBID.into(),
            play_id: "private_browser_AAAAAAAAAAAAAAAAAAAAAA".into(),
            lease_epoch: 3,
            source_job_id: "job_9.x".into(),
            exp_unix,
        }
    }

    #[test]
    fn only_a_fresh_signed_grant_for_this_track_opens_the_relay() {
        let token = grant::issue_live(&grant(NOW + 600), SECRET);
        assert_eq!(
            authorize(&token, MBID, SECRET, NOW).unwrap(),
            grant(NOW + 600)
        );
        let other = "0a1b2c3d-0000-4000-8000-000000000002";
        assert_eq!(
            authorize(&token, other, SECRET, NOW),
            Err(ApiError::forbidden())
        );
        let wrong_key: &[u8] = b"another-secret-0123456789abcdefgh";
        let too_long = grant::issue_live(&grant(NOW + 2_000), SECRET);
        let v2 = grant::issue_v2("svc_01", MBID, "play-1", 1, NOW + 600, SECRET);
        for (token, secret, now) in [
            (token.as_str(), wrong_key, NOW),
            (token.as_str(), SECRET, NOW + 600),
            (too_long.as_str(), SECRET, NOW),
            (v2.as_str(), SECRET, NOW),
            ("v5.", SECRET, NOW),
        ] {
            assert_eq!(
                authorize(token, MBID, secret, now),
                Err(ApiError::unauthorized()),
                "{token}"
            );
        }
    }

    #[test]
    fn the_api_workers_pinned_grant_verifies_here() {
        // Minted by the api Worker's `issue_live_at` and pinned there with Python's hmac.
        let token = "v5.c3ZjXzAxfDBhMWIyYzNkLTAwMDAtNDAwMC04MDAwLTAwMDAwMDAwMDAwMXxwcml2YXRlX2Jyb3dzZXJfQUFBQUFBQUFBQUFBQUFBQUFBQUFBQXwzfDE4MDAwMDA2MDB8am9iXzkueA.nfORE1skOmHe8GjTzhPeCtfrRqXZ_fhMyumkZeznsmg";
        let secret = b"play-grant-test-secret-0123456789ab";
        assert_eq!(
            authorize(token, MBID, secret, NOW).unwrap(),
            grant(NOW + 600)
        );
        assert_eq!(grant::issue_live(&grant(NOW + 600), secret), token);
    }

    #[test]
    fn only_an_audio_type_reaches_the_player() {
        assert_eq!(content_type(Some("audio/mpeg")), "audio/mpeg");
        for other in [None, Some("text/html"), Some("audio/\u{e9}"), Some("")] {
            assert_eq!(content_type(other), crate::play_route::PLAY_CONTENT_TYPE);
        }
    }

    #[test]
    fn the_relay_status_decides_body_or_envelope() {
        assert_eq!(relayed(200, None, None), Relayed::Body);
        assert_eq!(relayed(206, Some("bytes 0-9/1000"), None), Relayed::Body);
        let range = relayed(416, Some("bytes */1000"), None);
        assert_eq!(
            range,
            Relayed::Refuse(
                ApiError::range_not_satisfiable(),
                Some(("content-range", "bytes */1000".into()))
            )
        );
        assert_eq!(
            relayed(404, None, None),
            Relayed::Refuse(ApiError::not_found(), None)
        );
        let stalled = relayed(503, None, Some("1"));
        assert_eq!(
            stalled,
            Relayed::Refuse(
                ApiError::upstream_unavailable(),
                Some(("retry-after", "1".into()))
            )
        );
        assert!(matches!(relayed(502, None, None), Relayed::Refuse(e, _) if e.status == 502));
    }
}
