use std::io::{self, BufRead, BufReader, ErrorKind, Write};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

use nntune_core::nntp::NntpConfig;
use nntune_core::pinned_transport::{validate_nntp_endpoint, TransportRejection};
use nntune_core::transport::{MAX_ARTICLE_BYTES, MAX_LINE_BYTES};

pub const PROVIDER_AUTH_EXPIRED_CODE: &str = "provider_auth_expired";

#[derive(Debug, PartialEq, Eq)]
pub enum NntpError {
    Io(String),
    NoSuchArticle(String),
    UnexpectedResponse(String),
    AuthExpired,
    ArticleTooLarge,
    InvalidMessageId(String),
    PortNotAllowed(u16),
}

impl NntpError {
    pub fn is_provider_failure(&self) -> bool {
        !matches!(
            self,
            NntpError::NoSuchArticle(_)
                | NntpError::AuthExpired
                | NntpError::ArticleTooLarge
                | NntpError::InvalidMessageId(_)
                | NntpError::PortNotAllowed(_)
        )
    }

    pub fn code(&self) -> &'static str {
        match self {
            NntpError::AuthExpired => PROVIDER_AUTH_EXPIRED_CODE,
            NntpError::PortNotAllowed(port) => TransportRejection::PortNotAllowed(*port).code(),
            _ => "request_failed",
        }
    }
}

fn parse_status_code(line: &str) -> Option<u16> {
    let stripped = line.trim_end_matches(['\r', '\n']);
    let bytes = stripped.as_bytes();
    if bytes.len() < 3 || !bytes[..3].iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    match bytes.get(3) {
        None | Some(b' ') => {}
        Some(_) => return None,
    }
    let code = u16::from(bytes[0] - b'0') * 100
        + u16::from(bytes[1] - b'0') * 10
        + u16::from(bytes[2] - b'0');
    Some(code)
}

pub fn valid_message_id(mid: &str) -> bool {
    nntune_core::segment_identity::valid_segment_id(mid)
}

impl From<std::io::Error> for NntpError {
    fn from(e: std::io::Error) -> Self {
        NntpError::Io(e.to_string())
    }
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct NntpDeadline {
    started: Instant,
    budget: Duration,
}

impl NntpDeadline {
    pub(crate) fn new(budget: Duration) -> Self {
        Self {
            started: Instant::now(),
            budget,
        }
    }

    fn remaining(&self) -> io::Result<Duration> {
        let remaining = self.budget.saturating_sub(self.started.elapsed());
        if remaining.is_zero() {
            Err(io::Error::new(
                ErrorKind::TimedOut,
                "NNTP operation deadline exceeded",
            ))
        } else {
            Ok(remaining)
        }
    }
}

pub struct NntpClient {
    reader: BufReader<std::net::TcpStream>,
    read_timeout: Duration,
    usable: bool,
}

impl NntpClient {
    pub fn connect(addr: &SocketAddr) -> Result<Self, NntpError> {
        Self::connect_with_timeouts(addr, UpstreamTimeouts::default())
    }

    pub fn connect_with_timeouts(
        addr: &SocketAddr,
        timeouts: UpstreamTimeouts,
    ) -> Result<Self, NntpError> {
        let deadline = NntpDeadline::new(timeouts.connect.saturating_add(timeouts.read));
        Self::connect_with_deadline(addr, timeouts, &deadline)
    }

    pub(crate) fn connect_with_deadline(
        addr: &SocketAddr,
        timeouts: UpstreamTimeouts,
        deadline: &NntpDeadline,
    ) -> Result<Self, NntpError> {
        if !addr.ip().is_loopback() {
            let config = NntpConfig {
                host: addr.ip().to_string(),
                port: addr.port(),
                tls: true,
                allow_insecure_plaintext: false,
                username: None,
                password: None,
                timeout: timeouts.connect,
                max_pipelined: 1,
                max_article_bytes: MAX_ARTICLE_BYTES,
            };
            if let Err(rejection) = validate_nntp_endpoint(&config) {
                return Err(match rejection {
                    TransportRejection::PortNotAllowed(port) => NntpError::PortNotAllowed(port),
                    other => NntpError::Io(other.to_string()),
                });
            }
        }
        let connect_timeout = timeouts.connect.min(deadline.remaining()?);
        if connect_timeout.is_zero() {
            return Err(
                io::Error::new(ErrorKind::TimedOut, "NNTP connect deadline exceeded").into(),
            );
        }
        let stream = std::net::TcpStream::connect_timeout(addr, connect_timeout)?;
        stream.set_read_timeout(Some(timeouts.read))?;
        stream.set_write_timeout(Some(timeouts.read))?;
        let mut client = Self {
            reader: BufReader::new(stream),
            read_timeout: timeouts.read,
            usable: true,
        };
        let greeting = client.read_line_with_deadline(deadline)?;
        match parse_status_code(&greeting) {
            Some(200) | Some(201) => Ok(client),
            Some(code) => Err(NntpError::UnexpectedResponse(format!(
                "unexpected NNTP greeting code {code}"
            ))),
            None => Err(NntpError::UnexpectedResponse(
                "malformed NNTP greeting".into(),
            )),
        }
    }

    pub(crate) fn prepare_for_reuse(
        &mut self,
        expected_peer: &SocketAddr,
        read_timeout: Duration,
    ) -> io::Result<bool> {
        if !self.usable || self.reader.get_ref().peer_addr()? != *expected_peer {
            return Ok(false);
        }
        self.reader.get_ref().set_read_timeout(Some(read_timeout))?;
        self.reader
            .get_ref()
            .set_write_timeout(Some(read_timeout))?;
        self.read_timeout = read_timeout;
        Ok(true)
    }

    pub fn article(&mut self, message_id: &str) -> Result<Vec<u8>, NntpError> {
        let deadline = NntpDeadline::new(self.read_timeout);
        self.article_with_deadline(message_id, &deadline)
    }

    pub(crate) fn article_with_deadline(
        &mut self,
        message_id: &str,
        deadline: &NntpDeadline,
    ) -> Result<Vec<u8>, NntpError> {
        if !self.usable {
            return Err(NntpError::UnexpectedResponse(
                "NNTP connection unusable".into(),
            ));
        }
        let result = self.read_article(message_id, deadline);
        if matches!(
            &result,
            Err(error) if !matches!(error, NntpError::NoSuchArticle(_) | NntpError::InvalidMessageId(_))
        ) {
            self.usable = false;
            let _ = self.reader.get_ref().shutdown(std::net::Shutdown::Both);
        }
        result
    }

    fn read_article(
        &mut self,
        message_id: &str,
        deadline: &NntpDeadline,
    ) -> Result<Vec<u8>, NntpError> {
        if !valid_message_id(message_id) {
            return Err(NntpError::InvalidMessageId(message_id.to_string()));
        }
        let cmd = format!("BODY <{message_id}>\r\n");
        let write_timeout = self.read_timeout.min(deadline.remaining()?);
        self.reader
            .get_mut()
            .set_write_timeout(Some(write_timeout))?;
        self.reader.get_mut().write_all(cmd.as_bytes())?;
        self.reader.get_mut().flush()?;
        let status = self.read_line_with_deadline(deadline)?;
        match parse_status_code(&status) {
            Some(222) => {
                let mut body = Vec::new();
                loop {
                    let mut line = Vec::new();
                    self.read_until_with_deadline(b'\n', &mut line, deadline)?;
                    line.pop();
                    if line.ends_with(b"\r") {
                        line.pop();
                    }
                    if line == b"." {
                        break;
                    }
                    let data = unstuff(&line);
                    if data.len() + 1 > MAX_ARTICLE_BYTES - body.len() {
                        return Err(NntpError::ArticleTooLarge);
                    }
                    let needed = body.len() + data.len() + 1;
                    if needed > body.capacity() {
                        let capacity = needed
                            .max(body.capacity().saturating_mul(2))
                            .min(MAX_ARTICLE_BYTES);
                        body.reserve_exact(capacity - body.len());
                    }
                    body.extend_from_slice(data);
                    body.push(b'\n');
                }
                Ok(body)
            }
            Some(480) | Some(481) => Err(NntpError::AuthExpired),
            Some(430) | Some(423) => Err(NntpError::NoSuchArticle(message_id.to_string())),
            Some(code) => Err(NntpError::UnexpectedResponse(format!(
                "unexpected NNTP reply code {code}"
            ))),
            None => Err(NntpError::UnexpectedResponse("malformed NNTP reply".into())),
        }
    }

    fn read_line_with_deadline(&mut self, deadline: &NntpDeadline) -> io::Result<String> {
        let mut bytes = Vec::new();
        self.read_until_with_deadline(b'\n', &mut bytes, deadline)?;
        String::from_utf8(bytes).map_err(|error| io::Error::new(ErrorKind::InvalidData, error))
    }

    fn read_until_with_deadline(
        &mut self,
        delimiter: u8,
        output: &mut Vec<u8>,
        deadline: &NntpDeadline,
    ) -> io::Result<()> {
        loop {
            let remaining = deadline.remaining()?;
            self.reader
                .get_ref()
                .set_read_timeout(Some(self.read_timeout.min(remaining)))?;
            let available = self.reader.fill_buf()?;
            if available.is_empty() {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "NNTP connection closed before line terminator",
                ));
            }
            let count = available
                .iter()
                .position(|byte| *byte == delimiter)
                .map_or(available.len(), |index| index + 1);
            let terminated = available[count - 1] == delimiter;
            if count > MAX_LINE_BYTES.saturating_sub(output.len()) {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "NNTP line exceeds byte limit",
                ));
            }
            output.extend_from_slice(&available[..count]);
            self.reader.consume(count);
            if terminated {
                return Ok(());
            }
        }
    }
}

pub(crate) fn unstuff(line: &[u8]) -> &[u8] {
    if line.first() == Some(&b'.') {
        &line[1..]
    } else {
        line
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpstreamTimeouts {
    pub connect: Duration,
    pub read: Duration,
}

impl Default for UpstreamTimeouts {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            read: Duration::from_secs(10),
        }
    }
}

impl UpstreamTimeouts {
    pub fn new(connect: Duration, read: Duration) -> Self {
        Self { connect, read }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_missing_article_is_not_a_provider_failure() {
        assert!(!NntpError::NoSuchArticle("m".into()).is_provider_failure());
        assert!(!NntpError::AuthExpired.is_provider_failure());
        assert!(!NntpError::ArticleTooLarge.is_provider_failure());
        assert_eq!(NntpError::AuthExpired.code(), PROVIDER_AUTH_EXPIRED_CODE);
        assert!(!NntpError::InvalidMessageId("x".into()).is_provider_failure());
        assert!(!NntpError::PortNotAllowed(80).is_provider_failure());
        assert_eq!(
            NntpError::PortNotAllowed(80).code(),
            TransportRejection::PortNotAllowed(80).code()
        );
        assert!(NntpError::Io("reset".into()).is_provider_failure());
        assert!(NntpError::UnexpectedResponse("502".into()).is_provider_failure());
    }

    #[test]
    fn message_id_validation_rejects_wire_breakers() {
        assert!(valid_message_id("abc123@synthetic.test"));
        assert!(valid_message_id("a-seg0@synthetic.test"));
        assert!(!valid_message_id(""));
        assert!(!valid_message_id("x>\r\nBODY <other@article>"));
        assert!(!valid_message_id("a\nb@c"));
        assert!(!valid_message_id("a\rb@c"));
        assert!(!valid_message_id("a b@c"));
        assert!(!valid_message_id("a<b@c"));
        assert!(!valid_message_id(&"a".repeat(251)));
        assert!(valid_message_id(&format!("{}@c", "a".repeat(248))));
        assert!(!valid_message_id("not-an-id"));
        assert!(!valid_message_id("a@b@c"));
        assert!(!valid_message_id("@synthetic.test"));
        assert!(!valid_message_id("local@"));
        assert!(!valid_message_id("s\u{e9}g@synthetic.test"));
        assert!(!valid_message_id("a\u{1}b@synthetic.test"));
        assert!(!valid_message_id("a\u{7f}b@synthetic.test"));
    }

    #[test]
    fn warm_connection_matches_its_peer_and_uses_current_read_timeout() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind warm NNTP");
        let addr = listener.local_addr().expect("local addr");
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept client");
            stream.write_all(b"200 warm NNTP ready\r\n").unwrap();
            let mut byte = [0];
            let _ = stream.read(&mut byte);
        });

        let original = UpstreamTimeouts::new(Duration::from_secs(2), Duration::from_millis(20));
        let mut client = NntpClient::connect_with_timeouts(&addr, original).expect("greeting");
        let current_read_timeout = Duration::from_millis(500);
        assert!(client
            .prepare_for_reuse(&addr, current_read_timeout)
            .expect("socket options update"));
        assert_eq!(client.read_timeout, current_read_timeout);

        let other_peer: SocketAddr = "127.0.0.1:119".parse().unwrap();
        assert!(!client
            .prepare_for_reuse(&other_peer, Duration::from_secs(1))
            .expect("peer check"));
        assert_eq!(client.read_timeout, current_read_timeout);

        drop(client);
        server.join().expect("server thread");
    }
}
