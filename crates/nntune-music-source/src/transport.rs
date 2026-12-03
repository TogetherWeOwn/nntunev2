//! Runtime seam: the Worker (or a test stub) supplies HTTP and sleep.

/// HTTP method subset the contract uses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// One outbound request. `headers` may hold the bearer key, so this type
/// deliberately has no `Debug` impl.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

/// One response. Header names compare case-insensitively via
/// [`HttpResponse::header`]. The body may carry a signed grant, so `Debug`
/// shows only the status and sizes.
#[derive(Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl std::fmt::Debug for HttpResponse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpResponse")
            .field("status", &self.status)
            .field("headers", &self.headers.len())
            .field("body_bytes", &self.body.len())
            .finish()
    }
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Transport failure without any request detail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportError {
    Timeout,
    Network,
}

/// Sends requests (enforcing `timeout_ms`) and sleeps between retries.
#[allow(async_fn_in_trait)] // single-threaded Workers runtime: no Send bound wanted
pub trait HttpTransport {
    async fn send(
        &self,
        request: HttpRequest,
        timeout_ms: u32,
    ) -> Result<HttpResponse, TransportError>;
    async fn sleep_ms(&self, ms: u32);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn response_debug_hides_headers_and_body() {
        let headers = vec![("Location".into(), "https://f.example.com/zzz".into())];
        let r = HttpResponse {
            status: 200,
            headers,
            body: b"{\"url\":\"yyy\"}".to_vec(),
        };
        let shown = format!("{r:?}");
        assert!(
            !shown.contains("zzz") && !shown.contains("yyy") && shown.contains("200"),
            "{shown}"
        );
        assert_eq!(r.header("location"), Some("https://f.example.com/zzz"));
    }
}
