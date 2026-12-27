use super::PgClient;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_postgres::{Config, NoTls};

pub(crate) async fn offline_client() -> PgClient {
    let (client, mut server) = tokio::io::duplex(256);
    let mut config = Config::new();
    config.user("synthetic");
    let (connected, ()) = tokio::join!(config.connect_raw(client, NoTls), async {
        let len = server.read_u32().await.expect("test fixture");
        server
            .read_exact(&mut vec![0; len as usize - 4])
            .await
            .expect("test fixture");
        server
            .write_all(b"R\0\0\0\x08\0\0\0\0Z\0\0\0\x05I")
            .await
            .expect("test fixture");
    });
    let (client, _) = connected.expect("test fixture");
    PgClient::new(client)
}
