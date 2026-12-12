use redis::aio::ConnectionManager;

/// Waits until Valkey is reachable. The manager reconnects on its own afterwards.
pub async fn connect(url: &str) -> ConnectionManager {
    let client = redis::Client::open(url).expect("VALKEY_URL is not a valid redis:// URL");
    let conn = crate::retry("valkey", || ConnectionManager::new(client.clone())).await;
    tracing::info!("valkey ready");
    conn
}
