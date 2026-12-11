use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, UdpSocket};
use std::sync::{
    atomic::{AtomicBool, AtomicUsize, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};

use nntune_core::pinned_transport::{TransportRejection, ALLOWED_NNTP_PORTS};
use nntune_stream::cache::ContentCache;
use nntune_stream::grant;
use nntune_stream::meter::{MemoryMeter, MeterKind};
use nntune_stream::nntp::{NntpClient, NntpError, UpstreamTimeouts};
use nntune_stream::play::{play_with_timeouts, PlayError, PlayInput, StreamPool};
use nntune_stream::pool::Pool;

const SECRET: &[u8] = b"native-dial-port-refusal-taxonomy-secret";
const NOW_UNIX: u64 = 1_700_000_000;
const EXP_UNIX: u64 = NOW_UNIX + 900;
const CIPHER_KEY: u8 = 0x5A;
const PORT_CODE: &str = "transport_port_not_allowed";
const TEST_NET_HOST: Ipv4Addr = Ipv4Addr::new(192, 0, 2, 7);

fn short_timeouts() -> UpstreamTimeouts {
    UpstreamTimeouts::new(Duration::from_millis(600), Duration::from_millis(300))
}

fn connect_err(addr: &SocketAddr) -> (NntpError, Duration) {
    let started = Instant::now();
    let err = match NntpClient::connect_with_timeouts(addr, short_timeouts()) {
        Ok(_) => panic!("dialing {addr} must fail in this harness, not connect"),
        Err(err) => err,
    };
    (err, started.elapsed())
}

/// This host's primary non-loopback IPv4 address. UDP `connect` only
/// selects a route (no traffic is sent), so this works without any
/// reachable peer.
fn nonloopback_local_ipv4() -> Ipv4Addr {
    let sock = UdpSocket::bind("0.0.0.0:0").expect("bind route-probe socket");
    sock.connect((TEST_NET_HOST, 9))
        .expect("UDP connect must select a route");
    match sock.local_addr().expect("route-probe local addr").ip() {
        IpAddr::V4(ip) => {
            assert!(
                !ip.is_loopback() && !ip.is_unspecified(),
                "route probe must yield a non-loopback local address, got {ip}"
            );
            ip
        }
        other => panic!("route probe must yield IPv4 in this harness, got {other}"),
    }
}

struct TripwireServer {
    port: u16,
    accepted: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl TripwireServer {
    fn start_on_first_free(ports: &[u16]) -> Self {
        let mut last_err = None;
        for &port in ports {
            match TcpListener::bind((Ipv4Addr::UNSPECIFIED, port)) {
                Ok(listener) => return Self::serve(listener, port),
                Err(e) => last_err = Some(e),
            }
        }
        panic!("no tripwire port bindable from {ports:?}: {last_err:?}");
    }

    fn serve(listener: TcpListener, port: u16) -> Self {
        listener
            .set_nonblocking(true)
            .expect("nonblocking tripwire");
        let accepted = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (accepted_c, stop_c) = (Arc::clone(&accepted), Arc::clone(&stop));
        let handle = thread::spawn(move || {
            while !stop_c.load(Ordering::SeqCst) {
                let (mut stream, _) = match listener.accept() {
                    Ok(pair) => pair,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    Err(_) => break,
                };
                accepted_c.fetch_add(1, Ordering::SeqCst);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let _ = stream.write_all(b"200 tripwire ready\r\n");
                let mut reader = BufReader::new(stream);
                let mut line = Vec::new();
                if reader.read_until(b'\n', &mut line).is_ok() {
                    let mut writer = reader.into_inner();
                    let _ = writer.write_all(b"430 no such article\r\n");
                }
            }
        });
        Self {
            port,
            accepted,
            stop,
            handle: Some(handle),
        }
    }

    fn accepted(&self) -> usize {
        self.accepted.load(Ordering::SeqCst)
    }
}

impl Drop for TripwireServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn play_err(
    pool: &mut StreamPool,
    cache: &mut ContentCache,
    meter: &mut MemoryMeter,
    addr: SocketAddr,
    track_id: &str,
) -> PlayError {
    let token = grant::issue("user-1", track_id, EXP_UNIX, SECRET);
    let segments = [format!("{track_id}-seg0@synthetic.test")];
    let input = PlayInput {
        trace_id: None,
        token: &token,
        track_id,
        range: None,
        server_addr: addr,
        segments: &segments,
        segment_ranges: None,
        cipher_key: CIPHER_KEY,
        now_unix: NOW_UNIX,
        up_next: None,
    };
    match play_with_timeouts(pool, cache, meter, SECRET, &input, short_timeouts()) {
        Ok(_) => panic!("play to {addr} must be refused, not served"),
        Err(err) => err,
    }
}

#[test]
fn native_connect_port_refusal_carries_transport_code_on_code_accessor() {
    for port in [80u16, 25, 8080] {
        assert!(
            !ALLOWED_NNTP_PORTS.contains(&port),
            "{port} must stay off-allowlist for this test to mean anything"
        );
        let addr = SocketAddr::from((TEST_NET_HOST, port));
        let (err, elapsed) = connect_err(&addr);
        assert_eq!(
            err.code(),
            PORT_CODE,
            "port {port}: the typed code accessor must carry the stable \
             transport code, got {err:?} with code {}",
            err.code()
        );
        assert_eq!(
            err.code(),
            TransportRejection::PortNotAllowed(port).code(),
            "port {port}: native refusal must carry the same code the \
             pinned/pool path emits"
        );
        assert!(
            !matches!(err, NntpError::Io(_)),
            "port {port}: the refusal must be distinguishable without \
             string matching, not the generic Io variant, got {err:?}"
        );
        assert!(
            !err.is_provider_failure(),
            "port {port}: a local policy refusal never contacted the \
             provider and must not count as its failure, got {err:?}"
        );
        assert!(
            elapsed < Duration::from_secs(5),
            "port {port}: policy refusal must not wait on the network, took {elapsed:?}"
        );
    }
}

#[test]
fn play_port_refusal_surfaces_through_play_error_taxonomy() {
    let tripwire = TripwireServer::start_on_first_free(&[8080, 18080, 28080, 38080]);
    let addr = SocketAddr::from((nonloopback_local_ipv4(), tripwire.port));

    let mut pool: StreamPool = Pool::new(2);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();
    let started = Instant::now();
    let err = play_err(
        &mut pool,
        &mut cache,
        &mut meter,
        addr,
        "track-port-taxonomy",
    );
    let elapsed = started.elapsed();
    thread::sleep(Duration::from_millis(300));

    assert_eq!(
        err.code(),
        PORT_CODE,
        "play taxonomy must carry the stable transport code on its typed \
         accessor, got {err:?} with code {}",
        err.code()
    );
    assert!(
        !matches!(err, PlayError::Upstream(_)),
        "the refusal must be a dedicated play-taxonomy case, not the \
         generic upstream variant callers would have to string-match, \
         got {err:?}"
    );
    let api = err.api_error();
    assert_eq!(
        api.code, PORT_CODE,
        "the user-facing envelope must carry the stable transport code, \
         got {} for {err:?}",
        api.code
    );
    assert!(
        !api.retryable,
        "redialing a refused endpoint can never succeed: the envelope \
         must be non-retryable, got {api:?}"
    );
    assert_eq!(
        err.http_status(),
        api.status,
        "the Worker-shim status and the envelope status must agree"
    );
    assert_eq!(
        tripwire.accepted(),
        0,
        "play refusal must happen before any TCP dial: the listening \
         socket observed a connection"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "policy refusal must be immediate, not a dial timeout, took {elapsed:?}"
    );
    assert_eq!(
        pool.in_use(),
        0,
        "a refused play must not leak a pool lease"
    );
}

#[test]
fn repeated_play_port_refusals_never_quarantine_or_meter_provider_error() {
    let addr = SocketAddr::from((TEST_NET_HOST, 8080));
    let mut pool: StreamPool = Pool::new(2);
    let mut cache = ContentCache::new();
    let mut meter = MemoryMeter::default();

    for attempt in 0..4 {
        let err = play_err(&mut pool, &mut cache, &mut meter, addr, "track-port-repeat");
        assert_eq!(
            err.code(),
            PORT_CODE,
            "attempt {attempt}: every refusal must keep surfacing the \
             stable code, got {err:?}"
        );
        assert!(
            !matches!(err, PlayError::PoolQuarantined { .. }),
            "attempt {attempt}: refusals must never quarantine the pool, \
             got {err:?}"
        );
    }
    assert!(
        !meter.has_kind(MeterKind::ProviderError),
        "a policy refusal is not a provider error and must not meter as one"
    );
    assert!(
        !meter.has_kind(MeterKind::QuarantineEntered),
        "a policy refusal must never enter quarantine"
    );
    assert!(
        !pool.quarantined(),
        "the pool must stay healthy after repeated policy refusals"
    );
    assert_eq!(pool.in_use(), 0, "refused plays must not leak pool leases");
}
