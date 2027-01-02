//! The record of source starts in PostgreSQL, through the client that uses it.

use std::cell::Cell;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::Arc;
use std::task::{Context, Poll};

use nntune_music_source::transport::{HttpRequest, HttpResponse, Method, TransportError};
use nntune_music_source::{FetchKind, FetchRequest, HttpMusicSource, HttpTransport, MusicSource};
use nntune_music_source::{MusicSourceConfig, MusicSourceError, SourceId, StartId};
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;
use tokio_postgres::{config::Host, Client, Config, NoTls};

use super::source_record::PgSourceRecord;

const LIMIT: u32 = 2;
/// The time of the test. The made-up starts were `LONG_AGO`, a minute apart.
const NOW: i64 = 1_800_000_000;
const LONG_AGO: i64 = NOW - 10_000_000;

/// Counts the bytes that the database sends.
struct Counted(TcpStream, Arc<AtomicUsize>);

impl AsyncRead for Counted {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let done = Pin::new(&mut self.0).poll_read(cx, buf);
        self.1.fetch_add(buf.filled().len() - before, Relaxed);
        done
    }
}

impl AsyncWrite for Counted {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        Pin::new(&mut self.0).poll_write(cx, buf)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

async fn connect(schema: &str) -> (Client, Arc<AtomicUsize>) {
    let url = std::env::var("NNTUNE_TEST_DATABASE_URL").expect("the disposable Actions database");
    let mut config: Config = url.parse().unwrap();
    assert_eq!(config.get_dbname(), Some("nntune_track_requests_ci"));
    config.dbname("nntune_fulfilment_ci");
    config.options(format!("-c search_path={schema}"));
    let [Host::Tcp(host)] = config.get_hosts() else {
        panic!("one host")
    };
    assert_eq!(host, "127.0.0.1");
    let socket = TcpStream::connect((host.as_str(), config.get_ports()[0]));
    let read = Arc::new(AtomicUsize::new(0));
    let socket = Counted(socket.await.unwrap(), read.clone());
    let (client, connection) = config.connect_raw(socket, NoTls).await.unwrap();
    tokio::spawn(async move { connection.await.unwrap() });
    (client, read)
}

/// A new record in a schema of its own, with `closed` starts that are long over.
async fn record(schema: &str, closed: i64) -> Client {
    record_with_schema(schema, closed, include_str!("../../source_record.sql")).await
}

async fn record_with_schema(schema: &str, closed: i64, table: &str) -> Client {
    let (owner, _) = connect(schema).await;
    let new = format!("DROP SCHEMA IF EXISTS {schema} CASCADE; CREATE SCHEMA {schema}; {table}");
    owner.batch_execute(&new).await.unwrap();
    let lines = format!(
        r#"INSERT INTO source_requests (seq, line) VALUES (1, '{{"at": 1, "begins": "before the first start"}}');
        INSERT INTO source_requests (seq, line)
        SELECT 6 * s + part + 2, CASE part
            WHEN 0 THEN jsonb_build_object('n', 3 * s + 1, 'at', t, 'label', 'nntune', 'send', 'POST /v1/starts')
            WHEN 1 THEN jsonb_build_object('n', 3 * s + 1, 'at', t, 'status', 201, 'start', 'old-' || s)
            WHEN 2 THEN jsonb_build_object('n', 3 * s + 2, 'at', t, 'label', 'nntune',
                'send', 'POST /v1/starts/old-' || s, 'body', '{{"id": "t1", "type": "track", "quality": 6}}'::jsonb)
            WHEN 3 THEN jsonb_build_object('n', 3 * s + 2, 'at', t, 'status', 202, 'job', 'job-' || s)
            WHEN 4 THEN jsonb_build_object('n', 3 * s + 3, 'at', t + 30, 'label', 'nntune',
                'send', 'DELETE /v1/starts/old-' || s)
            ELSE jsonb_build_object('n', 3 * s + 3, 'at', t + 30, 'status', 200, 'state', 'closed')
        END
        FROM generate_series(0, {closed} - 1) s, generate_series(0, 5) part,
            LATERAL (SELECT {LONG_AGO} + 60 * s AS t) at;
        ANALYZE source_requests;"#
    );
    owner.batch_execute(&lines).await.unwrap();
    owner
}

/// A source whose jobs end at once.
#[derive(Default)]
struct Source {
    opened: Cell<u32>,
    closes: Cell<u32>,
}

impl HttpTransport for &Source {
    async fn send(&self, request: HttpRequest, _: u32) -> Result<HttpResponse, TransportError> {
        let path = request.url.strip_prefix("https://source.test").unwrap();
        let (status, body) = match (request.method, path) {
            (Method::Get, "/v1/keys/self") => (
                200,
                json!({"label": "nntune", "max_jobs_in_flight": LIMIT, "jobs_without_start": 0}),
            ),
            (Method::Post, "/v1/starts") => {
                self.opened.set(self.opened.get() + 1);
                (201, json!({"id": format!("new-{}", self.opened.get())}))
            }
            (Method::Post, _) => {
                let (kind, state) = ("track", "queued");
                let job = json!({"id": "j1", "type": kind, "catalog_id": "t1", "status": state});
                (202, job)
            }
            (Method::Delete, _) => {
                self.closes.set(self.closes.get() + 1);
                (200, json!({"state": "closed"}))
            }
            (Method::Get, _) => unreachable!("{path}"),
        };
        let (headers, body) = (vec![], body.to_string().into());
        Ok(HttpResponse {
            status,
            headers,
            body,
        })
    }
    async fn sleep_ms(&self, _: u32) {}
}

type Starts<'a> = HttpMusicSource<&'a Source, PgSourceRecord<Client, fn() -> i64>>;

fn starts(source: &Source, client: Client) -> Starts<'_> {
    let config = MusicSourceConfig::from_settings("https://source.test", "test-key").unwrap();
    let now: fn() -> i64 = || NOW;
    HttpMusicSource::new(config, source).recorded_in(PgSourceRecord::new(client, now))
}

async fn start_once(starts: &Starts<'_>) {
    let start = starts.open_start(LIMIT).await.unwrap().unwrap();
    let fetch = FetchRequest {
        kind: FetchKind::Track,
        source_id: SourceId::parse("t1").unwrap(),
        client_ref: SourceId::parse("r1").unwrap(),
        callback_url: None,
        live: false,
    };
    starts.start_as(&fetch, Some(&start)).await.unwrap();
    assert!(starts.close_start(&start).await);
}

fn old(start: u32) -> StartId {
    StartId::parse(&format!("old-{start}")).unwrap()
}

const INCOMPLETE: MusicSourceError = MusicSourceError::NoSlot("source_record_incomplete");

#[tokio::test]
async fn a_start_reads_no_more_of_a_long_record_than_of_a_short_one() {
    let mut read = Vec::new();
    for closed in [100, 3_000] {
        record("record_length", closed).await;
        let (client, bytes) = connect("record_length").await;
        let source = Source::default();
        let starts = starts(&source, client);
        // The first one after an upgrade still reads all of it.
        start_once(&starts).await;
        bytes.store(0, Relaxed);
        start_once(&starts).await;
        read.push(bytes.load(Relaxed));
        println!(
            "{closed} closed starts: one start read {} bytes",
            read.last().unwrap()
        );
    }
    assert!(read[1] < read[0] + 2_000, "{read:?} bytes");
}

#[tokio::test]
async fn a_lost_line_stops_every_new_start_however_old_it_is() {
    for lost in ["3", "(SELECT max(seq) - 1 FROM source_requests)"] {
        let owner = record("record_loss", 100).await;
        let source = Source::default();
        let starts = starts(&source, connect("record_loss").await.0);
        start_once(&starts).await;
        let lose = format!(
            "ALTER TABLE source_requests DISABLE TRIGGER USER;
             DELETE FROM source_requests WHERE seq = {lost};
             ALTER TABLE source_requests ENABLE TRIGGER USER;"
        );
        owner.batch_execute(&lose).await.unwrap();
        for _ in 0..2 {
            assert_eq!(starts.open_start(LIMIT).await, Err(INCOMPLETE));
        }
        assert_eq!(source.opened.get(), 1, "the source was not asked");
    }
}

#[tokio::test]
async fn a_start_that_only_the_app_knows_marks_the_record_and_an_old_one_does_not() {
    record("record_held", 100).await;
    let source = Source::default();
    let starts = starts(&source, connect("record_held").await.0);
    start_once(&starts).await;
    starts.settle_starts(&[old(0), old(99)]).await;
    start_once(&starts).await;
    starts.settle_starts(&[old(0), old(100)]).await;
    assert_eq!(starts.open_start(LIMIT).await, Err(INCOMPLETE));
}

#[tokio::test]
async fn a_restore_of_the_source_reopens_starts_that_closed_long_ago() {
    let owner = record("record_restore", 100).await;
    let source = Source::default();
    let starts = starts(&source, connect("record_restore").await.0);
    start_once(&starts).await;
    // The last three old starts closed at the cutoff or after it. The restore was an hour ago.
    let restored = format!(
        "INSERT INTO source_requests SELECT max(seq) + 1, jsonb_build_object('at', {NOW} - 3600,
             'restore', {LONG_AGO}, 'cutoff', {LONG_AGO} + 60 * 97 + 30) FROM source_requests"
    );
    owner.batch_execute(&restored).await.unwrap();
    let full = Err(MusicSourceError::NoSlot("waiting_for_slot"));
    assert_eq!(starts.open_start(LIMIT).await, full);
    source.closes.set(0);
    starts.settle_starts(&[]).await;
    assert_eq!(source.closes.get(), 3, "the new start is not due yet");
    start_once(&starts).await;
}

#[tokio::test]
async fn callers_on_their_own_connections_never_share_the_last_slot() {
    record("record_race", 100).await;
    let source = Source::default();
    let mut callers = Vec::new();
    for _ in 0..6 {
        callers.push(starts(&source, connect("record_race").await.0));
    }
    let opened = callers.iter().map(|caller| caller.open_start(LIMIT));
    let opened = futures_util::future::join_all(opened).await;
    let got = opened.iter().filter(|start| start.is_ok()).count();
    assert_eq!(got, LIMIT as usize, "{opened:?}");
    let full = Err(MusicSourceError::NoSlot("waiting_for_slot"));
    assert_eq!(callers[0].open_start(LIMIT).await, full);
}

#[tokio::test]
async fn upgrading_keeps_open_starts_and_leaves_old_lines_untouched() {
    // The original source_record.sql, including its append-only triggers.
    const ORIGINAL: &str = "CREATE TABLE source_requests (
    seq bigint PRIMARY KEY,
    line jsonb NOT NULL
);
CREATE FUNCTION source_requests_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'source_requests is append-only';
END $$;
CREATE TRIGGER source_requests_no_change BEFORE UPDATE OR DELETE ON source_requests
    FOR EACH ROW EXECUTE FUNCTION source_requests_append_only();
CREATE TRIGGER source_requests_no_truncate BEFORE TRUNCATE ON source_requests
    FOR EACH STATEMENT EXECUTE FUNCTION source_requests_append_only();";
    let owner = record_with_schema("record_upgrade", 100, ORIGINAL).await;
    owner.batch_execute(&format!(
        r#"INSERT INTO source_requests VALUES
            (602, jsonb_build_object('n', 301, 'at', {LONG_AGO} + 6000, 'label', 'nntune', 'send', 'POST /v1/starts')),
            (603, jsonb_build_object('n', 301, 'at', {LONG_AGO} + 6000, 'status', 201, 'start', 'old-100'));
        CREATE TEMP TABLE original AS SELECT * FROM source_requests;"#
    )).await.unwrap();
    for _ in 0..2 {
        owner
            .batch_execute(include_str!("../../source_record.sql"))
            .await
            .unwrap();
    }
    let source = Source::default();
    let starts = starts(&source, connect("record_upgrade").await.0);
    start_once(&starts).await;
    let checkpoint = owner
        .query_one(
            "SELECT ARRAY(SELECT item->>'start' FROM jsonb_array_elements(kept->'lines') item
                          WHERE item ? 'start') FROM source_requests WHERE kept IS NOT NULL",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(checkpoint.get::<_, Vec<String>>(0), ["old-100"]);
    starts.settle_starts(&[]).await;
    assert_eq!(source.closes.get(), 2);
    start_once(&starts).await;
    assert!(owner.query(
        "SELECT * FROM original EXCEPT SELECT seq, line FROM source_requests WHERE kept IS NULL", &[]
    ).await.unwrap().is_empty());
}
