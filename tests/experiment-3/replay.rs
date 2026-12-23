//! Runs `queries.py`'s searches through the real `search_mirror`, in the transaction the API opens,
//! and prints one line per search: class, query, microseconds waited, microseconds of database CPU,
//! database instructions, the whole answer as JSON. `replay.sh` compiles it in.
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Instant;

use super::*;
use tokio_postgres::IsolationLevel;

#[tokio::test]
async fn replay() {
    let queries = std::fs::read_to_string(std::env::var("REPLAY_QUERIES").unwrap()).unwrap();
    let mut out = std::fs::File::create(std::env::var("REPLAY_OUT").unwrap()).unwrap();
    let mut client = crate::listen_history::postgres_tests::connect().await;
    client
        .batch_execute("SET max_parallel_workers_per_gather = 0; SET jit = off")
        .await
        .unwrap();
    let row = client.query_one("SELECT pg_backend_pid()", &[]).await;
    let pid: i32 = row.unwrap().get(0);
    let mut counter = Command::new("sudo")
        .args(["-n", "python3", &std::env::var("REPLAY_COUNTER").unwrap()])
        .arg(pid.to_string())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut ask = counter.stdin.take().unwrap();
    let mut answers = BufReader::new(counter.stdout.take().unwrap()).lines();
    let mut instructions = || {
        ask.write_all(b"\n").unwrap();
        answers.next().unwrap().unwrap().parse::<u64>().unwrap()
    };
    let cpu = || {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/schedstat")).unwrap();
        stat.split(' ').next().unwrap().parse::<u64>().unwrap() / 1000
    };
    for line in queries.lines() {
        let (class, raw) = line.split_once('\t').unwrap();
        let mut query = parse_search_query(raw).unwrap();
        if query.playable {
            query.limit = PLAYABLE_WINDOW;
        }
        let tx = client
            .build_transaction()
            .isolation_level(IsolationLevel::RepeatableRead)
            .read_only(true)
            .start()
            .await
            .unwrap();
        let (ran, used, began) = (instructions(), cpu(), Instant::now());
        let found = search_mirror(&tx, &query, None).await.unwrap();
        let waited = began.elapsed().as_micros();
        let (used, ran) = (cpu() - used, instructions() - ran);
        drop(tx);
        let found = serde_json::to_string(&found).unwrap();
        writeln!(out, "{class}\t{raw}\t{waited}\t{used}\t{ran}\t{found}").unwrap();
    }
    drop(ask);
    counter.wait().unwrap();
}
