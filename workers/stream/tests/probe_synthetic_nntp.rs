use std::cell::{Cell, RefCell};
use std::net::SocketAddr;
use std::time::Duration;

use nntune_core::nntp::{NntpClient, NntpConfig};
use nntune_core::transports::{connect_native, NativeTlsTransport};
use nntune_stream::pool::{Lane, Pool};
use nntune_stream::probe::{
    run_probe, serve_probe, ProbeError, ProbeOutcome, ProbeRequest, WallClock, LANE_FULL_RETRY_MS,
};
use nntune_test_nntp::{default_corpus, TestNntpServer};

type Client = NntpClient<NativeTlsTransport>;

const MISSING: &str = "missing-430@nntune.test";
const UNKNOWN: &str = "never-posted@nntune.test";

fn config(addr: SocketAddr, password: &str) -> NntpConfig {
    NntpConfig {
        host: addr.ip().to_string(),
        port: addr.port(),
        tls: false,
        username: Some("testuser".into()),
        password: Some(password.into()),
        timeout: Duration::from_secs(5),
        ..NntpConfig::default()
    }
}

async fn dial(config: NntpConfig, dials: &Cell<u32>) -> nntune_core::Result<Client> {
    dials.set(dials.get() + 1);
    let transport = connect_native(&config)
        .await
        .map_err(nntune_core::Error::Io)?;
    NntpClient::connect(transport, &config).await
}

fn posted_ids() -> Vec<String> {
    default_corpus()
        .iter()
        .take(2)
        .map(|a| a.message_id.trim_matches(['<', '>']).to_string())
        .collect()
}

fn request(user: &str, batch_index: usize, ids: &[String]) -> ProbeRequest {
    ProbeRequest {
        job_id: "job_01".into(),
        user_id: user.into(),
        idempotency_key: "idem_01".into(),
        batch_index,
        segment_ids: ids.to_vec(),
    }
}

fn no_tick(_: &mut Pool<Client>) {}

async fn slow_failing_dial(now: &Cell<u64>) -> nntune_core::Result<Client> {
    now.set(now.get() + 1_500);
    Err(nntune_core::Error::Io(std::io::Error::other(
        "provider timed out",
    )))
}

#[tokio::test]
async fn stat_partitions_present_and_missing_and_echoes_the_batch() {
    let server = TestNntpServer::spawn_for_test().await;
    let cfg = config(server.addr(), "testpass");
    let dials = Cell::new(0);
    let pool: RefCell<Pool<Client>> = RefCell::new(Pool::new(4));

    let posted = posted_ids();
    let mut ids = vec![posted[0].clone(), MISSING.to_string()];
    ids.push(posted[1].clone());
    ids.push(UNKNOWN.to_string());
    let outcome = run_probe(
        &pool,
        || dial(cfg.clone(), &dials),
        no_tick,
        &request("u1", 7, &ids),
    )
    .await
    .expect("probe succeeds");

    assert_eq!(
        outcome,
        ProbeOutcome {
            batch_index: 7,
            present: posted.clone(),
            missing: vec![MISSING.to_string(), UNKNOWN.to_string()],
        }
    );
    let pool = pool.borrow();
    assert!(!pool.quarantined());
    assert_eq!((pool.in_use(), pool.idle(), dials.get()), (0, 1, 1));
}

#[tokio::test]
async fn quarantine_backoff_counts_from_the_failure_not_the_request_start() {
    let now = Cell::new(10_000);
    let clock = WallClock::default();
    let tick = |pool: &mut Pool<Client>| clock.sync(pool, now.get());
    let pool: RefCell<Pool<Client>> = RefCell::new(Pool::new(4));
    let req = request("u1", 0, &posted_ids());

    let err = run_probe(&pool, || slow_failing_dial(&now), tick, &req)
        .await
        .expect_err("the dial fails");
    assert_eq!(err, ProbeError::Provider);
    assert_eq!(now.get(), 11_500);

    for _ in 1..nntune_stream::pool::CIRCUIT_FAILURE_THRESHOLD {
        assert_eq!(
            run_probe(&pool, || slow_failing_dial(&now), tick, &req)
                .await
                .expect_err("provider failure"),
            ProbeError::Provider
        );
    }
    let failed_at = now.get();
    now.set(failed_at + 100);
    let err = run_probe(&pool, || slow_failing_dial(&now), tick, &req)
        .await
        .expect_err("still quarantined");
    assert_eq!(
        err,
        ProbeError::Busy {
            retry_after_ms: nntune_stream::pool::CIRCUIT_OPEN_MS - 100
        }
    );
    assert_eq!(
        now.get(),
        failed_at + 100,
        "a quarantined probe never dials"
    );
}

#[tokio::test]
async fn ingest_lane_never_takes_the_playback_slot() {
    let server = TestNntpServer::spawn_for_test().await;
    let cfg = config(server.addr(), "testpass");
    let dials = Cell::new(0);
    let req = request("u1", 0, &posted_ids());

    let pool: RefCell<Pool<Client>> = RefCell::new(Pool::new(1));
    let err = run_probe(&pool, || dial(cfg.clone(), &dials), no_tick, &req)
        .await
        .expect_err("lane full");
    assert_eq!(
        err,
        ProbeError::Busy {
            retry_after_ms: LANE_FULL_RETRY_MS
        }
    );

    let pool: RefCell<Pool<Client>> = RefCell::new(Pool::new(2));
    let play = pool.borrow_mut().try_acquire(Lane::Playback).expect("play");
    assert!(matches!(
        run_probe(&pool, || dial(cfg.clone(), &dials), no_tick, &req).await,
        Err(ProbeError::Busy { .. })
    ));
    pool.borrow_mut().release(play, None);
    run_probe(&pool, || dial(cfg.clone(), &dials), no_tick, &req)
        .await
        .expect("lane free once the play ends");
    assert_eq!(dials.get(), 1, "refused probes never dial");
}

#[tokio::test]
async fn concurrent_probes_share_the_pool_without_holding_a_borrow() {
    // A Durable Object runs other requests while one awaits network I/O, so
    // a RefCell borrow held across that await would panic here.
    let server = TestNntpServer::spawn_for_test().await;
    let cfg = config(server.addr(), "testpass");
    let dials = Cell::new(0);
    let pool: RefCell<Pool<Client>> = RefCell::new(Pool::new(4));
    let ids = posted_ids();
    let (a, b) = (request("u1", 0, &ids), request("u1", 1, &ids));

    let (ra, rb) = tokio::join!(
        run_probe(&pool, || dial(cfg.clone(), &dials), no_tick, &a),
        run_probe(&pool, || dial(cfg.clone(), &dials), no_tick, &b),
    );
    assert_eq!(ra.expect("a").batch_index, 0);
    assert_eq!(rb.expect("b").batch_index, 1);
    let pool = pool.borrow();
    assert_eq!((pool.in_use(), pool.idle(), dials.get()), (0, 2, 2));
}

#[tokio::test]
async fn ingest_only_traffic_recovers_a_half_open_breaker() {
    let server = TestNntpServer::spawn_for_test().await;
    let good = config(server.addr(), "testpass");
    let bad = config(server.addr(), "wrong-password");
    let dials = Cell::new(0);
    let pool: RefCell<Pool<Client>> = RefCell::new(Pool::new(2));
    let req = request("u1", 0, &posted_ids());

    for _ in 0..nntune_stream::pool::CIRCUIT_FAILURE_THRESHOLD {
        assert_eq!(
            run_probe(&pool, || dial(bad.clone(), &dials), no_tick, &req)
                .await
                .expect_err("provider failure"),
            ProbeError::Provider
        );
    }
    assert!(pool.borrow().quarantined());
    pool.borrow_mut()
        .advance(nntune_stream::pool::CIRCUIT_OPEN_MS);
    assert_eq!(
        run_probe(&pool, || dial(bad.clone(), &dials), no_tick, &req)
            .await
            .expect_err("failed ingest probe re-opens breaker"),
        ProbeError::Provider
    );
    assert!(pool.borrow().quarantined());
    pool.borrow_mut()
        .advance(nntune_stream::pool::CIRCUIT_OPEN_MS);

    let outcome = run_probe(&pool, || dial(good.clone(), &dials), no_tick, &req)
        .await
        .expect("ingest is admitted as the half-open probe");
    assert_eq!(outcome.present, req.segment_ids);
    assert!(!pool.borrow().quarantined());
    assert_eq!(
        pool.borrow().circuit_state(),
        nntune_stream::pool::CircuitState::Closed
    );
}

#[tokio::test]
async fn serve_probe_answers_the_ingest_envelope_as_json() {
    let server = TestNntpServer::spawn_for_test().await;
    let cfg = config(server.addr(), "testpass");
    let dials = Cell::new(0);
    let pool: RefCell<Pool<Client>> = RefCell::new(Pool::new(4));
    let posted = posted_ids();

    let body = serde_json::json!({
        "job_id": "job_01",
        "user_id": "u1",
        "idempotency_key": "idem_01",
        "batch_index": 4,
        "segment_ids": [posted[0], MISSING],
        "segment_bytes": [739, null],
    })
    .to_string();
    let reply = serve_probe(
        &pool,
        "u1",
        body.as_bytes(),
        || dial(cfg.clone(), &dials),
        no_tick,
    )
    .await;
    assert_eq!(reply.status, 200);
    let outcome: ProbeOutcome = serde_json::from_str(&reply.body).expect("outcome JSON");
    assert_eq!(outcome.batch_index, 4);
    assert_eq!(outcome.present, vec![posted[0].clone()]);
    assert_eq!(outcome.missing, vec![MISSING.to_string()]);

    let reply = serve_probe(
        &pool,
        "u2",
        body.as_bytes(),
        || dial(cfg.clone(), &dials),
        no_tick,
    )
    .await;
    assert_eq!(reply.status, 400);
    assert_eq!(reply.body, r#"{"error":"bad_request"}"#);
    assert_eq!(dials.get(), 1);
}
