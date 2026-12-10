//! The per-recording `explicit` flag. Reads serve what `public.recording_explicit`
//! holds; recordings without a fresh answer are queued and, after the response,
//! read from their titles and, only when [`DEEZER_LOOKUP`] is on, looked up at
//! Deezer by ISRC (docs/guardrails.md, "Deezer").

use std::cell::RefCell;
use std::collections::HashMap;

use nntune_music_source::transport::{HttpRequest, Method};
use nntune_music_source::HttpTransport;
use tokio_postgres::types::Type;

use crate::handlers::StoreError;
use crate::postgres::PgQuery;

/// How long a lookup with no answer stands before it is asked again. An answer
/// (true or false) is kept until something needs it re-checked.
pub const NO_ANSWER_TTL_SECS: i64 = 7 * 86_400;
/// Off until the owner approves Deezer's terms for NNTune (docs/guardrails.md,
/// "Deezer"); turning it on is this one line.
pub const DEEZER_LOOKUP: bool = false;
/// Recordings one request may send to Deezer.
pub const FILL_CAP: usize = 6;
const REQUEST_TIMEOUT_MS: u32 = 2_000;
const PACE_MS: u32 = 150;

pub const READ_SQL: &str =
    "SELECT recording_mbid::text, explicit, checked_at FROM public.recording_explicit \
     WHERE recording_mbid = ANY($1::text[]::uuid[])";

/// Takes the recordings whose row is absent or stale, so a concurrent request
/// skips them. An existing `explicit` stays until an answer replaces it.
const CLAIM_SQL: &str = "INSERT INTO public.recording_explicit AS r (recording_mbid, checked_at) \
     SELECT m::uuid, $2 FROM unnest($1::text[]) AS m \
     ON CONFLICT (recording_mbid) DO UPDATE SET checked_at = $2 \
     WHERE r.explicit IS NULL AND r.checked_at < $2 - $3 \
     RETURNING recording_mbid::text";

/// The recording's and its release's titles, which are all the free text the
/// mirror holds (no disambiguation, annotation or explicit column), and its ISRCs.
const MIRROR_SQL: &str = "SELECT r.mbid::text, r.title, rel.title, \
     (SELECT (array_agg(i.isrc ORDER BY i.isrc))[1:5] FROM public.mb_recording_isrc i \
      WHERE i.recording_mbid = r.mbid) \
     FROM public.mb_recording r LEFT JOIN public.mb_release rel ON rel.mbid = r.release_mbid \
     WHERE r.mbid = ANY($1::text[]::uuid[])";

/// Puts a claim back so the recordings it covers are asked again in
/// [`RETRY_AFTER_SECS`], not after the full TTL, when Deezer stopped the batch.
const RELEASE_SQL: &str = "UPDATE public.recording_explicit \
     SET checked_at = $2 - $3 + $4 \
     WHERE recording_mbid = ANY($1::text[]::uuid[]) AND checked_at = $2";
const RETRY_AFTER_SECS: i64 = 3_600;

const WRITE_SQL: &str = "UPDATE public.recording_explicit r SET explicit = a.explicit \
     FROM unnest($1::text[], $2::bool[]) AS a(mbid, explicit) WHERE r.recording_mbid = a.mbid::uuid";

#[derive(Debug, PartialEq, Eq)]
pub enum Answer {
    Explicit(bool),
    /// Deezer does not know the ISRC.
    NoData,
    /// Quota, rate limit or anything unreadable: stop asking for now.
    Refused,
}

pub fn parse_answer(status: u16, body: &[u8]) -> Answer {
    let Ok(body) = serde_json::from_slice::<serde_json::Value>(body) else {
        return Answer::Refused;
    };
    if let Some(error) = body.get("error") {
        return if error["code"] == 800 {
            Answer::NoData
        } else {
            Answer::Refused
        };
    }
    // `false` is "Deezer does not flag it", which includes edited versions and
    // tracks with no parental advice; the badge only needs `true`.
    match (status, body["explicit_lyrics"].as_bool()) {
        (200, Some(explicit)) => Answer::Explicit(explicit),
        _ => Answer::Refused,
    }
}

/// Only a lookup with no answer goes stale; an answer stays. Every row is
/// served; staleness only queues another lookup.
pub fn is_stale(explicit: Option<bool>, checked_at: i64, now: i64) -> bool {
    explicit.is_none() && checked_at < now - NO_ANSWER_TTL_SECS
}

/// MusicBrainz says so in the title: a bracketed group that is only "explicit"
/// or "clean" (optionally "version"), as in "Song (Explicit)". A bare word or
/// longer note ("clean intro") says nothing about the lyrics.
pub fn from_title(title: &str) -> Option<bool> {
    let lower = title.to_lowercase();
    [('(', ')'), ('[', ']')]
        .into_iter()
        .find_map(|(open, close)| {
            lower
                .split(open)
                .skip(1)
                .find_map(|rest| match rest.split_once(close)?.0.trim() {
                    "explicit" | "explicit version" => Some(true),
                    "clean" | "clean version" => Some(false),
                    _ => None,
                })
        })
}

// Shared by every request the isolate is serving at once, so one request may
// take another's misses or drop its own past the cap; the next read notes them again.
thread_local! {
    static MISSES: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
}

pub fn note_misses(mbids: impl IntoIterator<Item = String>) {
    MISSES.with_borrow_mut(|queue| {
        for mbid in mbids {
            if queue.len() < FILL_CAP && !queue.contains(&mbid) {
                queue.push(mbid);
            }
        }
    });
}

pub fn take_misses() -> Vec<String> {
    MISSES.take()
}

/// What the read statement returned, and which recordings need a lookup.
pub fn split_rows(
    rows: &[tokio_postgres::Row],
    wanted: &[&str],
    now: i64,
) -> Result<HashMap<String, Option<bool>>, StoreError> {
    let mut flags = HashMap::new();
    let mut stale = std::collections::HashSet::new();
    for row in rows {
        let mbid: String = row.try_get(0).map_err(|_| StoreError)?;
        let explicit: Option<bool> = row.try_get(1).map_err(|_| StoreError)?;
        let checked_at: i64 = row.try_get(2).map_err(|_| StoreError)?;
        if is_stale(explicit, checked_at, now) {
            stale.insert(mbid.clone());
        }
        flags.insert(mbid, explicit);
    }
    note_misses(
        wanted
            .iter()
            .filter(|mbid| !flags.contains_key(**mbid) || stale.contains(**mbid))
            .map(|mbid| mbid.to_string()),
    );
    Ok(flags)
}

/// First `true`/`false` among the ISRCs; `Err` when Deezer says stop.
async fn lookup(transport: &impl HttpTransport, isrcs: &[String]) -> Result<Option<bool>, ()> {
    for isrc in isrcs {
        if isrc.len() != 12 || !isrc.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        let request = HttpRequest {
            method: Method::Get,
            url: format!("https://api.deezer.com/track/isrc:{isrc}"),
            headers: vec![("User-Agent".into(), "nntune".into())],
            body: None,
        };
        let sent = transport.send(request, REQUEST_TIMEOUT_MS).await;
        transport.sleep_ms(PACE_MS).await;
        match sent.map(|response| parse_answer(response.status, &response.body)) {
            Ok(Answer::Explicit(explicit)) => return Ok(Some(explicit)),
            Ok(Answer::NoData) => {}
            Ok(Answer::Refused) | Err(_) => return Err(()),
        }
    }
    Ok(None)
}

async fn save(app: &impl PgQuery, mbids: &[String], values: &[bool]) -> Result<(), StoreError> {
    if mbids.is_empty() {
        return Ok(());
    }
    app.execute_typed(
        WRITE_SQL,
        &[(&mbids, Type::TEXT_ARRAY), (&values, Type::BOOL_ARRAY)],
    )
    .await
    .map(drop)
    .map_err(|_| StoreError)
}

/// Claims the queued recordings, asks Deezer for each one's ISRCs in turn and
/// stores the answers. Returns how many recordings it claimed and answered.
pub async fn fill(
    app: &impl PgQuery,
    mirror: &impl PgQuery,
    transport: &impl HttpTransport,
    mbids: &[String],
    now: i64,
    deezer: bool,
) -> Result<(usize, usize), StoreError> {
    let claimed: Vec<String> = app
        .query_typed(
            CLAIM_SQL,
            &[
                (&mbids, Type::TEXT_ARRAY),
                (&now, Type::INT8),
                (&NO_ANSWER_TTL_SECS, Type::INT8),
            ],
        )
        .await
        .map_err(|_| StoreError)?
        .iter()
        .map(|row| row.try_get(0).map_err(|_| StoreError))
        .collect::<Result<_, _>>()?;
    if claimed.is_empty() {
        return Ok((0, 0));
    }
    let (mut titled, mut values) = (Vec::new(), Vec::new());
    let mut ask: Vec<(String, Vec<String>)> = Vec::new();
    for row in mirror
        .query_typed(MIRROR_SQL, &[(&claimed, Type::TEXT_ARRAY)])
        .await
        .map_err(|_| StoreError)?
    {
        let mbid: String = row.try_get(0).map_err(|_| StoreError)?;
        let title: String = row.try_get(1).map_err(|_| StoreError)?;
        let release: Option<String> = row.try_get(2).map_err(|_| StoreError)?;
        let isrcs: Option<Vec<String>> = row.try_get(3).map_err(|_| StoreError)?;
        let said = from_title(&title).or_else(|| release.as_deref().and_then(from_title));
        match (said, isrcs) {
            (Some(explicit), _) => {
                titled.push(mbid);
                values.push(explicit);
            }
            (None, Some(isrcs)) if deezer => ask.push((mbid, isrcs)),
            (None, _) => {}
        }
    }
    // Each answer is saved before the next lookup, so a deadline loses none.
    save(app, &titled, &values).await?;
    let mut answered = titled.len();
    for (at, (mbid, isrcs)) in ask.iter().enumerate() {
        match lookup(transport, isrcs).await {
            Ok(Some(explicit)) => {
                save(app, std::slice::from_ref(mbid), &[explicit]).await?;
                answered += 1;
            }
            Ok(None) => {}
            Err(()) => {
                let unasked: Vec<String> = ask[at..].iter().map(|(mbid, _)| mbid.clone()).collect();
                app.execute_typed(
                    RELEASE_SQL,
                    &[
                        (&unasked, Type::TEXT_ARRAY),
                        (&now, Type::INT8),
                        (&NO_ANSWER_TTL_SECS, Type::INT8),
                        (&RETRY_AFTER_SECS, Type::INT8),
                    ],
                )
                .await
                .map_err(|_| StoreError)?;
                break;
            }
        }
    }
    Ok((claimed.len(), answered))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nntune_music_source::transport::{HttpResponse, TransportError};
    use std::cell::Cell;

    #[test]
    fn deezer_bodies_map_to_one_answer() {
        let answer = |status, body: &str| parse_answer(status, body.as_bytes());
        assert_eq!(
            answer(200, r#"{"id":1,"explicit_lyrics":true}"#),
            Answer::Explicit(true)
        );
        assert_eq!(
            answer(200, r#"{"id":1,"explicit_lyrics":false}"#),
            Answer::Explicit(false)
        );
        let no_data = r#"{"error":{"type":"DataException","message":"no data","code":800}}"#;
        assert_eq!(answer(200, no_data), Answer::NoData);
        let quota = r#"{"error":{"type":"Exception","message":"Quota limit exceeded","code":4}}"#;
        for status in [200, 429] {
            assert_eq!(answer(status, quota), Answer::Refused);
        }
        for body in ["", "<html>", r#"{"id":1}"#, r#"{"explicit_lyrics":"yes"}"#] {
            assert_eq!(answer(200, body), Answer::Refused);
        }
        assert_eq!(answer(500, r#"{"explicit_lyrics":true}"#), Answer::Refused);
    }

    #[test]
    fn only_a_bracketed_explicit_or_clean_note_counts_as_musicbrainz_text() {
        assert_eq!(from_title("Song (Explicit)"), Some(true));
        assert_eq!(from_title("Song [clean version] (live)"), Some(false));
        assert_eq!(from_title("Song (Clean]"), None);
        assert_eq!(from_title("Song (Explicit"), None);
        assert_eq!(from_title("Clean"), None);
        assert_eq!(from_title("Heavy (clean intro)"), None);
        assert_eq!(from_title("Not Explicit Enough"), None);
    }

    #[test]
    fn a_row_goes_stale_after_its_states_ttl() {
        let now = 10_000_000;
        assert!(!is_stale(Some(true), 0, now));
        assert!(!is_stale(Some(false), 0, now));
        assert!(!is_stale(None, now - NO_ANSWER_TTL_SECS, now));
        assert!(is_stale(None, now - NO_ANSWER_TTL_SECS - 1, now));
        assert!(!is_stale(None, now, now));
    }

    #[test]
    fn the_queue_keeps_six_distinct_recordings_and_empties_on_take() {
        let ids = |n: usize| (0..n).map(|i| format!("id-{}", i % 8));
        note_misses(ids(20));
        note_misses(ids(3));
        let taken = take_misses();
        assert_eq!(taken.len(), FILL_CAP);
        assert_eq!(taken[0], "id-0");
        assert!(take_misses().is_empty());
    }

    struct Scripted {
        replies: Vec<(u16, &'static str)>,
        sent: Cell<usize>,
    }

    impl HttpTransport for Scripted {
        async fn send(&self, _: HttpRequest, _: u32) -> Result<HttpResponse, TransportError> {
            let (status, body) = self.replies[self.sent.get()];
            self.sent.set(self.sent.get() + 1);
            Ok(HttpResponse {
                status,
                headers: Vec::new(),
                body: body.as_bytes().to_vec(),
            })
        }
        async fn sleep_ms(&self, _: u32) {}
    }

    #[tokio::test]
    async fn lookup_stops_at_the_first_answer_or_the_first_refusal() {
        let isrcs = ["USAAA2400001", "USAAA2400002", "USAAA2400003", "bad"].map(String::from);
        let no_data = (200, r#"{"error":{"code":800}}"#);
        let yes = (200, r#"{"explicit_lyrics":true}"#);
        let quota = (200, r#"{"error":{"code":4}}"#);
        let run = |replies: Vec<(u16, &'static str)>| async {
            let transport = Scripted {
                replies,
                sent: Cell::new(0),
            };
            (lookup(&transport, &isrcs).await, transport.sent.get())
        };
        assert_eq!(run(vec![no_data, yes, quota]).await, (Ok(Some(true)), 2));
        assert_eq!(run(vec![no_data, no_data, no_data]).await, (Ok(None), 3));
        // The malformed code never leaves the Worker.
        assert_eq!(run(vec![no_data, quota, yes]).await, (Err(()), 2));
    }
}
