use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use nntune_stream::nntp::{NntpClient, NntpError};

fn attempt_with_byte_count(message_id: &str) -> (Result<Vec<u8>, NntpError>, usize) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind fake NNTP");
    let addr = listener.local_addr().expect("local addr");
    let (tx, rx) = mpsc::channel();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept client");
        stream
            .write_all(b"200 hostile-id NNTP ready\r\n")
            .expect("greeting");
        stream
            .set_read_timeout(Some(Duration::from_millis(250)))
            .expect("read timeout");
        let mut buf = [0u8; 4096];
        let observed = match stream.read(&mut buf) {
            Ok(n) => n,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                0
            }
            Err(e) => panic!("unexpected server read error: {e:?}"),
        };
        tx.send(observed).expect("report byte count");
    });

    let mut client = NntpClient::connect(&addr).expect("greeting arrives");
    let outcome = client.article(message_id);
    drop(client);
    let observed = rx.recv_timeout(Duration::from_secs(5)).expect("byte count");
    server.join().expect("server thread");
    (outcome, observed)
}

fn assert_rejected_before_wire_write(message_id: &str) {
    let (outcome, observed) = attempt_with_byte_count(message_id);
    match outcome {
        Err(NntpError::InvalidMessageId(echo)) => {
            assert_eq!(
                echo,
                message_id.to_string(),
                "rejection must echo the offending id {message_id:?}"
            );
            assert!(
                !NntpError::InvalidMessageId(echo).is_provider_failure(),
                "a malformed id says nothing about the provider: {message_id:?}"
            );
        }
        other => panic!("hostile id {message_id:?} must yield InvalidMessageId, got {other:?}"),
    }
    assert_eq!(
        observed, 0,
        "hostile id {message_id:?} must write zero socket bytes before rejection"
    );
}

#[test]
fn hostile_message_ids_rejected_before_any_wire_write() {
    let hostile: &[&str] = &[
        "",
        "   ",
        "<>",
        "<<<>>>",
        "<   >",
        "<good-seg0@synthetic.test>",
        "  <good-seg0@synthetic.test>  ",
        " good-seg0@synthetic.test",
        "good-seg0@synthetic.test ",
        "x>\r\nBODY <other@article>",
        "seg\r\nINJECT@synthetic.test",
        "a\nb@c",
        "a\rb@c",
        "a\0b@c",
        "a b@c",
        "a\tb@c",
        "a<b@c",
        "a>b@c",
    ];
    for id in hostile {
        assert_rejected_before_wire_write(id);
    }
}
