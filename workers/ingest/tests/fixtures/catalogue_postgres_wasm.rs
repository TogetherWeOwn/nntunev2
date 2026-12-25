// Compiled only into the synthetic ingest and API WASM artifacts.
pub async fn connect() -> tokio_postgres::Client {
    let socket = worker::Socket::builder()
        .connect("127.0.0.1", 5432)
        .expect("test fixture");
    let config: tokio_postgres::Config =
        "user=postgres password=ci-throwaway dbname=nntune_ci sslmode=disable"
            .parse()
            .expect("test fixture");
    let (client, connection) = config
        .connect_raw(socket, tokio_postgres::NoTls)
        .await
        .expect("test fixture");
    wasm_bindgen_futures::spawn_local(async move { connection.await.expect("test fixture") });
    client
        .batch_execute("SET statement_timeout = '5s'; SET lock_timeout = '2s'")
        .await
        .expect("test fixture");
    client
}
