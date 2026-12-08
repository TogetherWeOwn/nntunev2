//! [`MusicSource`] operations for [`HttpMusicSource`] (wire contract v2).

use crate::client::encode;
use crate::link::WireFileList;
use crate::wire::{WireJob, WireMatch};
use crate::{
    config, FetchJob, FetchRequest, FileId, HttpMusicSource, HttpTransport, JobId, Method,
    MusicSource, MusicSourceError, SearchQuery, SignedLink, SourceTrack,
};

/// At most this many search hits are kept (also the `limit` sent).
pub const MAX_SEARCH_RESULTS: usize = 50;
/// A cached listing serves another file only with this long left on its grants.
const LISTING_REUSE_S: u64 = 120;

impl<T: HttpTransport> MusicSource for HttpMusicSource<T> {
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SourceTrack>, MusicSourceError> {
        // The variant is public, so re-validate directly built text.
        let query = match query {
            SearchQuery::ArtistTitle { artist, title } => SearchQuery::artist_title(artist, title)?,
            other => other.clone(),
        };
        let pairs = query.query_pairs();
        let mut qs: Vec<String> = pairs
            .iter()
            .map(|(k, v)| format!("{k}={}", encode(v)))
            .collect();
        qs.push(format!("limit={MAX_SEARCH_RESULTS}"));
        let request = self.request(Method::Get, &format!("/v1/match?{}", qs.join("&")));
        let found: WireMatch = self.call(request).await?;
        // The 1 MiB response cap bounds this list; the hit limit counts
        // only hits kept after filtering.
        let hits = found.items.into_iter().map(SourceTrack::try_from);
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
        if fetch
            .callback_url
            .as_deref()
            .is_some_and(|url| !config::signed_url_is_safe(url))
        {
            return Err(MusicSourceError::InvalidInput("invalid callback URL"));
        }
        let body = serde_json::to_vec(&fetch.to_wire(self.config().quality()))
            .map_err(|_| MusicSourceError::InvalidInput("unencodable job"))?;
        let mut request = self.request(Method::Post, "/v1/jobs");
        request
            .headers
            .push(("Content-Type".into(), "application/json".into()));
        request.body = Some(body);
        // No idempotency key in the contract: a resent start could open a
        // second job, so never resend it.
        let job = FetchJob::try_from(self.call_once::<WireJob>(request).await?)?;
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
        now_unix: &dyn Fn() -> u64,
    ) -> Result<SignedLink, MusicSourceError> {
        let now = now_unix();
        let cached = self.listing.borrow().clone();
        let list = match cached {
            Some(list) if list.job == job.as_str() && list.expires_at > now + LISTING_REUSE_S => {
                list
            }
            _ => {
                let request = self.request(Method::Get, &format!("/v1/jobs/{job}/files"));
                let list: WireFileList = self.call(request).await?;
                if list.job != job.as_str() {
                    return Err(MusicSourceError::BadResponse("job id does not match"));
                }
                self.listing.replace(Some(list.clone()));
                list
            }
        };
        let Some(found) = list.files.into_iter().find(|f| f.name == file.as_str()) else {
            return Err(MusicSourceError::NotFound);
        };
        let kind = found.content_type.as_bytes();
        if kind.len() < 6 || !kind[..6].eq_ignore_ascii_case(b"audio/") {
            return Err(MusicSourceError::BadResponse("listed file is not audio"));
        }
        // The download carries the key, so it must stay on the source's origin.
        let base = self.config().base_url();
        if !config::signed_url_is_safe(&found.url) || !config::same_https_origin(base, &found.url) {
            return Err(MusicSourceError::BadResponse(
                "signed url is not on the source origin",
            ));
        }
        let link = SignedLink {
            url: found.url,
            expires_at_unix: list.expires_at,
        };
        if !link.is_usable(now_unix()) {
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

    const JOB: &str =
        r#"{"id":"j1","type":"track","catalog_id":"t1","status":"queued","tracks":[]}"#;

    fn fetch(callback_url: Option<&str>) -> FetchRequest {
        FetchRequest {
            kind: FetchKind::Track,
            source_id: SourceId::parse("t1").unwrap(),
            client_ref: SourceId::parse("req-42").unwrap(),
            callback_url: callback_url.map(str::to_owned),
            live: false,
        }
    }

    fn hit(id: &str, extra: &str) -> String {
        format!(r#"{{"track_id":"{id}","title":"T","artists":[{{"name":"A"}}]{extra}}}"#)
    }

    fn hits(found: &str) -> String {
        format!(r#"{{"items":[{found}]}}"#)
    }

    #[test]
    fn search_sends_encoded_query_pairs() {
        let both = format!("{},{}", hit("t1", ""), hit("t1", ""));
        let s = script(vec![reply(200, &hits(&both))]);
        let q = SearchQuery::artist_title("AC/DC", "T?").unwrap();
        assert_eq!(run(client(&s).search(&q)).unwrap().len(), 2);
        let url = &s.sent.borrow()[0].url;
        assert!(
            url.ends_with("/v1/match?artist=AC%2FDC&title=T%3F&limit=50"),
            "{url}"
        );

        let s = script(vec![reply(
            200,
            r#"{"items":[{"track_id":"t1","title":"T"}]}"#,
        )]);
        assert!(run(client(&s).search(&q)).is_err(), "a hit needs an artist");

        let raw = SearchQuery::ArtistTitle {
            artist: " ".into(),
            title: "T".into(),
        };
        let s = script(vec![]);
        let res = run(client(&s).search(&raw));
        assert!(matches!(res, Err(MusicSourceError::InvalidInput(_))));

        let other = hit("t2", r#","isrc":"GBAAA2400002""#);
        let same = hit("t1", r#","isrc":"gb-aaa-24-00001""#);
        let s = script(vec![reply(200, &hits(&format!("{other},{same}")))]);
        let q = SearchQuery::Isrc(crate::Isrc::parse("GBAAA2400001").unwrap());
        let found = run(client(&s).search(&q)).unwrap();
        let ids: Vec<_> = found.iter().map(|h| h.source_id.as_str()).collect();
        assert_eq!(ids, ["t1"]);

        let bad = hit("t9", r#","upc":"999999999999""#);
        let good = hit("t1", r#","upc":"0012345678905""#);
        let mut results = vec![bad; MAX_SEARCH_RESULTS];
        results.push(good);
        let s = script(vec![reply(200, &hits(&results.join(",")))]);
        let q = SearchQuery::Upc(crate::Upc::parse("012345678905").unwrap());
        let found = run(client(&s).search(&q)).unwrap();
        let ids: Vec<_> = found.iter().map(|h| h.source_id.as_str()).collect();
        assert_eq!(ids, ["t1"]);
    }

    #[test]
    fn start_fetch_sends_type_id_quality_once_and_checks_the_echo() {
        let s = script(vec![reply(202, JOB)]);
        let job = run(client(&s).start_fetch(&fetch(None)));
        assert_eq!(job.unwrap().state, JobState::Queued);
        let sent = &s.sent.borrow()[0];
        assert_eq!(sent.method, Method::Post);
        assert!(!sent.headers.iter().any(|(k, _)| k == "Idempotency-Key"));
        let body: serde_json::Value = serde_json::from_slice(sent.body.as_ref().unwrap()).unwrap();
        assert_eq!(
            body,
            serde_json::json!({"type": "track", "id": "t1", "quality": 6})
        );

        let s = script(vec![reply(202, &JOB.replace("\"t1\"", "\"t2\""))]);
        let echo = run(client(&s).start_fetch(&fetch(None)));
        assert!(matches!(echo, Err(MusicSourceError::BadResponse(_))));

        let s = script(vec![Err(crate::TransportError::Timeout)]);
        let res = run(client(&s).start_fetch(&fetch(None)));
        assert_eq!(
            (res, s.sent.borrow().len()),
            (Err(MusicSourceError::Timeout), 1)
        );

        let s = script(vec![]);
        let res = run(client(&s).start_fetch(&fetch(Some("http://app.example.com/cb"))));
        assert!(matches!(res, Err(MusicSourceError::InvalidInput(_))));

        let s = script(vec![reply(202, JOB)]);
        let callback = "https://app.example.com/cb";
        run(client(&s).start_fetch(&fetch(Some(callback)))).unwrap();
        let sent = &s.sent.borrow()[0];
        let body: serde_json::Value = serde_json::from_slice(sent.body.as_ref().unwrap()).unwrap();
        assert_eq!(body["callback_url"], callback);

        let s = script(vec![reply(202, JOB)]);
        let live = FetchRequest {
            live: true,
            ..fetch(None)
        };
        run(client(&s).start_fetch(&live)).unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(s.sent.borrow()[0].body.as_ref().unwrap()).unwrap();
        assert_eq!(body["priority"], "live");

        let s = script(vec![reply(202, JOB)]);
        let config = client(&s).config().clone().with_quality(7);
        let _ = run(HttpMusicSource::new(config, &s).start_fetch(&fetch(None)));
        let body: serde_json::Value =
            serde_json::from_slice(s.sent.borrow()[0].body.as_ref().unwrap()).unwrap();
        assert_eq!(body["quality"], 7);
    }

    #[test]
    fn job_status_maps_its_job_and_rejects_a_different_one() {
        let track = r#"{"status":"done","file":"01.flac","bytes":9}"#;
        let done = JOB
            .replace("queued", "done")
            .replace("[]", &format!("[{track}]"));
        let s = script(vec![reply(200, &done)]);
        let job = run(client(&s).job_status(&JobId::parse("j1").unwrap())).unwrap();
        let JobState::Completed { files } = job.state else {
            panic!("{:?}", job.state)
        };
        assert_eq!(
            (files[0].file_id.as_str(), files[0].bytes),
            ("01.flac", Some(9))
        );
        let s = script(vec![reply(200, &JOB.replace("j1", "j2"))]);
        let res = run(client(&s).job_status(&JobId::parse("j1").unwrap()));
        assert!(matches!(res, Err(MusicSourceError::BadResponse(_))));
        assert_eq!(
            s.sent.borrow()[0].url,
            "https://music.example.com/api/v1/jobs/j1"
        );
    }

    fn listing(job: &str, exp: u64, url: &str, kind: &str) -> String {
        format!(
            r#"{{"job":"{job}","status":"done","expires_at":{exp},"files":[
            {{"name":"cover.jpg","bytes":5,"content_type":"image/jpeg","url":"https://music.example.com/c"}},
            {{"name":"01-03.flac","bytes":9,"content_type":"{kind}","url":"{url}"}}]}}"#
        )
    }

    fn link(
        s: &crate::client::tests::Script,
        file: &str,
        now: u64,
    ) -> Result<SignedLink, MusicSourceError> {
        let (job, file) = (JobId::parse("j1").unwrap(), FileId::parse(file).unwrap());
        run(client(s).signed_link(&job, &file, &|| now))
    }

    #[test]
    fn signed_link_comes_from_the_listing_and_must_be_public_https() {
        let ok = "https://music.example.com/v1/jobs/j1/files/01-03.flac?expires=9&signature=abc";
        let s = script(vec![reply(200, &listing("j1", 900, ok, "audio/flac"))]);
        assert_eq!(link(&s, "01-03.flac", 0).unwrap().url, ok);
        let url = &s.sent.borrow()[0].url;
        assert_eq!(url, "https://music.example.com/api/v1/jobs/j1/files");

        let s = script(vec![reply(200, &listing("j1", 900, ok, "audio/flac"))]);
        assert_eq!(link(&s, "02-01.flac", 0), Err(MusicSourceError::NotFound));
        let s = script(vec![reply(200, &listing("j1", 900, ok, "audio/flac"))]);
        assert!(
            link(&s, "cover.jpg", 0).is_err(),
            "cover art is not a track"
        );
        let s = script(vec![reply(200, &listing("j2", 900, ok, "audio/flac"))]);
        assert!(link(&s, "01-03.flac", 0).is_err(), "another job's listing");
        let s = script(vec![reply(200, &listing("j1", 900, ok, "text/html"))]);
        assert!(link(&s, "01-03.flac", 0).is_err());
        let s = script(vec![reply(200, &listing("j1", 900, ok, "Audio/FLAC"))]);
        assert!(link(&s, "01-03.flac", 0).is_ok(), "media types ignore case");
        // Same origin spelled differently is still the source's origin.
        let same = "https://Music.Example.COM:443/v1/files/01-03.flac";
        let s = script(vec![reply(200, &listing("j1", 900, same, "audio/flac"))]);
        assert_eq!(link(&s, "01-03.flac", 0).unwrap().url, same);
        assert!(config::same_https_origin(
            "https://music.example.com:443/api",
            "https://music.example.com/v1/files/x"
        ));
        assert!(!config::same_https_origin(
            "https://music.example.com/api",
            "https://music.example.com:/x"
        ));
        assert!(config::same_https_origin(
            "https://[2606:4700:4700:0:0:0:0:1111]/api",
            "https://[2606:4700:4700::1111]:443/x"
        ));
        assert!(!config::same_https_origin(
            "https://[2606:4700:4700::1111]/api",
            "https://[2606:4700:4700::1112]/x"
        ));
        for bad in [
            "http://music.example.com/x",
            "https://127.0.0.1/x",
            "https://u@music.example.com/x",
            "https://music.example.com.evil.test/x",
            "https://files.example.com/x",
            "https://music.example.com:8443/x",
        ] {
            let s = script(vec![reply(200, &listing("j1", 900, bad, "audio/flac"))]);
            assert!(link(&s, "01-03.flac", 0).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_listing_serves_its_jobs_other_files_while_its_grants_last() {
        let url = "https://music.example.com/x";
        let s = script(vec![
            reply(200, &listing("j1", 900, url, "audio/flac")),
            reply(200, &listing("j1", 1_700, url, "audio/flac")),
        ]);
        let source = client(&s);
        let (job, file) = (
            JobId::parse("j1").unwrap(),
            FileId::parse("01-03.flac").unwrap(),
        );
        let expiry =
            |now: u64| run(source.signed_link(&job, &file, &|| now)).map(|l| l.expires_at_unix);
        assert_eq!([expiry(0), expiry(700)], [Ok(900), Ok(900)]);
        assert_eq!(s.sent.borrow().len(), 1);
        assert_eq!(
            expiry(800),
            Ok(1_700),
            "a listing near expiry is fetched again"
        );
        assert_eq!(s.sent.borrow().len(), 2);
    }

    #[test]
    fn signed_link_lifetime_is_checked_on_receipt() {
        let url = "https://music.example.com/x";
        for (exp, ok) in [(1_900, true), (1_000, false), (4_600, false)] {
            let s = script(vec![reply(200, &listing("j1", exp, url, "audio/flac"))]);
            assert_eq!(link(&s, "01-03.flac", 1_000).is_ok(), ok, "{exp}");
        }
    }
}
