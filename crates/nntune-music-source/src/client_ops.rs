//! [`MusicSource`] operations for [`HttpMusicSource`] (wire contract v1).

use crate::client::encode;
use crate::link::WireLink;
use crate::wire::{WireJob, WireSearch};
use crate::{
    config, FetchJob, FetchRequest, FileId, HttpMusicSource, HttpTransport, JobId, Method,
    MusicSource, MusicSourceError, SearchQuery, SignedLink, SourceTrack,
};

/// At most this many search hits are kept.
pub const MAX_SEARCH_RESULTS: usize = 50;

impl<T: HttpTransport> MusicSource for HttpMusicSource<T> {
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SourceTrack>, MusicSourceError> {
        // The variant is public, so re-validate directly built text.
        let query = match query {
            SearchQuery::ArtistTitle { artist, title } => SearchQuery::artist_title(artist, title)?,
            other => other.clone(),
        };
        let pairs = query.query_pairs();
        let qs: Vec<String> = pairs
            .iter()
            .map(|(k, v)| format!("{k}={}", encode(v)))
            .collect();
        let request = self.request(Method::Get, &format!("/v1/search?{}", qs.join("&")));
        let found: WireSearch = self.call(request).await?;
        // The 1 MiB response cap bounds this list; the hit limit counts
        // only hits kept after filtering.
        let hits = found.results.into_iter().map(SourceTrack::try_from);
        let hits: Vec<SourceTrack> = hits.collect::<Result<_, _>>()?;
        // Drop hits whose own identifier contradicts the one searched for.
        let agrees = |t: &SourceTrack| match &query {
            SearchQuery::Isrc(want) => t.isrc.as_ref().is_none_or(|i| i == want),
            SearchQuery::Upc(want) => t.upc.as_ref().is_none_or(|u| want.same_product(u.as_str())),
            SearchQuery::ArtistTitle { .. } => true,
        };
        Ok(hits
            .into_iter()
            .filter(agrees)
            .take(MAX_SEARCH_RESULTS)
            .collect())
    }

    async fn start_fetch(&self, fetch: &FetchRequest) -> Result<FetchJob, MusicSourceError> {
        if let Some(url) = &fetch.callback_url {
            if !config::signed_url_is_safe(url) || url.contains('?') {
                let why = "callback url must be a public https url without a query";
                return Err(MusicSourceError::InvalidInput(why));
            }
        }
        let body = serde_json::to_vec(&fetch.to_wire())
            .map_err(|_| MusicSourceError::InvalidInput("unencodable job"))?;
        let mut request = self.request(Method::Post, "/v1/jobs");
        request.headers.extend([
            ("Content-Type".into(), "application/json".into()),
            ("Idempotency-Key".into(), fetch.client_ref.to_string()),
        ]);
        request.body = Some(body);
        let job = FetchJob::try_from(self.call::<WireJob>(request).await?)?;
        if job.kind != fetch.kind || job.source_id != fetch.source_id {
            return Err(MusicSourceError::BadResponse(
                "job does not match the request",
            ));
        }
        Ok(job)
    }

    async fn job_status(&self, job: &JobId) -> Result<FetchJob, MusicSourceError> {
        let request = self.request(Method::Get, &format!("/v1/jobs/{job}"));
        let got = FetchJob::try_from(self.call::<WireJob>(request).await?)?;
        if &got.job_id != job {
            return Err(MusicSourceError::BadResponse("job id does not match"));
        }
        Ok(got)
    }

    async fn signed_link(
        &self,
        job: &JobId,
        file: &FileId,
        now_unix: u64,
    ) -> Result<SignedLink, MusicSourceError> {
        let request = self.request(Method::Post, &format!("/v1/jobs/{job}/files/{file}/link"));
        // Link issuance is not idempotent by contract: never resend it.
        let link: WireLink = self.call_once(request).await?;
        if !config::signed_url_is_safe(&link.url) {
            return Err(MusicSourceError::BadResponse(
                "signed url is not a public https url",
            ));
        }
        let link = SignedLink {
            url: link.url,
            expires_at_unix: link.expires_at,
        };
        if !link.is_usable(now_unix) {
            return Err(MusicSourceError::BadResponse(
                "signed link expired or too long-lived",
            ));
        }
        Ok(link)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{client, reply, run, script};
    use crate::{FetchKind, JobState, SourceId};

    const JOB: &str = r#"{"job_id":"j1","kind":"track","source_id":"t1","status":"queued"}"#;

    fn fetch(callback_url: Option<&str>) -> FetchRequest {
        FetchRequest {
            kind: FetchKind::Track,
            source_id: SourceId::parse("t1").unwrap(),
            client_ref: SourceId::parse("req-42").unwrap(),
            callback_url: callback_url.map(str::to_owned),
        }
    }

    #[test]
    fn search_sends_encoded_query_pairs() {
        let hit = r#"{"source_id":"t1","kind":"track","artist":"A","title":"T"}"#;
        let s = script(vec![reply(200, &format!(r#"{{"results":[{hit},{hit}]}}"#))]);
        let q = SearchQuery::artist_title("AC/DC", "T?").unwrap();
        assert_eq!(run(client(&s).search(&q)).unwrap().len(), 2);
        let url = &s.sent.borrow()[0].url;
        assert!(
            url.ends_with("/v1/search?artist=AC%2FDC&title=T%3F"),
            "{url}"
        );

        let s = script(vec![reply(
            200,
            r#"{"results":[{"source_id":"t1","kind":"album","artist":"A","title":"T"}]}"#,
        )]);
        assert!(run(client(&s).search(&q)).is_err());

        let raw = SearchQuery::ArtistTitle {
            artist: " ".into(),
            title: "T".into(),
        };
        let s = script(vec![]);
        let res = run(client(&s).search(&raw));
        assert!(matches!(res, Err(MusicSourceError::InvalidInput(_))));

        let other =
            r#"{"source_id":"t2","kind":"track","artist":"A","title":"T","isrc":"GBAAA2400002"}"#;
        let same = r#"{"source_id":"t1","kind":"track","artist":"A","title":"T","isrc":"gb-aaa-24-00001"}"#;
        let s = script(vec![reply(
            200,
            &format!(r#"{{"results":[{other},{same}]}}"#),
        )]);
        let q = SearchQuery::Isrc(crate::Isrc::parse("GBAAA2400001").unwrap());
        let hits = run(client(&s).search(&q)).unwrap();
        assert_eq!(
            hits.iter()
                .map(|h| h.source_id.as_str())
                .collect::<Vec<_>>(),
            ["t1"]
        );

        let bad =
            r#"{"source_id":"t9","kind":"track","artist":"A","title":"T","upc":"999999999999"}"#;
        let good =
            r#"{"source_id":"t1","kind":"track","artist":"A","title":"T","upc":"0012345678905"}"#;
        let mut results = vec![bad; MAX_SEARCH_RESULTS];
        results.push(good);
        let s = script(vec![reply(
            200,
            &format!(r#"{{"results":[{}]}}"#, results.join(",")),
        )]);
        let q = SearchQuery::Upc(crate::Upc::parse("012345678905").unwrap());
        let hits = run(client(&s).search(&q)).unwrap();
        assert_eq!(
            hits.iter()
                .map(|h| h.source_id.as_str())
                .collect::<Vec<_>>(),
            ["t1"]
        );
    }

    #[test]
    fn start_fetch_sends_idempotency_key_and_checks_the_echo() {
        let s = script(vec![reply(202, JOB)]);
        let job = run(client(&s).start_fetch(&fetch(Some("https://app.example.com/cb"))));
        assert_eq!(job.unwrap().state, JobState::Queued);
        let sent = &s.sent.borrow()[0];
        assert_eq!(sent.method, Method::Post);
        assert!(sent
            .headers
            .contains(&("Idempotency-Key".into(), "req-42".into())));
        let body: serde_json::Value = serde_json::from_slice(sent.body.as_ref().unwrap()).unwrap();
        let want =
            r#"{"kind":"track","source_id":"t1","callback_url":"https://app.example.com/cb"}"#;
        assert_eq!(
            body,
            serde_json::from_str::<serde_json::Value>(want).unwrap()
        );

        let s = script(vec![reply(202, &JOB.replace("\"t1\"", "\"t2\""))]);
        let echo = run(client(&s).start_fetch(&fetch(None)));
        assert!(matches!(echo, Err(MusicSourceError::BadResponse(_))));

        for bad in [
            "http://a.example.com/cb",
            "https://100.64.0.1/cb",
            "https://a.example.com/cb?x",
        ] {
            let s = script(vec![]);
            let res = run(client(&s).start_fetch(&fetch(Some(bad))));
            assert!(
                matches!(res, Err(MusicSourceError::InvalidInput(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn job_status_rejects_a_different_job() {
        let s = script(vec![reply(200, &JOB.replace("j1", "j2"))]);
        let res = run(client(&s).job_status(&JobId::parse("j1").unwrap()));
        assert!(matches!(res, Err(MusicSourceError::BadResponse(_))));
        assert_eq!(
            s.sent.borrow()[0].url,
            "https://music.example.com/api/v1/jobs/j1"
        );
    }

    #[test]
    fn signed_link_must_be_public_https() {
        let (job, file) = (JobId::parse("j1").unwrap(), FileId::parse("f1").unwrap());
        let ok =
            r#"{"url":"https://files.example.com/v1/files/f1?expires=9&sig=abc","expires_at":9}"#;
        let s = script(vec![reply(200, ok)]);
        assert_eq!(
            run(client(&s).signed_link(&job, &file, 0))
                .unwrap()
                .expires_at_unix,
            9
        );
        let url = &s.sent.borrow()[0].url;
        assert_eq!(
            url,
            "https://music.example.com/api/v1/jobs/j1/files/f1/link"
        );
        for bad in [
            "http://f.example.com/x",
            "https://127.0.0.1/x",
            "https://u@f.example.com/x",
            "https://metadata/x",
        ] {
            let s = script(vec![reply(
                200,
                &format!(r#"{{"url":"{bad}","expires_at":9}}"#),
            )]);
            assert!(
                run(client(&s).signed_link(&job, &file, 0)).is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn signed_link_lifetime_is_checked_on_receipt() {
        let (job, file) = (JobId::parse("j1").unwrap(), FileId::parse("f1").unwrap());
        let link = |exp: u64| format!(r#"{{"url":"https://f.example.com/x","expires_at":{exp}}}"#);
        for (exp, ok) in [(1_300, true), (1_000, false), (4_600, false)] {
            let s = script(vec![reply(200, &link(exp))]);
            assert_eq!(
                run(client(&s).signed_link(&job, &file, 1_000)).is_ok(),
                ok,
                "{exp}"
            );
        }
    }

    #[test]
    fn signed_link_is_issued_once() {
        let (job, file) = (JobId::parse("j1").unwrap(), FileId::parse("f1").unwrap());
        let s = script(vec![Err(crate::TransportError::Timeout)]);
        let res = run(client(&s).signed_link(&job, &file, 0));
        assert_eq!(res, Err(MusicSourceError::Timeout));
        assert_eq!(s.sent.borrow().len(), 1);
    }

    #[test]
    fn retries_exhaust_on_transient_failures_with_backoff() {
        use crate::TransportError::{Network, Timeout};
        let job = JobId::parse("j1").unwrap();
        for (e, want) in [
            (Timeout, MusicSourceError::Timeout),
            (Network, MusicSourceError::Transport),
        ] {
            let s = script(vec![Err(e), Err(e), Err(e)]);
            assert_eq!(run(client(&s).job_status(&job)), Err(want));
            assert_eq!(*s.slept.borrow(), vec![500, 1_000]);
        }
        let s = script((0..5).map(|_| reply(503, "")).collect());
        let config = client(&s).config().clone().with_limits(15_000, 5, 1);
        let c = HttpMusicSource::new(config, &s);
        assert_eq!(
            run(c.job_status(&job)),
            Err(MusicSourceError::Server { status: 503 })
        );
        assert_eq!(*s.slept.borrow(), vec![500, 1_000, 2_000, 4_000]);
    }
}
