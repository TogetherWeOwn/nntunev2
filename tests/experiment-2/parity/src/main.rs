use std::io::{BufRead, Write};

use nntune_core::digest_geometry::DigestGeometry;
use nntune_piece::PieceGeometry;
use nntune_stream::{
    clock::{Admit, Bucket},
    piece::{plan_piece, sealer, PieceReply},
    range::plan_encrypted_range,
};

fn main() {
    let mut stdout = std::io::stdout().lock();
    for line in std::io::stdin().lock().lines() {
        let line = line.expect("stdin");
        let mut words = line.split(' ');
        match words.next() {
            Some("piece") => {
                let [size, duration, n] =
                    [(); 3].map(|()| words.next().expect("word").parse::<u64>().expect("number"));
                let geometry = PieceGeometry::new(size, duration).expect("geometry");
                let Ok(plan) = plan_piece(&geometry, n as u32) else {
                    writeln!(stdout, "none").expect("stdout");
                    continue;
                };
                let digests = DigestGeometry::new(size).expect("digest geometry");
                let (_, chunks) = plan_encrypted_range(Some(&plan.range_header()), digests);
                let chunks = chunks.expect("satisfiable");
                let span = chunks.ciphertext_span().expect("not empty");
                let (first, last) = chunks.chunks().expect("not empty");
                let start = if first == 0 { 0 } else { span.start };
                let pages = chunks.chunk(first).expect("chunk").page
                    ..=chunks.chunk(last).expect("chunk").page;
                let page_bytes: u64 = pages
                    .map(|page| u64::from(digests.page(page).expect("page").encoded_len))
                    .sum();
                let reply = PieceReply {
                    protocol: nntune_piece::PROTOCOL_VERSION,
                    salt: "00".repeat(16),
                    piece_key: "11".repeat(32),
                };
                let len = plan.range.end - plan.range.start;
                let mut piece = sealer("play-1", 7, n as u32, &reply, 0, len).expect("sealer");
                let mut sealed_len = piece.header_bytes().len();
                while let Some(size) = piece.next_len() {
                    sealed_len += piece.seal_next(&vec![0; size]).expect("sealed").len();
                }
                writeln!(
                    stdout,
                    "{} {} {} {} {}",
                    plan.range.start,
                    plan.range.end,
                    plan.cost_ms,
                    sealed_len,
                    span.end - start + page_bytes
                )
                .expect("stdout");
            }
            Some("clock") => {
                let mut bucket = Bucket::full(0);
                let waits = words.map(|pair| {
                    let (now, cost) = pair.split_once(':').expect("now:cost");
                    match bucket.admit(now.parse().expect("now"), cost.parse().expect("cost")) {
                        Admit::Granted => "0".to_string(),
                        Admit::Exhausted { retry_after_ms } => {
                            retry_after_ms.div_ceil(1000).max(1).to_string()
                        }
                    }
                });
                writeln!(stdout, "{}", waits.collect::<Vec<_>>().join(" ")).expect("stdout");
            }
            other => panic!("unknown line {other:?}"),
        }
    }
}
