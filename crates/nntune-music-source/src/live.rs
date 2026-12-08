//! The streaming read of a job's track while the source is still downloading
//! it (`GET /v1/jobs/{id}/live`). The caller streams the response itself, so
//! this builds only the request: the key is bound to the configured origin.

use crate::transport::{HttpRequest, Method};
use crate::{JobId, MusicSourceConfig, MusicSourceError};

/// The request for `job`'s live bytes. `range` is one `bytes=a-b` or
/// `bytes=a-` range; any other shape is refused rather than guessed at, so
/// the source never sees a multi-range or suffix read.
pub fn live_request(
    config: &MusicSourceConfig,
    job: &JobId,
    range: Option<&str>,
) -> Result<HttpRequest, MusicSourceError> {
    let mut headers = vec![("Authorization".into(), config.api_key().bearer_header())];
    if let Some(range) = range {
        if !is_open_or_closed_range(range) {
            return Err(MusicSourceError::InvalidInput("unsupported range"));
        }
        headers.push(("Range".into(), range.into()));
    }
    Ok(HttpRequest {
        method: Method::Get,
        url: format!("{}/v1/jobs/{job}/live", config.base_url()),
        headers,
        body: None,
    })
}

fn is_open_or_closed_range(range: &str) -> bool {
    let number = |s: &str| !s.is_empty() && s.len() <= 15 && s.bytes().all(|b| b.is_ascii_digit());
    let Some((start, end)) = range.strip_prefix("bytes=").and_then(|r| r.split_once('-')) else {
        return false;
    };
    number(start)
        && (end.is_empty() || (number(end) && end.parse::<u64>().ok() >= start.parse::<u64>().ok()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> MusicSourceConfig {
        MusicSourceConfig::from_settings("https://source.example", "key-1").unwrap()
    }

    #[test]
    fn builds_the_keyed_read_with_the_caller_range() {
        let job = JobId::parse("job_1").unwrap();
        let request = live_request(&config(), &job, Some("bytes=10-")).unwrap();
        assert_eq!(request.url, "https://source.example/v1/jobs/job_1/live");
        assert!(request
            .headers
            .contains(&("Authorization".into(), "Bearer key-1".into())));
        assert!(request
            .headers
            .contains(&("Range".into(), "bytes=10-".into())));
        assert_eq!(
            live_request(&config(), &job, None).unwrap().headers.len(),
            1
        );
    }

    #[test]
    fn refuses_every_range_but_one_forward_span() {
        let job = JobId::parse("job_1").unwrap();
        for bad in [
            "bytes=-5",
            "bytes=0-1,3-4",
            "bytes=5-1",
            "bytes=a-b",
            "items=0-1",
            "bytes=0-1\r\nx: y",
            "bytes=",
        ] {
            assert!(live_request(&config(), &job, Some(bad)).is_err(), "{bad}");
        }
        assert!(live_request(&config(), &job, Some("bytes=0-0")).is_ok());
    }
}
