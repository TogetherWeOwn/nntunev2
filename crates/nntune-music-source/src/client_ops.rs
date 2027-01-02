use crate::client::{decode, encode};
use crate::link::WireFileList;
use crate::record::{Line, Record, Said, Standing, AFTER_A_LOSS, UNRECORDED};
use crate::wire::{WireJob, WireMatch};
use crate::{
    config, FetchJob, FetchRequest, FileId, HttpMusicSource, HttpResponse, HttpTransport, JobId,
    Method, MusicSource, MusicSourceError, SearchQuery, SignedLink, SourceTrack, StartId,
};

pub const MAX_SEARCH_RESULTS: usize = 50;
const LISTING_REUSE_S: u64 = 120;

#[derive(serde::Deserialize)]
struct WireKey {
    label: String,
    max_jobs_in_flight: u32,
    #[serde(default)]
    jobs_without_start: Option<u32>,
}

/// What an answer says, whatever its shape.
fn said(response: &HttpResponse) -> Said {
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap_or_default();
    let text = |value: &serde_json::Value| value.as_str().map(str::to_owned);
    let (start, job) = match response.status {
        201 => (text(&body["id"]), None),
        202 => (None, text(&body["id"])),
        _ => (None, None),
    };
    Said {
        code: text(&body["error"]["code"]),
        start,
        job,
        state: text(&body["state"]),
    }
}

impl<T: HttpTransport, R: Record> HttpMusicSource<T, R> {
    async fn own_key(&self) -> Result<WireKey, MusicSourceError> {
        let request = self.request(Method::Get, "/v1/keys/self");
        let own: WireKey = self.call_once(request).await?;
        self.label.replace(Some(own.label.clone()));
        Ok(own)
    }

    async fn own_label(&self) -> Result<String, MusicSourceError> {
        let label = self.label.borrow().clone();
        match label {
            Some(label) => Ok(label),
            None => Ok(self.own_key().await?.label),
        }
    }

    /// Saves the request, sends it once, and saves the answer before anyone acts on it. An
    /// answer that cannot be saved was not heard.
    async fn recorded(
        &self,
        method: Method,
        path: &str,
        body: Option<Vec<u8>>,
        allow: impl FnOnce(&Standing) -> Result<(), MusicSourceError>,
    ) -> Result<(HttpResponse, Standing), MusicSourceError> {
        let label = self.own_label().await?;
        let verb = match method {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Delete => "DELETE",
        };
        let saved = body.as_deref().map(serde_json::from_slice).transpose();
        let saved = saved.map_err(|_| MusicSourceError::InvalidInput("unencodable job"))?;
        let at = self.record.now();
        let mut n = 0;
        let number = &mut n;
        self.record
            .append(|standing| {
                allow(standing)?;
                *number = standing.next;
                Ok(Line::Sent {
                    n: *number,
                    at,
                    send: format!("{verb} {path}"),
                    label,
                    body: saved,
                })
            })
            .await?;
        let mut request = self.request(method, path);
        if body.is_some() {
            let kind = ("Content-Type".into(), "application/json".into());
            request.headers.push(kind);
        }
        request.body = body;
        let response = self.send_once(request).await?;
        let answer = Line::Answered {
            n,
            at: self.record.now(),
            status: response.status,
            said: said(&response),
        };
        let now = self.record.append(|_| Ok(answer)).await;
        Ok((response, now.map_err(|_| MusicSourceError::Transport)?))
    }
}

impl<T: HttpTransport, R: Record> MusicSource for HttpMusicSource<T, R> {
    async fn search(&self, query: &SearchQuery) -> Result<Vec<SourceTrack>, MusicSourceError> {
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
        let hits = found.items.into_iter().map(SourceTrack::try_from);
        let hits: Vec<SourceTrack> = hits.collect::<Result<_, _>>()?;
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

    /// Never sent: a job without a start can run unseen after a lost reply.
    async fn start_fetch(&self, _: &FetchRequest) -> Result<FetchJob, MusicSourceError> {
        Err(MusicSourceError::NoSlot("source_start_required"))
    }

    async fn open_start(&self, limit: u32) -> Result<Option<StartId>, MusicSourceError> {
        // Nothing is asked of the source while no answer could give a slot.
        let now = self.record.standing().await?;
        now.room(limit, Some(0), self.record.now())?;
        if !self.record.is_whole().await? {
            return Err(MusicSourceError::NoSlot("source_record_incomplete"));
        }
        // The source refuses what NNTune cannot see only while its own cap is NNTune's limit.
        let own = self.own_key().await?;
        if own.max_jobs_in_flight != limit {
            return Err(MusicSourceError::NoSlot("source_cap_differs"));
        }
        let at = self.record.now();
        let room = |now: &Standing| now.room(limit, own.jobs_without_start, at);
        let opened = self
            .recorded(Method::Post, "/v1/starts", None, room)
            .await?;
        let (response, now) = opened;
        let start = match decode::<serde_json::Value>(&response) {
            Err(MusicSourceError::NotFound) => {
                return Err(MusicSourceError::NoSlot("source_has_no_starts"));
            }
            Err(e) => return Err(e),
            Ok(_) => said(&response)
                .start
                .and_then(|id| StartId::parse(&id).ok()),
        };
        let start = start.ok_or(MusicSourceError::BadResponse("no start id"))?;
        if !now.holds_slot(&start, limit) {
            self.close_start(&start).await;
            return Err(MusicSourceError::NoSlot("waiting_for_slot"));
        }
        Ok(Some(start))
    }

    async fn close_start(&self, start: &StartId) -> bool {
        let path = format!("/v1/starts/{start}");
        let any = |_: &Standing| Ok(());
        let asked = self.recorded(Method::Delete, &path, None, any).await;
        asked
            .is_ok_and(|(_, now)| now.knows(start) && now.open.iter().all(|open| &open.id != start))
    }

    async fn settle_starts(&self, held: &[StartId]) {
        let Ok(now) = self.record.standing().await else {
            return;
        };
        if now.starts_known && self.record.has_opened(held).await == Ok(false) {
            let begins = AFTER_A_LOSS.to_owned();
            let at = self.record.now();
            let _ = self
                .record
                .append(|_| Ok(Line::Begins { at, begins }))
                .await;
        }
        let at = self.record.now();
        let mut due = now.open.into_iter().filter(|s| s.is_due(at)).peekable();
        if due.peek().is_none() {
            return;
        }
        let Ok(label) = self.own_label().await else {
            return;
        };
        // A key of another label gets a 404 whatever the start does.
        for start in due.filter(|start| start.label == label) {
            self.close_start(&start.id).await;
        }
    }

    async fn start_as(
        &self,
        fetch: &FetchRequest,
        start: Option<&StartId>,
    ) -> Result<FetchJob, MusicSourceError> {
        let Some(start) = start else {
            return self.start_fetch(fetch).await;
        };
        if fetch
            .callback_url
            .as_deref()
            .is_some_and(|url| !config::signed_url_is_safe(url))
        {
            return Err(MusicSourceError::InvalidInput("invalid callback URL"));
        }
        let body = serde_json::to_vec(&fetch.to_wire(self.config().quality()))
            .map_err(|_| MusicSourceError::InvalidInput("unencodable job"))?;
        let path = format!("/v1/starts/{start}");
        let known = |now: &Standing| now.knows(start).then_some(()).ok_or(UNRECORDED);
        let (answer, _) = self
            .recorded(Method::Post, &path, Some(body), known)
            .await?;
        if answer.status == 410 {
            // This was the only request of the start, and it came after the end of the start.
            return Err(MusicSourceError::NoSlot("source_start_closed"));
        }
        let job = FetchJob::try_from(decode::<WireJob>(&answer)?)?;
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
                let list: WireFileList = match self.call(request).await {
                    Err(crate::client::INVALID_JSON) => {
                        return Err(MusicSourceError::UnreadableListing)
                    }
                    result => result?,
                };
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
        link.check(now_unix())?;
        Ok(link)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;
    use crate::client::tests::{client, reply, run, script, Reply, Script};
    use crate::record::{standing, MemoryRecord, BEFORE_THE_STARTS, FROM_THE_FIRST};
    use crate::{FetchKind, HttpRequest, JobState, SourceId};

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

    fn start(s: &Script, fetch: &FetchRequest) -> Result<FetchJob, MusicSourceError> {
        start_with(client(s), fetch)
    }

    /// Sends the job request of `s1`, a start that is open.
    fn start_with(
        source: HttpMusicSource<&Script>,
        fetch: &FetchRequest,
    ) -> Result<FetchJob, MusicSourceError> {
        let source = source.recorded_in(opened(&["s1"]));
        source.label.replace(Some("nntune".into()));
        run(source.start_as(fetch, Some(&StartId::parse("s1").unwrap())))
    }

    fn opened(ids: &[&str]) -> MemoryRecord {
        let record = MemoryRecord::from_the_first();
        for (n, id) in (1..).zip(ids) {
            let (send, label) = ("POST /v1/starts".into(), "nntune".into());
            let said = Said {
                start: Some((*id).into()),
                ..Said::default()
            };
            record.lines.borrow_mut().extend([
                Line::Sent {
                    n,
                    at: 0,
                    send,
                    label,
                    body: None,
                },
                Line::Answered {
                    n,
                    at: 0,
                    status: 201,
                    said,
                },
            ]);
        }
        record
    }

    const OWN: &str = r#"{"label":"nntune","max_jobs_in_flight":2,"jobs_without_start":0}"#;

    #[test]
    fn a_start_needs_a_complete_record_room_and_the_same_cap() {
        let opened_as = |record: MemoryRecord, limit, replies| {
            let s = script(replies);
            let source = client(&s).recorded_in(record);
            let got = run(source.open_start(limit)).map(|id| id.unwrap().to_string());
            let lines = source.record.lines.borrow().len();
            let urls = s
                .sent
                .borrow()
                .iter()
                .map(|r| r.url.clone())
                .collect::<Vec<_>>();
            (got, lines, urls.len())
        };
        let blocked = |why| Err(MusicSourceError::NoSlot(why));
        let new = || reply(201, r#"{"id":"s9"}"#);
        let own = || reply(200, OWN);
        assert_eq!(
            opened_as(opened(&["s1"]), 2, vec![own(), new()]),
            (Ok("s9".into()), 5, 2)
        );
        assert_eq!(
            opened_as(opened(&["s1", "s2"]), 2, vec![]),
            (blocked("waiting_for_slot"), 5, 0)
        );
        assert_eq!(
            opened_as(opened(&["s1"]), 3, vec![own()]),
            (blocked("source_cap_differs"), 3, 1)
        );
        let unknown = reply(404, r#"{"error":{"code":"not_found"}}"#);
        assert_eq!(
            opened_as(opened(&[]), 2, vec![own(), unknown]),
            (blocked("source_has_no_starts"), 3, 2)
        );
        assert_eq!(
            opened_as(MemoryRecord::default(), 2, vec![]),
            (blocked("source_record_incomplete"), 0, 0)
        );
        let s = script(vec![]);
        assert_eq!(
            run(client(&s).open_start(2)),
            Err(MusicSourceError::NoSlot("source_record_unavailable"))
        );
        let plain = run(client(&s).start_fetch(&fetch(None)));
        assert_eq!(
            plain.unwrap_err(),
            MusicSourceError::NoSlot("source_start_required")
        );
        assert!(s.sent.borrow().is_empty());
    }

    /// Lets another caller open a start after this one's room check and before its answer.
    struct Overtaken<'a> {
        script: &'a Script,
        by: RefCell<Option<HttpMusicSource<&'a Script, Rc<MemoryRecord>>>>,
        got: RefCell<Option<Result<Option<StartId>, MusicSourceError>>>,
    }

    impl HttpTransport for &Overtaken<'_> {
        async fn send(&self, request: HttpRequest, ms: u32) -> Reply {
            if request.url.ends_with("/v1/starts") {
                if let Some(other) = self.by.take() {
                    self.got.replace(Some(run(other.open_start(2))));
                }
            }
            self.script.send(request, ms).await
        }
        async fn sleep_ms(&self, _: u32) {}
    }

    #[test]
    fn two_callers_that_open_at_once_never_both_get_the_last_slot() {
        let s = script(vec![
            reply(200, OWN),
            reply(200, OWN),
            reply(201, r#"{"id":"s2"}"#),
            reply(201, r#"{"id":"s3"}"#),
            reply(200, r#"{"state":"closed"}"#),
        ]);
        let record = Rc::new(opened(&["s1"]));
        let race = Overtaken {
            script: &s,
            by: RefCell::new(Some(client(&s).recorded_in(record.clone()))),
            got: RefCell::default(),
        };
        let config = client(&s).config().clone();
        let source = HttpMusicSource::new(config, &race).recorded_in(record.clone());
        let late = run(source.open_start(2));
        let first = race.got.take().unwrap().unwrap();
        assert_eq!(first.unwrap().to_string(), "s2");
        assert_eq!(late, Err(MusicSourceError::NoSlot("waiting_for_slot")));
        let open = standing(&record.lines.borrow()).open;
        let held: Vec<_> = open.iter().map(|start| start.id.as_str()).collect();
        assert_eq!(held, ["s1", "s2"], "the late start was closed again");
        assert!(s.sent.borrow()[4].url.ends_with("/v1/starts/s3"));
    }

    #[test]
    fn unknown_earlier_jobs_need_the_sources_own_word() {
        let begins = |begins: &str| {
            let (at, begins) = (0, begins.to_owned());
            let record = MemoryRecord::default();
            record.lines.borrow_mut().push(Line::Begins { at, begins });
            record
        };
        let plain = || {
            let record = begins(FROM_THE_FIRST);
            let send = "POST /v1/jobs".to_owned();
            let (n, at, label, body) = (1, 0, "nntune".to_owned(), None);
            let line = Line::Sent {
                n,
                at,
                send,
                label,
                body,
            };
            record.lines.borrow_mut().push(line);
            record
        };
        let lost = || {
            let (at, begins_again) = (0, AFTER_A_LOSS.to_owned());
            let record = begins(BEFORE_THE_STARTS);
            let begins = begins_again;
            record.lines.borrow_mut().push(Line::Begins { at, begins });
            record
        };
        let open = |record: MemoryRecord, unsettled: &str| {
            let own = format!(r#"{{"label":"nntune","max_jobs_in_flight":2{unsettled}}}"#);
            let s = script(vec![reply(200, &own), reply(201, r#"{"id":"s9"}"#)]);
            let source = client(&s).recorded_in(record);
            run(source.open_start(2)).map(|id| id.unwrap().to_string())
        };
        let (none, some) = (r#","jobs_without_start":0"#, r#","jobs_without_start":1"#);
        let blocked = |why| Err(MusicSourceError::NoSlot(why));
        let unknown = || begins(BEFORE_THE_STARTS);
        let first = || begins(FROM_THE_FIRST);
        for record in [&unknown as &dyn Fn() -> MemoryRecord, &plain, &first] {
            assert_eq!(open(record(), none), Ok("s9".into()));
            assert_eq!(open(record(), some), blocked("source_jobs_unsettled"));
            assert_eq!(open(record(), ""), blocked("source_record_incomplete"));
        }
        for (at, answer) in [
            (0, blocked("source_ledger_restored")),
            (-1_199, blocked("source_ledger_restored")),
            (-1_200, Ok("s9".into())),
        ] {
            let record = unknown();
            let (restore, cutoff) = (at, at);
            let line = Line::Restored {
                at,
                restore,
                cutoff,
            };
            record.lines.borrow_mut().push(line);
            assert_eq!(open(record, none), answer, "restored at {at}");
        }
        for record in [lost(), begins("after earlier requests")] {
            assert_eq!(open(record, none), blocked("source_record_incomplete"));
        }
    }

    #[test]
    fn only_a_closed_that_no_restore_can_undo_frees_a_slot() {
        let first = StartId::parse("s1").unwrap();
        for (answer, freed) in [
            (reply(200, r#"{"state":"closed"}"#), true),
            (reply(200, r#"{"state":"running"}"#), false),
            (reply(404, r#"{"error":{"code":"not_found"}}"#), false),
            (reply(503, ""), false),
            (Err(crate::TransportError::Timeout), false),
        ] {
            let s = script(vec![reply(200, OWN), answer]);
            let source = client(&s).recorded_in(opened(&["s1"]));
            source.record.now.set(100);
            assert_eq!(run(source.close_start(&first)), freed);
            let held = || standing(&source.record.lines.borrow()).open.len();
            assert_eq!(held(), usize::from(!freed));
            let cut = |cutoff| Line::Restored {
                at: 200,
                restore: cutoff,
                cutoff,
            };
            source.record.lines.borrow_mut().push(cut(101));
            assert_eq!(held(), usize::from(!freed), "answered before the cutoff");
            let late = source.record.lines.borrow().len() - 2;
            source.record.lines.borrow_mut().push(cut(100));
            assert_eq!(held(), 1, "a restore can undo the answer");
            source.record.lines.borrow_mut().pop();
            source.record.lines.borrow_mut().swap(late, late + 1);
            assert_eq!(
                held(),
                1,
                "a restore came between the question and its answer"
            );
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
    fn a_start_that_the_source_ended_first_sent_nothing_that_can_run() {
        let ended = r#"{"error":{"code":"start_closed"}}"#;
        let s = script(vec![reply(410, ended)]);
        let answer = start(&s, &fetch(None)).unwrap_err();
        assert_eq!(answer, MusicSourceError::NoSlot("source_start_closed"));
    }

    #[test]
    fn a_start_sends_type_id_quality_once_and_checks_the_echo() {
        let s = script(vec![reply(202, JOB)]);
        let job = start(&s, &fetch(None));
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
        let echo = start(&s, &fetch(None));
        assert!(matches!(echo, Err(MusicSourceError::BadResponse(_))));

        let s = script(vec![Err(crate::TransportError::Timeout)]);
        let res = start(&s, &fetch(None));
        assert_eq!(
            (res, s.sent.borrow().len()),
            (Err(MusicSourceError::Timeout), 1)
        );

        let s = script(vec![]);
        let res = start(&s, &fetch(Some("http://app.example.com/cb")));
        assert!(matches!(res, Err(MusicSourceError::InvalidInput(_))));

        let s = script(vec![reply(202, JOB)]);
        let callback = "https://app.example.com/cb";
        start(&s, &fetch(Some(callback))).unwrap();
        let sent = &s.sent.borrow()[0];
        let body: serde_json::Value = serde_json::from_slice(sent.body.as_ref().unwrap()).unwrap();
        assert_eq!(body["callback_url"], callback);

        let s = script(vec![reply(202, JOB)]);
        let live = FetchRequest {
            live: true,
            ..fetch(None)
        };
        start(&s, &live).unwrap();
        let body: serde_json::Value =
            serde_json::from_slice(s.sent.borrow()[0].body.as_ref().unwrap()).unwrap();
        assert_eq!(body["priority"], "live");

        let s = script(vec![reply(202, JOB)]);
        let config = client(&s).config().clone().with_quality(7);
        let _ = start_with(HttpMusicSource::new(config, &s), &fetch(None));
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
            let refused = link(&s, "01-03.flac", 0);
            assert!(
                matches!(refused, Err(MusicSourceError::BadResponse(_))),
                "{bad}: {refused:?}"
            );
            assert_eq!(s.sent.borrow().len(), 1, "only the listing is requested");
        }
    }

    #[test]
    fn an_unreadable_listing_retries_without_caching_the_bad_reply() {
        let url = "https://music.example.com/x";
        let s = script(vec![
            reply(200, "not json"),
            reply(200, &listing("j1", 900, url, "audio/flac")),
        ]);
        let source = client(&s);
        let job = JobId::parse("j1").unwrap();
        let file = FileId::parse("01-03.flac").unwrap();
        let read = || run(source.signed_link(&job, &file, &|| 0));
        let error = read().unwrap_err();
        assert_eq!(error, MusicSourceError::UnreadableListing);
        assert!(error.is_retryable());
        assert_eq!(read().unwrap().url, url);
        assert_eq!(read().unwrap().url, url);
        assert_eq!(s.sent.borrow().len(), 2);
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
        let overlong = Err(MusicSourceError::BadResponse("signed link too long-lived"));
        for (exp, want) in [
            (1_001, Ok(1_001)),
            (1_960, Ok(1_960)),
            (999, Err(MusicSourceError::LinkExpired)),
            (1_000, Err(MusicSourceError::LinkExpired)),
            (1_961, overlong),
        ] {
            let s = script(vec![reply(200, &listing("j1", exp, url, "audio/flac"))]);
            let got = link(&s, "01-03.flac", 1_000).map(|l| l.expires_at_unix);
            assert_eq!(got, want, "{exp}");
        }
    }
}
