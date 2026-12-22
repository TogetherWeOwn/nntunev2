use std::time::Duration;
use tokio::{sync::oneshot, task::JoinHandle, time::timeout};
use tokio_postgres::Client;

const PHASE_TIMEOUT: Duration = Duration::from_secs(5);

pub fn phase() -> (oneshot::Sender<()>, oneshot::Receiver<()>) {
    oneshot::channel()
}

pub async fn reached(receiver: oneshot::Receiver<()>) -> Result<(), String> {
    timeout(PHASE_TIMEOUT, receiver)
        .await
        .map_err(|_| "phase barrier timed out".to_string())?
        .map_err(|_| "client exited before phase barrier".to_string())
}

pub async fn relation_wait<T: Send + 'static>(
    observer: &Client,
    task: &mut JoinHandle<T>,
    blocker_pid: i32,
    waiter_pid: i32,
    relation: &str,
    mode: &str,
) -> Result<(), String> {
    timeout(PHASE_TIMEOUT, async {
        let params: &[&(dyn tokio_postgres::types::ToSql + Sync)] =
            &[&blocker_pid, &waiter_pid, &relation, &mode];
        loop {
            tokio::select! {
                biased;
                _ = &mut *task => return Err("lock finished before wait barrier".to_string()),
                row = observer.query_one(
                    "SELECT $1 = ANY(pg_blocking_pids($2)) AND EXISTS (SELECT 1 FROM pg_locks WHERE pid = $2 AND relation = to_regclass($3) AND mode = $4 AND NOT granted)",
                    params,
                ) => {
                    if row.map_err(|e| e.to_string())?.get::<_, bool>(0) {
                        return Ok(());
                    }
                }
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .map_err(|_| "lock wait barrier timed out".to_string())?
}
