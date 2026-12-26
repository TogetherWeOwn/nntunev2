mod common;

use common::*;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::time::{Duration, Instant};

fn closed_response(stream: &mut TcpStream) -> (u16, serde_json::Value) {
    let mut out = Vec::new();
    stream
        .read_to_end(&mut out)
        .expect("response must end without reset or timeout");
    let split = out
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response header terminator");
    let head = std::str::from_utf8(&out[..split]).expect("UTF-8 response headers");
    let status = head
        .lines()
        .next()
        .expect("HTTP status line")
        .split_whitespace()
        .nth(1)
        .expect("HTTP status code")
        .parse()
        .expect("numeric HTTP status code");
    let headers: Vec<_> = head
        .lines()
        .skip(1)
        .map(|line| line.split_once(':').expect("HTTP header separator"))
        .collect();
    let content_length: usize = headers
        .iter()
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .expect("Content-Length header")
        .1
        .trim()
        .parse()
        .expect("numeric Content-Length");
    assert!(headers
        .iter()
        .any(|(name, value)| name.eq_ignore_ascii_case("connection")
            && value.trim().eq_ignore_ascii_case("close")));
    let body = &out[split + 4..];
    assert_eq!(body.len(), content_length, "response must not be truncated");
    (status, serde_json::from_slice(body).expect("JSON body"))
}

fn half_closed_request(h: &Harness, head: &str, body: &[u8]) -> (u16, serde_json::Value) {
    let mut stream = h.connect();
    stream
        .write_all(head.as_bytes())
        .expect("write request head");
    stream.write_all(body).expect("write request body");
    stream
        .shutdown(Shutdown::Write)
        .expect("half-close request");
    closed_response(&mut stream)
}

#[test]
fn chunked_put_rejects_eof_before_and_during_chunk_data_without_publication() {
    for body in [b"5\r\n".as_slice(), b"5\r\nhe"] {
        let h = Harness::start();
        let path = format!("/jobs/job_shortchunk01/t/{HEX_A}/in/{}", input_key());
        let (status, reply) = half_closed_request(
            &h,
            &format!("PUT {path} HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"),
            body,
        );
        let files = h.scratch_files();
        assert!(
            files.is_empty(),
            "truncated chunk published final/temp input: {files:?}"
        );
        assert_eq!(status, 400, "truncated chunk accepted: {reply}");
        assert_eq!(h.invocation_count(), 0);
    }
}

#[test]
fn fixed_length_put_rejects_eof_before_and_during_data_without_publication() {
    for body in [b"".as_slice(), b"he"] {
        let h = Harness::start();
        let path = format!("/jobs/job_shortfixed01/t/{HEX_A}/in/{}", input_key());
        let (status, reply) = half_closed_request(
            &h,
            &format!(
                "PUT {path} HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nConnection: close\r\n\r\n"
            ),
            body,
        );
        let files = h.scratch_files();
        assert!(
            files.is_empty(),
            "short fixed body published final/temp input: {files:?}"
        );
        assert_eq!(status, 400, "short fixed body accepted: {reply}");
        assert_eq!(h.invocation_count(), 0);
    }
}

#[test]
fn exact_length_half_closed_put_still_stages_all_bytes() {
    let h = Harness::start();
    let path = format!("/jobs/job_exactfixed01/t/{HEX_A}/in/{}", input_key());
    let (status, reply) = half_closed_request(
        &h,
        &format!(
            "PUT {path} HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nConnection: close\r\n\r\n"
        ),
        b"hello",
    );
    assert_eq!(status, 201, "exact length rejected: {reply}");
    assert_eq!(reply["size"], 5);
    let files = h.scratch_files();
    assert_eq!(files.len(), 1, "expected only the final input: {files:?}");
    assert_eq!(std::fs::read(&files[0]).unwrap(), b"hello");
    assert_eq!(h.invocation_count(), 0);
}

#[test]
fn half_closed_short_cleanup_json_cannot_remove_staging() {
    let h = Harness::start();
    let job = "job_shortclean01";
    let source = stage_input(&h, job, HEX_A, b"hello");
    let body = serde_json::json!({"job_id": job, "staging_id": HEX_A}).to_string();
    let before = h.scratch_files();
    for sent in [b"".as_slice(), &body.as_bytes()[..2], body.as_bytes()] {
        let (status, reply) = half_closed_request(
            &h,
            &format!("POST /cleanup HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len() + 5),
            sent,
        );
        assert_eq!(
            h.scratch_files(),
            before,
            "short cleanup removed staged input"
        );
        assert_eq!(status, 400, "short cleanup JSON accepted: {reply}");
        assert_eq!(h.invocation_count(), 0);
    }
    let (status, reply) = h.post_json("/transcode", &transcode_body(job, HEX_A, &source, None));
    assert_eq!(status, 200, "input was not preserved: {reply}");
    assert_eq!(h.invocation_count(), 1);
    let (status, reply) = h.post_json("/cleanup", &body);
    assert_eq!(status, 200, "exact cleanup JSON rejected: {reply}");
    assert!(h.scratch_files().is_empty());

    stage_input(&h, job, HEX_A, b"hello");
    let staged = h.scratch_files();
    let head = "POST /cleanup HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\n\
                Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
    let chunk = format!("{:x}\r\n{body}\r\n", body.len());
    let complete = format!("{chunk}0\r\n\r\n");
    for end in chunk.len()..complete.len() {
        let (status, reply) = half_closed_request(&h, head, &complete.as_bytes()[..end]);
        let ending = &complete[chunk.len()..end];
        assert_eq!(status, 400, "accepted chunk ending {ending:?}: {reply}");
        assert_eq!(reply, serde_json::json!({"error": "invalid_request"}));
        assert_eq!(h.scratch_files(), staged);
        assert_eq!(std::fs::read(&staged[0]).unwrap(), b"hello");
    }
    let (status, reply) = half_closed_request(&h, head, complete.as_bytes());
    assert_eq!(status, 200, "complete chunked cleanup rejected: {reply}");
    assert_eq!(reply, serde_json::json!({"ok": true}));
    assert!(h.scratch_files().is_empty());
    assert_eq!(h.invocation_count(), 1);
}

#[test]
fn half_closed_short_transcode_json_cannot_invoke_encoder() {
    let h = Harness::start();
    let job = "job_shortencode01";
    let source = stage_input(&h, job, HEX_A, b"hello");
    let body = transcode_body(job, HEX_A, &source, None);
    let before = h.scratch_files();
    for sent in [b"".as_slice(), &body.as_bytes()[..2], body.as_bytes()] {
        let (status, reply) = half_closed_request(
            &h,
            &format!("POST /transcode HTTP/1.1\r\nHost: x\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len() + 5),
            sent,
        );
        assert_eq!(h.invocation_count(), 0, "short JSON ran the encoder");
        assert_eq!(
            h.scratch_files(),
            before,
            "short JSON published output/temp files"
        );
        assert_eq!(status, 400, "short transcode JSON accepted: {reply}");
    }
    let (status, reply) = h.post_json("/transcode", &body);
    assert_eq!(status, 200, "exact transcode JSON rejected: {reply}");
    assert_eq!(reply["status"], "transcoded");
    assert_eq!(h.invocation_count(), 1);
}

#[test]
fn chunked_put_rejects_oversize_trailer_section() {
    let h = Harness::start();
    let path = format!("/jobs/job_bigtrail01/t/{HEX_A}/in/{}", input_key());
    let mut body = b"5\r\nhello\r\n0\r\n".to_vec();
    for _ in 0..8192 {
        body.extend_from_slice(b"X-Trailer: aaaaaaaaaaaaaaaaaaaaaaaa\r\n");
    }
    body.extend_from_slice(b"\r\n");
    let mut stream = h.connect();
    write!(
        stream,
        "PUT {path} HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    stream.write_all(&body).unwrap();
    let (status, reply) = closed_response(&mut stream);
    assert!(
        matches!(status, 400 | 413),
        "oversize trailers accepted: {status} {reply}"
    );
    assert!(reply["error"].is_string(), "{reply}");
    assert_eq!(h.invocation_count(), 0);
}

#[test]
fn early_size_refusals_close_without_waiting_for_advertised_body() {
    let h = Harness::start();
    let put = format!("/jobs/job_unread01/t/{HEX_A}/in/{}", input_key());
    for (method, path, length) in [
        ("POST", "/transcode", 2097152),
        ("PUT", put.as_str(), 68157440),
    ] {
        let mut stream = h.connect();
        let start = Instant::now();
        write!(stream, "{method} {path} HTTP/1.1\r\nHost: x\r\nContent-Length: {length}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n").unwrap();
        let (status, reply) = closed_response(&mut stream);
        assert_eq!(status, 413);
        assert_eq!(reply["error"], "payload_too_large");
        assert!(start.elapsed() < Duration::from_secs(2));
        let mut next = h.connect();
        write!(next, "PUT /jobs/job_afterrefusal{length}/t/{HEX_A}/in/{} HTTP/1.1\r\nHost: x\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello", input_key()).unwrap();
        let (status, reply) = closed_response(&mut next);
        assert_eq!(status, 201, "unread body held mutation gate: {reply}");
        assert_eq!(reply["size"], 5);
    }
    assert_eq!(h.invocation_count(), 0);
}

#[test]
fn chunked_put_with_extension_stages() {
    let h = Harness::start();
    let key = input_key();
    let path = format!("/jobs/job_chunk01/t/{HEX_A}/in/{key}");
    let body = b"5;ext=1\r\nhello\r\n7\r\n chunk!\r\n0\r\nX-Trailer: yes\r\n\r\n";
    let head = format!(
        "PUT {path} HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
    );
    let (status, bytes) = h.raw(&head, body);
    assert_eq!(
        status,
        201,
        "chunked PUT: {}",
        String::from_utf8_lossy(&bytes)
    );
    let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["key"], key);
    assert_eq!(reply["size"], 12u64);
}

#[test]
fn post_without_framing_is_length_required() {
    let h = Harness::start();
    let (status, bytes) = h.raw(
        "POST /transcode HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n",
        b"",
    );
    assert_eq!(status, 411);
    let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["error"], "length_required");
}

#[test]
fn oversize_json_declaration_rejects_before_reading() {
    let h = Harness::start();
    let (status, bytes) = h.raw(
        "POST /transcode HTTP/1.1\r\nHost: x\r\nContent-Length: 2097152\r\nConnection: close\r\n\r\n",
        b"{}",
    );
    assert_eq!(status, 413);
    let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["error"], "payload_too_large");
}

#[test]
fn oversize_json_stream_rejects_past_the_cap() {
    let h = Harness::start();
    let chunk = vec![b'x'; 64 * 1024];
    let mut body = Vec::new();
    for _ in 0..17 {
        body.extend_from_slice(format!("{:x}\r\n", chunk.len()).as_bytes());
        body.extend_from_slice(&chunk);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(b"0\r\n\r\n");
    let (status, bytes) = h.raw(
        "POST /transcode HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
        &body,
    );
    assert_eq!(status, 413);
    let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["error"], "payload_too_large");
}

#[test]
fn oversize_put_declaration_rejects() {
    let h = Harness::start();
    let key = input_key();
    let path = format!("/jobs/job_bigput01/t/{HEX_A}/in/{key}");
    let (status, bytes) = h.raw(
        &format!("PUT {path} HTTP/1.1\r\nHost: x\r\nContent-Length: 68157440\r\nConnection: close\r\n\r\n"),
        b"",
    );
    assert_eq!(status, 413);
    let reply: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(reply["error"], "payload_too_large");
}

#[test]
fn malformed_request_head_does_not_stage_input() {
    let h = Harness::start();
    let path = format!("/jobs/job_badhead/t/{HEX_A}/in/{}", input_key());
    for (version, headers, body) in [
        (
            "HTTP/1.1",
            "Content-Length: 4\r\ncontent-length: 5",
            "hello",
        ),
        (
            "HTTP/1.1",
            "Content-Length: 5\r\nContent-Length: 5",
            "hello",
        ),
        ("HTTP/1.1", "Content-Length: +5", "hello"),
        ("HTTP/1.1", "Content-Length: 18446744073709551616", "hello"),
        (
            "HTTP/1.1",
            "Content-Length : 5\r\nContent-Length: 5",
            "hello",
        ),
        ("HTTP/1.1", "Content-Length: 5\nX-Extra: yes", "hello"),
        ("HTTP/1.1", "Content-Length: 5\rX-Extra: yes", "hello"),
        ("HTTP/1.1", "Content-Length: 5\r\nX-Extra: \x01", "hello"),
        ("HTTP/1.1 extra", "Content-Length: 5", "hello"),
        ("HTTP/2.0", "Content-Length: 5", "hello"),
        (
            "HTTP/1.1",
            "Transfer-Encoding: gzip\r\nContent-Length: 5",
            "hello",
        ),
        (
            "HTTP/1.1",
            "Transfer-Encoding: chunked\r\nContent-Length: 5",
            "5\r\nhello\r\n0\r\n\r\n",
        ),
        (
            "HTTP/1.1",
            "Transfer-Encoding: chunked\r\ntransfer-encoding: chunked",
            "5\r\nhello\r\n0\r\n\r\n",
        ),
        (
            "HTTP/1.0",
            "Transfer-Encoding: chunked",
            "5\r\nhello\r\n0\r\n\r\n",
        ),
    ] {
        let (status, reply) = half_closed_request(
            &h,
            &format!("PUT {path} {version}\r\nHost: x\r\n{headers}\r\n\r\n"),
            body.as_bytes(),
        );
        assert_eq!(status, 400, "{version} {headers:?}: {reply}");
        assert_eq!(reply["error"], "invalid_request");
    }
    assert!(h.scratch_files().is_empty());
}

#[test]
fn malformed_chunk_framing_leaves_existing_input_intact() {
    let h = Harness::start();
    let job = "job_badchunk";
    stage_input(&h, job, HEX_A, b"original");
    let path = format!("/jobs/{job}/t/{HEX_A}/in/{}", input_key());
    let head = format!("PUT {path} HTTP/1.1\r\nHost: x\r\nTransfer-Encoding: chunked\r\n\r\n");
    for body in [
        "5\r\nhello!!0\r\n\r\n",
        "+5\r\nhello\r\n0\r\n\r\n",
        " 5\r\nhello\r\n0\r\n\r\n",
        "5 \r\nhello\r\n0\r\n\r\n",
        "5;abcdefghijklmnopqrstuvwxyzabc\r\nhello\r\n0\r\n\r\n",
        "5\r\nhello\r\n0\r\nMalformed trailer\r\n\r\n",
        "5\r\nhello\r\n0\r\nContent-Length: 5\r\n\r\n",
    ] {
        let (status, reply) = half_closed_request(&h, &head, body.as_bytes());
        assert_eq!(status, 400, "{body:?}: {reply}");
        assert_eq!(reply["error"], "invalid_request");
        let files = h.scratch_files();
        assert_eq!(files.len(), 1, "{files:?}");
        assert_eq!(std::fs::read(&files[0]).unwrap(), b"original");
    }
}
