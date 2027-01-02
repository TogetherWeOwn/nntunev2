//! Statement execution on Hyperdrive uses the driver's unnamed protocol.
//! Project result columns as built-in PostgreSQL types. The driver can prepare
//! a named catalog lookup when decoding an unfamiliar result type.

use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use tokio_postgres::error::SqlState;

use tokio_postgres::{
    types::{ToSql, Type},
    Client, Error, IsolationLevel, Row, Transaction,
};

/// ```no_run
/// use nntune_api::postgres::{PgClient, PgQuery, PgTransaction};
/// use tokio_postgres::types::Type;
/// async fn typed_query(client: &PgClient, tx: &PgTransaction<'_>) {
///     client.query_typed_one("SELECT $1::int4", &[(&1i32, Type::INT4)]).await.unwrap();
///     tx.query_typed_one("SELECT $1::int4", &[(&1i32, Type::INT4)]).await.unwrap();
/// }
/// ```
///
/// ```compile_fail
/// use nntune_api::postgres::PgClient;
/// async fn named_query(client: &PgClient) {
///     client.query_one("SELECT 1", &[]).await.unwrap();
/// }
/// ```
/// ```compile_fail
/// use nntune_api::postgres::PgClient;
/// async fn arbitrary_batch(client: &PgClient) {
///     client.batch_execute("SELECT 1").await.unwrap();
/// }
/// ```
pub struct PgClient(Client, AtomicBool);

/// ```compile_fail
/// use nntune_api::postgres::PgTransaction;
/// fn raw_client(tx: &PgTransaction<'_>) {
///     let _ = tx.client();
/// }
/// ```
pub struct PgTransaction<'a>(Transaction<'a>, AtomicBool, AtomicBool);

type Param<'a> = (&'a (dyn ToSql + Sync), Type);

mod sealed {
    pub trait Sealed {
        fn defer_layout_probe(&self) -> bool {
            false
        }
    }
}

pub trait PgQuery: sealed::Sealed {
    fn compact_mirror(&self) -> bool {
        false
    }

    fn clear_compact_mirror(&self) {}

    fn query_typed(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> impl Future<Output = Result<Vec<Row>, Error>> + Send;

    fn query_typed_opt(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> impl Future<Output = Result<Option<Row>, Error>> + Send;

    fn query_typed_one(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> impl Future<Output = Result<Row, Error>> + Send;

    fn execute_typed(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> impl Future<Output = Result<u64, Error>> + Send;
}

pub(crate) trait MirrorQuery: PgQuery {
    // Rollback drops the marker and revokes schema access in the same commit.
    // Confirm that transition before retrying so a broken packed grant stays visible.
    async fn rolled_back(&self, error: &Error) -> bool {
        if !matches!(
            error.code(),
            Some(
                &SqlState::INSUFFICIENT_PRIVILEGE
                    | &SqlState::UNDEFINED_TABLE
                    | &SqlState::INVALID_SCHEMA_NAME
                    | &SqlState::UNDEFINED_FUNCTION
            )
        ) {
            return false;
        }
        // An aborted snapshot cannot probe the marker (25P02). Its owner
        // must end the transaction and retry the entire read on a fresh snapshot.
        if self.defer_layout_probe() {
            return false;
        }
        self.confirm_rollback().await
    }

    async fn confirm_rollback(&self) -> bool {
        let active = self
            .query_typed_one(crate::catalogue_compact::LAYOUT, &[])
            .await
            .and_then(|row| row.try_get::<_, bool>(0));
        if matches!(active, Ok(false)) {
            self.clear_compact_mirror();
            return true;
        }
        false
    }

    // These catalogue statements still use row tables or search views for their
    // main results. Only the two loader-managed relations have live overlays.
    async fn query_with_overlays(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> Result<Vec<Row>, Error> {
        if !self.compact_mirror() {
            return self.query_typed(sql, params).await;
        }
        let packed = sql
            .replace(" mb_recording_credit ", " mb_pruned.mb_recording_credit ")
            .replace(
                " mb_recording_display_title ",
                " mb_pruned.mb_recording_display_title ",
            )
            .replace(
                "public.mb_recording_display_title ",
                "mb_pruned.mb_recording_display_title ",
            );
        self.query_mirror(sql, &packed, params).await
    }

    async fn query_mirror(
        &self,
        ordinary: &str,
        packed: &str,
        params: &[Param<'_>],
    ) -> Result<Vec<Row>, Error> {
        if self.compact_mirror() {
            match self.query_typed(packed, params).await {
                Err(ref error) if self.rolled_back(error).await => {}
                result => return result,
            }
        }
        self.query_typed(ordinary, params).await
    }

    async fn query_mirror_opt(
        &self,
        ordinary: &str,
        packed: &str,
        params: &[Param<'_>],
    ) -> Result<Option<Row>, Error> {
        if self.compact_mirror() {
            match self.query_typed_opt(packed, params).await {
                Err(ref error) if self.rolled_back(error).await => {}
                result => return result,
            }
        }
        self.query_typed_opt(ordinary, params).await
    }
}

impl<T: PgQuery> MirrorQuery for T {}

pub trait PgConnect: PgQuery {
    fn transaction(&mut self) -> impl Future<Output = Result<PgTransaction<'_>, Error>> + Send;

    fn read_only_snapshot(
        &mut self,
    ) -> impl Future<Output = Result<PgTransaction<'_>, Error>> + Send;

    fn read_committed(&mut self) -> impl Future<Output = Result<PgTransaction<'_>, Error>> + Send;
}

macro_rules! impl_pg_query {
    ($pg:ty $(, $inner:tt, $layout:tt $(, $pending:tt)?)?) => {
        impl sealed::Sealed for $pg {
            $($(
                fn defer_layout_probe(&self) -> bool {
                    self.$pending.store(true, Ordering::Relaxed);
                    true
                }
            )?)?
        }

        impl PgQuery for $pg {
            $(
                fn compact_mirror(&self) -> bool {
                    self.$layout.load(Ordering::Relaxed)
                }

                fn clear_compact_mirror(&self) {
                    self.$layout.store(false, Ordering::Relaxed);
                }
            )?

            async fn query_typed(&self, sql: &str, params: &[Param<'_>]) -> Result<Vec<Row>, Error> {
                self$(.$inner)?.query_typed(sql, params).await
            }

            async fn query_typed_opt(
                &self,
                sql: &str,
                params: &[Param<'_>],
            ) -> Result<Option<Row>, Error> {
                self$(.$inner)?.query_typed_opt(sql, params).await
            }

            async fn query_typed_one(&self, sql: &str, params: &[Param<'_>]) -> Result<Row, Error> {
                self$(.$inner)?.query_typed_one(sql, params).await
            }

            async fn execute_typed(&self, sql: &str, params: &[Param<'_>]) -> Result<u64, Error> {
                self$(.$inner)?.execute_typed(sql, params).await
            }
        }
    };
}

macro_rules! impl_pg_connect {
    ($pg:ty $(, $inner:tt)?) => {
        impl PgConnect for $pg {
            async fn transaction(&mut self) -> Result<PgTransaction<'_>, Error> {
                let compact = self.compact_mirror();
                self$(.$inner)?
                    .transaction()
                    .await
                    .map(|tx| PgTransaction(tx, compact.into(), false.into()))
            }

            async fn read_only_snapshot(&mut self) -> Result<PgTransaction<'_>, Error> {
                let compact = self.compact_mirror();
                self$(.$inner)?
                    .build_transaction()
                    .isolation_level(IsolationLevel::RepeatableRead)
                    .read_only(true)
                    .start()
                    .await
                    .map(|tx| PgTransaction(tx, compact.into(), false.into()))
            }

            async fn read_committed(&mut self) -> Result<PgTransaction<'_>, Error> {
                let compact = self.compact_mirror();
                self$(.$inner)?
                    .build_transaction()
                    .isolation_level(IsolationLevel::ReadCommitted)
                    .start()
                    .await
                    .map(|tx| PgTransaction(tx, compact.into(), false.into()))
            }

        }
    };
}

impl_pg_query!(PgClient, 0, 1);
impl_pg_query!(PgTransaction<'_>, 0, 1, 2);
impl_pg_connect!(PgClient, 0);

#[cfg(any(
    all(any(test, feature = "postgres-tests"), not(target_arch = "wasm32")),
    all(feature = "billing-owned-wasm-test", target_arch = "wasm32"),
))]
impl_pg_query!(Client);
#[cfg(all(any(test, feature = "postgres-tests"), not(target_arch = "wasm32")))]
impl_pg_connect!(Client);
#[cfg(all(any(test, feature = "postgres-tests"), not(target_arch = "wasm32")))]
impl_pg_query!(Transaction<'_>);

thread_local! {
    static EXPIRIES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub(crate) fn note_expiry() {
    EXPIRIES.with(|count| count.set(count.get() + 1));
}

pub(crate) fn expiries() -> u64 {
    EXPIRIES.with(std::cell::Cell::get)
}

#[derive(Default)]
pub(crate) struct AppClientSlot {
    idle: std::cell::RefCell<Option<PgClient>>,
    unpooled: bool,
}

impl AppClientSlot {
    #[cfg(all(feature = "postgres-tests", not(target_arch = "wasm32")))]
    pub(crate) fn unpooled() -> Self {
        Self {
            idle: Default::default(),
            unpooled: true,
        }
    }

    pub(crate) fn take_open(&self) -> Option<PgClient> {
        self.idle.take().filter(|client| !client.is_closed())
    }

    fn put(&self, client: PgClient, loaned_at: u64) {
        if self.unpooled || client.is_closed() || expiries() != loaned_at {
            return;
        }
        let mut slot = self.idle.borrow_mut();
        if slot.is_none() {
            *slot = Some(client);
        }
    }
}

pub(crate) struct PooledClient<'a> {
    client: Option<PgClient>,
    slot: Option<&'a AppClientSlot>,
    loaned_at: u64,
}

impl<'a> PooledClient<'a> {
    pub(crate) fn new(client: PgClient, slot: Option<&'a AppClientSlot>) -> Self {
        Self {
            client: Some(client),
            slot,
            loaned_at: expiries(),
        }
    }
}

impl std::ops::Deref for PooledClient<'_> {
    type Target = PgClient;

    fn deref(&self) -> &PgClient {
        self.client.as_ref().expect("held until drop")
    }
}

impl std::ops::DerefMut for PooledClient<'_> {
    fn deref_mut(&mut self) -> &mut PgClient {
        self.client.as_mut().expect("held until drop")
    }
}

impl Drop for PooledClient<'_> {
    fn drop(&mut self) {
        if let Some(client) = self.client.take() {
            if let Some(slot) = self.slot {
                slot.put(client, self.loaned_at);
            }
        }
    }
}

impl sealed::Sealed for PooledClient<'_> {}

impl PgQuery for PooledClient<'_> {
    fn compact_mirror(&self) -> bool {
        PgQuery::compact_mirror(&**self)
    }

    fn clear_compact_mirror(&self) {
        PgQuery::clear_compact_mirror(&**self);
    }

    fn query_typed(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> impl Future<Output = Result<Vec<Row>, Error>> + Send {
        PgQuery::query_typed(&**self, sql, params)
    }

    fn query_typed_opt(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> impl Future<Output = Result<Option<Row>, Error>> + Send {
        PgQuery::query_typed_opt(&**self, sql, params)
    }

    fn query_typed_one(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> impl Future<Output = Result<Row, Error>> + Send {
        PgQuery::query_typed_one(&**self, sql, params)
    }

    fn execute_typed(
        &self,
        sql: &str,
        params: &[Param<'_>],
    ) -> impl Future<Output = Result<u64, Error>> + Send {
        PgQuery::execute_typed(&**self, sql, params)
    }
}

impl PgConnect for PooledClient<'_> {
    fn transaction(&mut self) -> impl Future<Output = Result<PgTransaction<'_>, Error>> + Send {
        PgConnect::transaction(&mut **self)
    }

    fn read_only_snapshot(
        &mut self,
    ) -> impl Future<Output = Result<PgTransaction<'_>, Error>> + Send {
        PgConnect::read_only_snapshot(&mut **self)
    }

    fn read_committed(&mut self) -> impl Future<Output = Result<PgTransaction<'_>, Error>> + Send {
        PgConnect::read_committed(&mut **self)
    }
}

impl PgClient {
    pub(crate) async fn mirror_snapshot<T>(
        &mut self,
        mut read: impl AsyncFnMut(&PgTransaction<'_>) -> Result<T, crate::handlers::StoreError>,
    ) -> Result<T, crate::handlers::StoreError> {
        use crate::handlers::StoreError;
        loop {
            let tx = self.read_only_snapshot().await.map_err(|_| StoreError)?;
            let result = read(&tx).await;
            if !tx.2.load(Ordering::Relaxed) {
                return result;
            }
            tx.rollback().await.map_err(|_| StoreError)?;
            if !self.confirm_rollback().await {
                return result;
            }
        }
    }

    pub fn new(client: Client) -> Self {
        Self(client, false.into())
    }

    pub(crate) async fn with_mirror_layout(mut self) -> Result<Self, Error> {
        let layout = crate::catalogue_compact::LAYOUT;
        *self.1.get_mut() = self.query_typed_one(layout, &[]).await?.try_get(0)?;
        Ok(self)
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.0.is_closed()
    }

    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    pub(crate) async fn set_statement_timeout(&self, ms: u64) -> Result<(), Error> {
        self.0
            .batch_execute(&format!("SET statement_timeout = {ms}"))
            .await
    }

    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    pub(crate) fn cancel_token(&self) -> tokio_postgres::CancelToken {
        self.0.cancel_token()
    }
}

pub(crate) trait PgBilling: PgQuery {
    fn begin_billing(&self, remaining_ms: u64) -> impl Future<Output = Result<(), Error>> + Send;
    fn commit_billing(&self) -> impl Future<Output = Result<(), Error>> + Send;
    fn rollback_billing(&self) -> impl Future<Output = Result<(), Error>> + Send;

    #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
    fn disable_billing_watchdogs(&self) -> impl Future<Output = Result<(), Error>> + Send;
}

macro_rules! impl_pg_billing {
    ($pg:ty $(, $inner:tt)?) => {
        impl PgBilling for $pg {
            async fn begin_billing(&self, remaining_ms: u64) -> Result<(), Error> {
                let lock_ms = remaining_ms.min(4_000);
                let statement_ms = remaining_ms.min(5_000);
                let idle_ms = remaining_ms.min(5_000);
                self$(.$inner)?.batch_execute(&format!(
                    "BEGIN ISOLATION LEVEL READ COMMITTED; SET LOCAL transaction_timeout = {remaining_ms}; SET LOCAL lock_timeout = {lock_ms}; SET LOCAL statement_timeout = {statement_ms}; SET LOCAL idle_in_transaction_session_timeout = {idle_ms}"
                )).await
            }

            async fn commit_billing(&self) -> Result<(), Error> {
                self$(.$inner)?.batch_execute("COMMIT").await
            }

            async fn rollback_billing(&self) -> Result<(), Error> {
                self$(.$inner)?.batch_execute("ROLLBACK").await
            }

            #[cfg(all(target_arch = "wasm32", feature = "billing-owned-wasm-test"))]
            async fn disable_billing_watchdogs(&self) -> Result<(), Error> {
                self$(.$inner)?.batch_execute(
                    "SET LOCAL idle_in_transaction_session_timeout = 0; SET LOCAL transaction_timeout = 0",
                ).await
            }
        }
    };
}

impl_pg_billing!(PgClient, 0);
#[cfg(any(
    all(any(test, feature = "postgres-tests"), not(target_arch = "wasm32")),
    all(feature = "billing-owned-wasm-test", target_arch = "wasm32"),
))]
impl_pg_billing!(Client);

impl PgTransaction<'_> {
    /// Stops PostgreSQL compiling this transaction's queries. It decides from an
    /// estimate, and on a query with many parts compiling can outlast running.
    pub(crate) async fn set_local_no_compiling(&self) -> Result<(), Error> {
        self.0.batch_execute("SET LOCAL jit = off").await
    }

    pub(crate) async fn set_local_statement_timeout(&self, ms: u64) -> Result<(), Error> {
        self.0
            .batch_execute(&format!("SET LOCAL statement_timeout = {ms}"))
            .await
    }

    pub(crate) async fn commit(self) -> Result<(), Error> {
        self.0.commit().await
    }

    pub(crate) async fn rollback(self) -> Result<(), Error> {
        self.0.rollback().await
    }
}
