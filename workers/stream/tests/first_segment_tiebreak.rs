use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread;
use std::time::Duration;

use nntune_stream::cache::ContentCache;
use nntune_stream::grant;
use nntune_stream::meter::MemoryMeter;
use nntune_stream::nntp::UpstreamTimeouts;
use nntune_stream::play::{play, play_with_timeouts, PlayError, PlayInput, PlayStream, StreamPool};
use nntune_stream::pool::Pool;
use nntune_stream::yenc::{self, PartSpec};

const SECRET: &[u8] = b"first-segment-tiebreak-secret";
const NOW_UNIX: u64 = 1_700_000_000;
const EXP_UNIX: u64 = NOW_UNIX + 900;
const CIPHER_KEY: u8 = 0x5A;

const SEG_LEN: usize = 20_000;

fn fixture_track(tag: &str, len: usize) -> (Vec<u8>, Vec<String>, Server) {
    let mut plain = Vec::with_capacity(len);
    for i in 0..len {
        plain.push(((i * 7919 + tag.len()) % 256) as u8);
    }
    let ciphered: Vec<u8> = plain.iter().map(|b| b ^ CIPHER_KEY).collect();
    let file_crc = yenc::crc32(&ciphered);
    let total = ciphered.len().div_ceil(SEG_LEN) as u32;
    let mut articles = HashMap::new();
    let mut segments = Vec::new();
    for (i, chunk) in ciphered.chunks(SEG_LEN).enumerate() {
        let part = i as u32 + 1;
        let mid = format!("{tag}-seg{i}@synthetic.test");
        articles.insert(
            mid.clone(),
            yenc::encode_part(
                chunk,
                &format!("{tag}.flac"),
                PartSpec {
                    file_size: len as u64,
                    part,
                    total,
                    offset: (i * SEG_LEN) as u64,
                    file_crc: (part == total).then_some(file_crc),
                },
            ),
        );
        segments.push(mid);
    }
    (plain, segments, Server::start(articles))
}

struct Server {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    fetched: Arc<Mutex<Vec<String>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Server {
    fn start(articles: HashMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake NNTP");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let (stop_c, fetched_c) = (Arc::clone(&stop), Arc::clone(&fetched));
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                let (stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                Self::serve(stream, &articles, &fetched_c);
            }
        });
        Self {
            addr,
            stop,
            fetched,
            handle: Some(handle),
        }
    }

    fn serve(stream: TcpStream, articles: &HashMap<String, Vec<u8>>, fetched: &Mutex<Vec<String>>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut reader = BufReader::new(stream.try_clone().expect("clone conn"));
        let mut writer = stream;
        let _ = writer.write_all(b"200 synthetic NNTP ready\r\n");
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            while line.last() == Some(&b'\n') || line.last() == Some(&b'\r') {
                line.pop();
            }
            let cmd = String::from_utf8_lossy(&line).into_owned();
            if let Some(mid) = cmd
                .strip_prefix("BODY ")
                .map(|s| s.trim().trim_matches(|c| c == '<' || c == '>'))
            {
                let full_mid = format!("<{mid}>");
                fetched.lock().expect("fetched log").push(mid.to_string());
                match articles.get(mid) {
                    Some(article) => {
                        let _ =
                            writer.write_all(format!("222 0 {full_mid} follows\r\n").as_bytes());
                        for raw_line in article.split(|&b| b == b'\n') {
                            let text_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                            if text_line.first() == Some(&b'.') {
                                let _ = writer.write_all(b".");
                            }
                            let _ = writer.write_all(text_line);
                            let _ = writer.write_all(b"\r\n");
                        }
                        let _ = writer.write_all(b".\r\n");
                    }
                    None => {
                        let _ = writer.write_all(b"430 no such article\r\n");
                    }
                }
            } else if cmd == "QUIT" {
                let _ = writer.write_all(b"205 bye\r\n");
                break;
            } else {
                let _ = writer.write_all(b"500 unknown command\r\n");
            }
        }
    }

    fn fetched(&self) -> Vec<String> {
        self.fetched.lock().expect("fetched log").clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run(
    server: &Server,
    segments: &[String],
    range: &str,
    ranges: Option<&[(u64, u64)]>,
) -> Outcome {
    let mut pool: StreamPool = Pool::new(4);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();
    let token = grant::issue("user-1", "track-a", EXP_UNIX, SECRET);
    let inp = PlayInput {
        trace_id: None,
        token: &token,
        track_id: "track-a",
        range: Some(range),
        server_addr: server.addr,
        segments,
        segment_ranges: ranges,
        cipher_key: CIPHER_KEY,
        now_unix: NOW_UNIX,
        up_next: None,
    };
    let resp = play(&mut pool, &mut cache, &mut meter, SECRET, &inp).expect("play must not fail");
    let (status, content_range, body_len) =
        (resp.status, resp.content_range.clone(), resp.body_len);
    let mut stream: PlayStream = resp.stream;
    let mut body = Vec::new();
    for chunk in stream.by_ref() {
        body.extend_from_slice(&chunk);
    }
    let finalize = stream.finalize(&mut pool, &mut cache, &mut meter);
    Outcome {
        status,
        content_range,
        body_len,
        body,
        cached: cache.get_track("track-a").map(|b| b.to_vec()),
        finalize_ok: finalize.is_ok(),
    }
}

struct Outcome {
    status: u16,
    content_range: Option<String>,
    body_len: u64,
    body: Vec<u8>,
    cached: Option<Vec<u8>>,
    finalize_ok: bool,
}

#[test]
fn lying_ranges_total_with_seek_at_zero_keeps_provider_total_and_serves() {
    let (plain, segments, server) = fixture_track("ranges-lie", 60_000);
    let lying = [(0u64, 20_000u64), (20_000, 40_000), (40_000, 60_001)];
    let out = run(&server, &segments, "bytes=0-", Some(&lying));
    assert_eq!(out.status, 206);
    assert_eq!(out.content_range.as_deref(), Some("bytes 0-59999/60000"));
    assert_eq!(out.body_len, 60_000);
    assert_eq!(out.body, plain);
    assert!(out.finalize_ok, "provider-win play must finalize cleanly");
    assert_eq!(out.cached.as_deref(), Some(plain.as_slice()));
    assert_eq!(
        server.fetched(),
        vec![
            segments[0].clone(),
            segments[0].clone(),
            segments[1].clone(),
            segments[2].clone(),
        ],
        "disagreeing segment 0 must be discarded, refetched, then corroborated"
    );
}

struct StallServer {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    fetched: Arc<Mutex<Vec<String>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl StallServer {
    fn start(articles: HashMap<String, Vec<u8>>, hang_mid: String) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake NNTP");
        let addr = listener.local_addr().expect("local addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let stop = Arc::new(AtomicBool::new(false));
        let fetched = Arc::new(Mutex::new(Vec::new()));
        let (stop_c, fetched_c) = (Arc::clone(&stop), Arc::clone(&fetched));
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                let (stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                Self::serve(stream, &articles, &hang_mid, &fetched_c, &stop_c);
            }
        });
        Self {
            addr,
            stop,
            fetched,
            handle: Some(handle),
        }
    }

    fn serve(
        stream: TcpStream,
        articles: &HashMap<String, Vec<u8>>,
        hang_mid: &str,
        fetched: &Mutex<Vec<String>>,
        stop: &AtomicBool,
    ) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut reader = BufReader::new(stream.try_clone().expect("clone conn"));
        let mut writer = stream;
        let _ = writer.write_all(b"200 synthetic NNTP ready\r\n");
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            while line.last() == Some(&b'\n') || line.last() == Some(&b'\r') {
                line.pop();
            }
            let cmd = String::from_utf8_lossy(&line).into_owned();
            if let Some(mid) = cmd
                .strip_prefix("BODY ")
                .map(|s| s.trim().trim_matches(|c| c == '<' || c == '>'))
            {
                let full_mid = format!("<{mid}>");
                fetched.lock().expect("fetched log").push(mid.to_string());
                if mid == hang_mid {
                    while !stop.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(5));
                    }
                    break;
                }
                match articles.get(mid) {
                    Some(article) => {
                        let _ =
                            writer.write_all(format!("222 0 {full_mid} follows\r\n").as_bytes());
                        for raw_line in article.split(|&b| b == b'\n') {
                            let text_line = raw_line.strip_suffix(b"\r").unwrap_or(raw_line);
                            if text_line.first() == Some(&b'.') {
                                let _ = writer.write_all(b".");
                            }
                            let _ = writer.write_all(text_line);
                            let _ = writer.write_all(b"\r\n");
                        }
                        let _ = writer.write_all(b".\r\n");
                    }
                    None => {
                        let _ = writer.write_all(b"430 no such article\r\n");
                    }
                }
            } else if cmd == "QUIT" {
                let _ = writer.write_all(b"205 bye\r\n");
                break;
            } else {
                let _ = writer.write_all(b"500 unknown command\r\n");
            }
        }
    }

    fn fetched(&self) -> Vec<String> {
        self.fetched.lock().expect("fetched log").clone()
    }
}

impl Drop for StallServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn truthful_articles(tag: &str, len: usize) -> (Vec<u8>, Vec<String>, HashMap<String, Vec<u8>>) {
    let mut plain = Vec::with_capacity(len);
    for i in 0..len {
        plain.push(((i * 7919 + tag.len()) % 256) as u8);
    }
    let ciphered: Vec<u8> = plain.iter().map(|b| b ^ CIPHER_KEY).collect();
    let file_crc = yenc::crc32(&ciphered);
    let total = ciphered.len().div_ceil(SEG_LEN) as u32;
    let mut articles = HashMap::new();
    let mut segments = Vec::new();
    for (i, chunk) in ciphered.chunks(SEG_LEN).enumerate() {
        let part = i as u32 + 1;
        let mid = format!("{tag}-seg{i}@synthetic.test");
        articles.insert(
            mid.clone(),
            yenc::encode_part(
                chunk,
                &format!("{tag}.flac"),
                PartSpec {
                    file_size: len as u64,
                    part,
                    total,
                    offset: (i * SEG_LEN) as u64,
                    file_crc: (part == total).then_some(file_crc),
                },
            ),
        );
        segments.push(mid);
    }
    (plain, segments, articles)
}

#[test]
fn corroboration_body_stall_settles_and_drops_connection() {
    let (_plain, segments, articles) = truthful_articles("corrob-stall", 60_000);
    assert_eq!(segments.len(), 3);
    let server = StallServer::start(articles, segments[1].clone());
    let lying = [(0u64, 20_000u64), (20_000, 40_000), (40_000, 60_001)];
    let mut pool: StreamPool = Pool::new(4);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();
    let token = grant::issue("user-1", "track-a", EXP_UNIX, SECRET);
    let inp = PlayInput {
        trace_id: None,
        token: &token,
        track_id: "track-a",
        range: Some("bytes=0-"),
        server_addr: server.addr,
        segments: &segments,
        segment_ranges: Some(&lying),
        cipher_key: CIPHER_KEY,
        now_unix: NOW_UNIX,
        up_next: None,
    };
    let quick = UpstreamTimeouts::new(Duration::from_millis(200), Duration::from_millis(200));
    let err = match play_with_timeouts(&mut pool, &mut cache, &mut meter, SECRET, &inp, quick) {
        Ok(_) => panic!("stalled corroboration must fail, not serve"),
        Err(err) => err,
    };
    assert!(
        matches!(err, PlayError::Upstream(_)),
        "stalled corroboration must surface as an upstream provider failure, got {err:?}"
    );
    assert_eq!(
        pool.idle(),
        0,
        "provider-failure corroboration must drop the connection, not park it warm"
    );
    assert_eq!(pool.in_use(), 0, "failed play must free its lease");
    let fetched = server.fetched();
    assert!(
        fetched.len() >= 3,
        "corroboration must be attempted before the stall fails, got {fetched:?}"
    );
    assert_eq!(
        fetched[0], segments[0],
        "first fetch is the disagreeing segment 0"
    );
    assert_eq!(
        fetched[1], segments[0],
        "second fetch is the segment-0 refetch"
    );
    assert_eq!(
        fetched[2], segments[1],
        "third fetch is the stalled segment-1 corroboration"
    );
}

fn closed_address() -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind temporary port");
    let addr = listener.local_addr().expect("temporary address");
    drop(listener);
    addr
}

fn record_closed_port_error(
    pool: &mut StreamPool,
    cache: &mut ContentCache,
    meter: &mut MemoryMeter,
    segments: &[String],
) {
    let dead = closed_address();
    let token = grant::issue("user-1", "track-dead", EXP_UNIX, SECRET);
    let inp = PlayInput {
        trace_id: None,
        token: &token,
        track_id: "track-dead",
        range: Some("bytes=0-"),
        server_addr: dead,
        segments,
        segment_ranges: None,
        cipher_key: CIPHER_KEY,
        now_unix: NOW_UNIX,
        up_next: None,
    };
    let err = match play(pool, cache, meter, SECRET, &inp) {
        Ok(_) => panic!("closed port must fail"),
        Err(err) => err,
    };
    assert!(
        matches!(err, PlayError::Upstream(_)),
        "closed-port dial must surface as upstream, got {err:?}"
    );
}

#[test]
fn prefetched_consumption_does_not_restamp_success_epoch() {
    let (plain, segments, server) = fixture_track("epoch-pin", 40_000);
    assert_eq!(segments.len(), 2);
    let lying = [(0u64, 20_000u64), (20_000, 40_001)];
    let mut pool: StreamPool = Pool::new(4);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();
    let token = grant::issue("user-1", "track-a", EXP_UNIX, SECRET);
    let inp = PlayInput {
        trace_id: None,
        token: &token,
        track_id: "track-a",
        range: Some("bytes=0-"),
        server_addr: server.addr,
        segments: &segments,
        segment_ranges: Some(&lying),
        cipher_key: CIPHER_KEY,
        now_unix: NOW_UNIX,
        up_next: None,
    };
    let resp =
        play(&mut pool, &mut cache, &mut meter, SECRET, &inp).expect("prefetching play must start");
    assert_eq!(resp.status, 206);
    assert_eq!(
        server.fetched(),
        vec![
            segments[0].clone(),
            segments[0].clone(),
            segments[1].clone(),
        ],
        "disagreeing segment 0 must be refetched and segment 1 prefetched before serving"
    );
    let mut stream = resp.stream;
    for i in 0..2 {
        record_closed_port_error(&mut pool, &mut cache, &mut meter, &segments);
        assert!(
            !pool.quarantined(),
            "two provider failures must stay below the breaker threshold (i={i})"
        );
    }
    let mut body = Vec::new();
    for chunk in stream.by_ref() {
        body.extend_from_slice(&chunk);
    }
    assert_eq!(
        body, plain,
        "prefetching play must serve the full provider total"
    );
    assert!(
        stream.error().is_none(),
        "serving must complete without error, got {:?}",
        stream.error()
    );
    stream
        .finalize(&mut pool, &mut cache, &mut meter)
        .expect("prefetching play must finalize cleanly");
    assert_eq!(
        server.fetched(),
        vec![
            segments[0].clone(),
            segments[0].clone(),
            segments[1].clone(),
        ],
        "prefetched segment 1 must serve without a second fetch"
    );
    record_closed_port_error(&mut pool, &mut cache, &mut meter, &segments);
    assert!(
        pool.quarantined(),
        "third provider failure after the preserved streak must quarantine the pool"
    );
}
