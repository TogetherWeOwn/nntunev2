// Test only. `run.sh` adds it to `handlers::tests` of a disposable checkout. It serves the real dispatcher, auth, store and SQL
// on loopback, with a mailbox and SQL access for the test. The accounts and songs are made up.
mod order_bridge {
    use super::*;
    use serde_json::json;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_postgres::{Client, NoTls};

    async fn connect() -> Result<Client, StoreError> {
        let config: tokio_postgres::Config = std::env::var("NNTUNE_TEST_DATABASE_URL").unwrap().parse().unwrap();
        let (client, connection) = config.connect(NoTls).await.map_err(|_| StoreError)?;
        tokio::spawn(async move { let _ = connection.await; });
        Ok(client)
    }

    /// The storage scope that `seed.py` publishes its songs under.
    fn scopes() -> ([u8; 16], [u8; 16], [u8; 16], &'static str, [u8; 16]) {
        let id = |n: u8| { let mut id = [0x5e, 0xea, 0, 9, 0, 0, 0x40, 0, 0x80, 0, 0, 0, 0, 0, 0, 0]; id[15] = n; id };
        (id(1), id(2), id(3), "zj-bucket", id(4))
    }

    #[tokio::test]
    #[ignore = "a server for ops/rollback-3280/order"]
    async fn serve() {
        tokio::task::LocalSet::new().run_until(async {
            let db: &'static Client = Box::leak(Box::new(connect().await.unwrap()));
            let mut made = harness();
            made.config.track_requests = true;
            made.config.track_requests_paid = true;
            made.config.private_listening = crate::private_listening::PrivateListening::parse(&std::env::var("ORDER_LISTENING").unwrap());
            let h: &'static Harness = Box::leak(Box::new(made));
            let port: u16 = std::env::var("ORDER_PORT").unwrap().parse().unwrap();
            let listener = TcpListener::bind(("127.0.0.1", port)).await.unwrap();
            println!("ready on {port}");
            loop {
                let (mut socket, _) = listener.accept().await.unwrap();
                socket.set_nodelay(true).unwrap();
                tokio::task::spawn_local(async move {
                    let mut raw = Vec::new();
                    let head = loop {
                        if let Some(at) = raw.windows(4).position(|w| w == b"\r\n\r\n") { break at; }
                        if socket.read_buf(&mut raw).await.unwrap_or(0) == 0 { return; }
                    };
                    let text = String::from_utf8_lossy(&raw[..head]).into_owned();
                    let mut lines = text.lines();
                    let mut first = lines.next().unwrap().split(' ');
                    let (method, target) = (first.next().unwrap().to_owned(), first.next().unwrap().to_owned());
                    let headers: HashMap<String, String> = lines.filter_map(|l| l.split_once(':'))
                        .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned())).collect();
                    let length: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                    let mut body = raw.split_off(head + 4);
                    while body.len() < length { if socket.read_buf(&mut body).await.unwrap_or(0) == 0 { return; } }
                    let mut replied: Vec<(String, String)> = vec![];
                    let failed = |e: tokio_postgres::Error| (500, json!({"error": format!("{e:?}")}).to_string());
                    let (status, out) = if target == "/__test/sql" {
                        db.batch_execute(std::str::from_utf8(&body).unwrap()).await.map_or_else(failed, |()| (200, "{}".to_owned()))
                    } else if target == "/__test/rows" {
                        let sql = format!("SELECT coalesce(json_agg(t), '[]')::text FROM ({}) t", std::str::from_utf8(&body).unwrap());
                        db.query_one(sql.as_str(), &[]).await.map_or_else(failed, |row| (200, row.get::<_, String>(0)))
                    } else if let Some(email) = target.strip_prefix("/__test/mail?") {
                        let token = h.mailer.sent.borrow().iter().rev().find(|(to, _)| to == email).map(|(_, token)| token.clone());
                        (200, json!({"token": token}).to_string())
                    } else {
                        let (path, _) = target.split_once('?').unwrap_or((&target, ""));
                        let url = format!("https://example.test{target}");
                        let verb = match method.as_str() { "POST" => worker::Method::Post, "PUT" => worker::Method::Put, "PATCH" => worker::Method::Patch, "DELETE" => worker::Method::Delete, _ => worker::Method::Get };
                        let request = Request {
                            method: method.clone(), path: crate::worker_entry::route_path(verb, path.to_owned(), || url::Url::parse(&url).ok()),
                            cookie: headers.get("cookie").cloned(), origin: Some(ORIGIN.into()), authorization: None, stripe_signature: None, body,
                        };
                        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs();
                        // Every sign-in comes from its own address, so the limit for one address never decides a case.
                        let source_ip = headers.get("x-test-ip").cloned().unwrap_or_else(|| h.ctx().source_ip);
                        let store = crate::worker_entry::search_store_for_postgres_test(connect, scopes());
                        let ctx = Ctx { cfg: &h.config, store: &store, mailer: &h.mailer, dialer: &h.dialer, dns: &h.dns, stripe: &h.stripe, now, source_ip };
                        let response = crate::worker_entry::handle_with_transport_headers(&ctx, request, &headers).await;
                        replied.extend(response.set_cookie.iter().map(|c| ("set-cookie".to_owned(), c.clone())));
                        replied.extend(response.extra_headers.iter().cloned());
                        (response.status, response.body.clone())
                    };
                    let body = if status == 204 { "" } else { out.as_str() };
                    let head = format!("HTTP/1.1 {status} Test\r\ncontent-type: application/json\r\ncontent-length: {}\r\nx-request-id: 0123456789abcdef\r\nconnection: close\r\n{}\r\n", body.len(),
                        replied.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect::<String>());
                    let _ = socket.write_all(head.as_bytes()).await;
                    let _ = socket.write_all(body.as_bytes()).await;
                    let _ = socket.shutdown().await;
                });
            }
        }).await;
    }
}
