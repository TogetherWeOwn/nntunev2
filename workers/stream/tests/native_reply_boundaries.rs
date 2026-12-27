use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use nntune_stream::nntp::{NntpClient, NntpError};

const SENTINEL: &str = "UNTRUSTED-SENTINEL-9f3a";
const FAKE_CREDENTIAL: &str = "synthetic-credential-hunter2";

fn malformed(line_prefix: &str) -> Vec<u8> {
    format!("{line_prefix} {SENTINEL} {FAKE_CREDENTIAL}\r\n").into_bytes()
}

fn connect_with_greeting(greeting: &[u8]) -> Result<(), NntpError> {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake NNTP");
    let addr = listener.local_addr().expect("local addr");
    let greeting = greeting.to_vec();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept client");
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        stream.write_all(&greeting).expect("greeting");
        stream.flush().expect("flush greeting");
        let mut buf = [0u8; 1024];
        loop {
            match stream.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => continue,
            }
        }
    });

    let outcome = NntpClient::connect(&addr).map(drop);
    server.join().expect("server thread");
    outcome
}

fn fetch_with_reply(reply: &[u8]) -> (Result<Vec<u8>, NntpError>, String) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake NNTP");
    let addr = listener.local_addr().expect("local addr");
    let reply = reply.to_vec();
    let (tx, rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().expect("accept client");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeouts");
        let mut reader = BufReader::new(stream.try_clone().expect("clone conn"));
        let mut writer = stream;
        writer
            .write_all(b"200 synthetic NNTP ready\r\n")
            .expect("greeting");
        let mut command = String::new();
        reader.read_line(&mut command).expect("BODY command");
        writer.write_all(&reply).expect("scripted reply");
        writer.flush().expect("flush");
        let mut sink = [0u8; 1024];
        loop {
            match reader.read(&mut sink) {
                Ok(0) | Err(_) => break,
                Ok(_) => continue,
            }
        }
        tx.send(command).expect("report command");
    });

    let mut client = NntpClient::connect(&addr).expect("greeting arrives");
    let outcome = client.article("seg0@synthetic.test");
    drop(client);
    let command = rx.recv_timeout(Duration::from_secs(5)).expect("command");
    server.join().expect("server thread");
    (outcome, command)
}

fn assert_protocol_failure(err: &NntpError, ctx: &str) {
    assert!(
        matches!(err, NntpError::UnexpectedResponse(_)),
        "{ctx}: malformed status must be a protocol failure (UnexpectedResponse), got {err:?}"
    );
    assert!(
        err.is_provider_failure(),
        "{ctx}: a protocol failure is a provider failure, got {err:?}"
    );
    assert_eq!(
        err.code(),
        "request_failed",
        "{ctx}: malformed status must not carry the provider_auth_expired code"
    );
}

fn assert_no_untrusted_echo(err: &NntpError, ctx: &str) {
    let rendered = format!("{err:?}");
    assert!(
        !rendered.contains(SENTINEL),
        "{ctx}: diagnostic echoes untrusted reply text: {rendered}"
    );
    assert!(
        !rendered.contains(FAKE_CREDENTIAL),
        "{ctx}: diagnostic echoes credential-like material: {rendered}"
    );
    assert!(
        rendered.len() < 256,
        "{ctx}: diagnostic must stay bounded, got {} chars: {rendered}",
        rendered.len()
    );
}

#[test]
fn legitimate_greetings_connect() {
    for greeting in [
        "200 synthetic NNTP ready\r\n",
        "201 synthetic NNTP ready, no posting\r\n",
        "200\r\n",
        "201\r\n",
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake NNTP");
        let addr = listener.local_addr().expect("local addr");
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept client");
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .expect("read timeout");
            stream.write_all(greeting.as_bytes()).expect("greeting");
            let mut command = String::new();
            let mut reader = BufReader::new(stream);
            if reader.read_line(&mut command).expect("BODY command") > 0 {
                reader
                    .get_mut()
                    .write_all(b"222 article follows\r\nHello\r\n.\r\n")
                    .expect("article reply");
            }
            command
        });

        let mut client = NntpClient::connect(&addr).expect("legitimate greeting must connect");
        let body = client.article("seg0@synthetic.test");
        drop(client);
        let command = server.join().expect("server thread");
        assert_eq!(body, Ok(b"Hello\n".to_vec()), "greeting {greeting:?}");
        assert_eq!(command, "BODY <seg0@synthetic.test>\r\n");
    }
}

#[test]
fn malformed_greetings_are_protocol_failures_not_connections() {
    for prefix in ["2000", "200x", "2010", "201x"] {
        let outcome = connect_with_greeting(&malformed(prefix));
        let err = outcome.expect_err(&format!("malformed greeting {prefix} must not connect"));
        assert_protocol_failure(&err, &format!("greeting {prefix}"));
        assert_no_untrusted_echo(&err, &format!("greeting {prefix}"));
    }
}

#[test]
fn legitimate_222_returns_body() {
    for reply in [
        &b"222 article follows\r\nHello\r\n.\r\n"[..],
        &b"222\r\nHello\r\n.\r\n"[..],
    ] {
        let (outcome, command) = fetch_with_reply(reply);
        assert_eq!(command, "BODY <seg0@synthetic.test>\r\n");
        assert_eq!(
            outcome.expect("legitimate 222 must fetch"),
            b"Hello\n",
            "222 body must be returned dot-unstuffed"
        );
    }
}

#[test]
fn malformed_222_is_not_a_successful_body() {
    for prefix in ["2220", "222x"] {
        let mut reply = malformed(prefix);
        reply.extend_from_slice(b"Hello\r\n.\r\n");
        let (outcome, _) = fetch_with_reply(&reply);
        let err = outcome.expect_err(&format!(
            "malformed BODY status {prefix} must not return a body"
        ));
        assert_protocol_failure(&err, &format!("BODY {prefix}"));
        assert_no_untrusted_echo(&err, &format!("BODY {prefix}"));
    }
}

#[test]
fn legitimate_480_481_are_stale_credentials_not_outages() {
    for reply in [
        &b"480 authentication required\r\n"[..],
        &b"481 authentication rejected\r\n"[..],
        &b"480\r\n"[..],
        &b"481\r\n"[..],
    ] {
        let (outcome, _) = fetch_with_reply(reply);
        let err = outcome.expect_err("480/481 must fail the fetch");
        assert!(
            matches!(err, NntpError::AuthExpired),
            "reply {reply:?} must be the stale-credential signal, got {err:?}"
        );
        assert!(
            !err.is_provider_failure(),
            "reply {reply:?}: stale credentials are not a provider failure"
        );
        assert_eq!(err.code(), "provider_auth_expired");
    }
}

#[test]
fn malformed_480_481_do_not_prompt_for_credentials() {
    for prefix in ["4800", "480x", "4810", "481x"] {
        let (outcome, _) = fetch_with_reply(&malformed(prefix));
        let err = outcome.expect_err(&format!("malformed BODY status {prefix} must fail"));
        assert!(
            !matches!(err, NntpError::AuthExpired),
            "BODY {prefix}: malformed prefix must not prompt credential re-entry, got {err:?}"
        );
        assert_protocol_failure(&err, &format!("BODY {prefix}"));
        assert_no_untrusted_echo(&err, &format!("BODY {prefix}"));
    }
}

#[test]
fn legitimate_423_430_are_missing_articles_not_outages() {
    for reply in [
        &b"423 no such article in group\r\n"[..],
        &b"430 no such article\r\n"[..],
        &b"423\r\n"[..],
        &b"430\r\n"[..],
    ] {
        let (outcome, _) = fetch_with_reply(reply);
        let err = outcome.expect_err("423/430 must fail the fetch");
        assert!(
            matches!(err, NntpError::NoSuchArticle(_)),
            "reply {reply:?} must be a missing article, got {err:?}"
        );
        assert!(
            !err.is_provider_failure(),
            "reply {reply:?}: a missing article is not a provider failure"
        );
    }
}

#[test]
fn legitimate_482_on_body_remains_generic_protocol_error() {
    let (outcome, _) = fetch_with_reply(b"482 authentication out of sequence\r\n");
    let err = outcome.expect_err("482 on BODY must fail the fetch");
    assert!(
        !matches!(err, NntpError::AuthExpired),
        "482 on BODY must not prompt credential re-entry, got {err:?}"
    );
    assert_protocol_failure(&err, "BODY 482");
}
