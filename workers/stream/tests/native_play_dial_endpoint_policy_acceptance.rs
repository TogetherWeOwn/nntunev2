use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::thread;
use std::time::Duration;

use nntune_core::nntp::NntpConfig;
use nntune_core::pinned_transport::{
    pinned_rejection_message, validate_nntp_endpoint, TransportRejection, ALLOWED_NNTP_PORTS,
};
use nntune_stream::cache::ContentCache;
use nntune_stream::grant;
use nntune_stream::meter::MemoryMeter;
use nntune_stream::nntp::UpstreamTimeouts;
use nntune_stream::play::{play_with_timeouts, PlayError, PlayInput, StreamPool};
use nntune_stream::pool::Pool;
use nntune_stream::yenc::{self, PartSpec};

const SECRET: &[u8] = b"native-dial-endpoint-policy-secret";
const NOW_UNIX: u64 = 1_700_000_000;
const EXP_UNIX: u64 = NOW_UNIX + 900;
const CIPHER_KEY: u8 = 0x5A;
const PORT_CODE: &str = "transport_port_not_allowed";

fn play_rendering(err: &PlayError) -> String {
    format!(
        "{err:?} {} {} {:?}",
        err.code(),
        err.api_error().code,
        err.pool_error_code()
    )
}

#[test]
fn acknowledged_plaintext_lifts_tls_only_port_allowlist_still_applies() {
    fn config(port: u16, tls: bool, ack: bool) -> NntpConfig {
        NntpConfig {
            host: "news.example".to_owned(),
            port,
            tls,
            allow_insecure_plaintext: ack,
            username: Some("policy-sentinel-user".to_owned()),
            password: Some("policy-sentinel-pass".to_owned()),
            timeout: Duration::from_millis(200),
            max_pipelined: 1,
            max_article_bytes: nntune_core::transport::MAX_ARTICLE_BYTES,
        }
    }

    for port in ALLOWED_NNTP_PORTS {
        let endpoint = validate_nntp_endpoint(&config(port, false, true))
            .expect("acknowledged plaintext on an allowlisted port must pass");
        assert_eq!(endpoint.port, port);
        assert!(pinned_rejection_message(&config(port, false, true)).is_none());
    }

    for port in [80u16, 25, 8080] {
        assert_eq!(
            validate_nntp_endpoint(&config(port, false, true)),
            Err(TransportRejection::PortNotAllowed(port)),
            "acknowledged plaintext on port {port} must still be a port refusal"
        );
        let msg = pinned_rejection_message(&config(port, false, true))
            .expect("acknowledged off-allowlist config must render a rejection");
        assert!(msg.contains(PORT_CODE), "got {msg}");
        assert!(
            !msg.contains("policy-sentinel-user") && !msg.contains("policy-sentinel-pass"),
            "rejection must stay names-only, got {msg}"
        );
    }

    for port in [119u16, 80] {
        assert_eq!(
            validate_nntp_endpoint(&config(port, false, false)),
            Err(TransportRejection::TlsRequired),
            "unacknowledged plaintext on port {port} must be a TLS refusal"
        );
    }
}

fn small_track(tag: &str, len: usize) -> (Vec<u8>, Vec<String>, HashMap<String, Vec<u8>>) {
    let mut plain = Vec::with_capacity(len);
    for i in 0..len {
        plain.push(((i * 7919 + tag.len()) % 256) as u8);
    }
    let ciphered: Vec<u8> = plain.iter().map(|b| b ^ CIPHER_KEY).collect();
    let mid = format!("{tag}-seg0@synthetic.test");
    let text = yenc::encode_part(
        &ciphered,
        &format!("{tag}.flac"),
        PartSpec {
            file_size: len as u64,
            part: 1,
            total: 1,
            offset: 0,
            file_crc: Some(yenc::crc32(&ciphered)),
        },
    );
    let mut articles = HashMap::new();
    articles.insert(mid.clone(), text);
    (plain, vec![mid], articles)
}

struct CountingNntp {
    addr: SocketAddr,
    accepted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl CountingNntp {
    fn start(articles: HashMap<String, Vec<u8>>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind counting NNTP");
        let addr = listener.local_addr().expect("counting NNTP addr");
        listener.set_nonblocking(true).expect("nonblocking");
        let accepted = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (accepted_c, stop_c) = (Arc::clone(&accepted), Arc::clone(&stop));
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
                accepted_c.fetch_add(1, Ordering::SeqCst);
                Self::serve(stream, &articles);
            }
        });
        Self {
            addr,
            accepted,
            stop,
            handle: Some(handle),
        }
    }

    fn serve(stream: TcpStream, articles: &HashMap<String, Vec<u8>>) {
        let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
        let mut reader = BufReader::new(stream.try_clone().expect("clone conn"));
        let mut writer = stream;
        let _ = writer.write_all(b"200 synthetic NNTP ready\r\n");
        let mut raw = Vec::new();
        loop {
            raw.clear();
            match reader.read_until(b'\n', &mut raw) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            while raw.last() == Some(&b'\n') || raw.last() == Some(&b'\r') {
                raw.pop();
            }
            let cmd = String::from_utf8_lossy(&raw).into_owned();
            let Some(mid) = cmd
                .strip_prefix("BODY ")
                .map(|s| s.trim().trim_matches(|c| c == '<' || c == '>'))
            else {
                let _ = writer.write_all(b"500 unknown command\r\n");
                continue;
            };
            let full_mid = format!("<{mid}>");
            match articles.get(mid) {
                Some(article) => {
                    let _ = writer.write_all(format!("222 0 {full_mid} follows\r\n").as_bytes());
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
        }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

impl Drop for CountingNntp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn play_ok(
    pool: &mut StreamPool,
    cache: &mut ContentCache,
    meter: &mut MemoryMeter,
    server: &CountingNntp,
    track_id: &str,
    segments: &[String],
) -> Vec<u8> {
    let token = grant::issue("user-1", track_id, EXP_UNIX, SECRET);
    let inp = PlayInput {
        trace_id: None,
        token: &token,
        track_id,
        range: None,
        server_addr: server.addr,
        segments,
        segment_ranges: None,
        cipher_key: CIPHER_KEY,
        now_unix: NOW_UNIX,
        up_next: None,
    };
    let response = play_with_timeouts(
        pool,
        cache,
        meter,
        SECRET,
        &inp,
        UpstreamTimeouts::new(Duration::from_secs(2), Duration::from_secs(2)),
    )
    .unwrap_or_else(|e| panic!("play of {track_id} must serve: {}", play_rendering(&e)));
    let mut stream = response.stream;
    let mut body = Vec::new();
    for chunk in stream.by_ref() {
        body.extend_from_slice(&chunk);
    }
    stream
        .finalize(pool, cache, meter)
        .expect("finalize must succeed");
    body
}

#[test]
fn warm_reuse_serves_second_track_over_one_loopback_connection() {
    let (plain_a, segs_a, mut articles) = small_track("warma", 20_000);
    let (plain_b, segs_b, articles_b) = small_track("warmb", 18_000);
    articles.extend(articles_b);
    let server = CountingNntp::start(articles);
    let mut pool: StreamPool = Pool::new(2);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();

    let body_a = play_ok(
        &mut pool,
        &mut cache,
        &mut meter,
        &server,
        "track-warm-a",
        &segs_a,
    );
    assert_eq!(body_a, plain_a);
    let body_b = play_ok(
        &mut pool,
        &mut cache,
        &mut meter,
        &server,
        "track-warm-b",
        &segs_b,
    );
    assert_eq!(body_b, plain_b);

    assert_eq!(
        server.accepted(),
        1,
        "second play must reuse the warm pooled connection, not redial"
    );
}
