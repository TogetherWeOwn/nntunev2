//! The mirror writer waits for publication claims before changing a placement.
//! Claim before the final read and settle only after a proven commit or abort.
//! A restore can reuse a transaction number, so only an exact receipt proves a commit.

use tokio_postgres::{
    types::{ToSql, Type},
    Client, Transaction,
};

use super::PgMirror;
use crate::postgres::{PgClient, PgConnect, PgQuery, PgTransaction};

/// Counts one claim in, only while the gate is open and no writer holds it.
const CLAIM_SQL: &str = "WITH counted AS (
    UPDATE public.nntune_placement_gate_v1 SET in_flight = in_flight + 1
     WHERE singleton AND installed AND NOT offline AND writer IS NULL AND operation IS NULL
     RETURNING 1)
  INSERT INTO public.nntune_placement_claims_v1 (claim, publisher)
  SELECT $1::text::uuid, $2 FROM counted";
/// The transaction a claim covers, with the start and incarnation of the app
/// primary it runs on. A crash inside one start keeps both yet loses an
/// acknowledged asynchronous commit and reissues its number, so the
/// publication commits synchronously.
const XACT_SQL: &str = "SELECT pg_current_xact_id()::text,
  (extract(epoch FROM pg_postmaster_start_time()) * 1000000)::bigint,
  current_setting('cluster_name'), set_config('synchronous_commit', 'on', true)";
/// Binds the claim once to that transaction and primary. A claim already
/// settled cannot be bound, so its publication cannot commit.
const BIND_SQL: &str = "UPDATE public.nntune_placement_claims_v1
  SET app_xid = $2::text::xid8, app_started_us = $3, app_incarnation = $4
  WHERE claim = $1::text::uuid AND app_xid IS NULL AND retired_at IS NULL";
/// Written in the publication's own transaction after the bind, so it exists
/// exactly when that publication committed.
const RECEIPT_SQL: &str = "INSERT INTO public.nntune_publication_receipts_v1 (claim, publisher)
  VALUES ($1::text::uuid, $2)";
/// This claim, and any other of this publisher's left by a lost process.
const OPEN_SQL: &str = "SELECT claim::text, app_xid::text, app_started_us, app_incarnation
  FROM public.nntune_placement_claims_v1
  WHERE publisher = $1 AND retired_at IS NULL
    AND (claim = $2::text::uuid OR created_at < clock_timestamp() - interval '1 minute')";
/// An abort counts only under the bound primary start and incarnation and without a receipt
/// naming either the claim or the transaction. An unprovable outcome keeps the claim counted.
const ENDED_SQL: &str = "SELECT CASE pg_xact_status($3::text::xid8)
    WHEN 'committed' THEN EXISTS (SELECT FROM public.nntune_publication_receipts_v1
      WHERE claim = $1::text::uuid AND publisher = $2 AND app_xid = $3::text::xid8)
    WHEN 'aborted' THEN NOT EXISTS (SELECT FROM public.nntune_publication_receipts_v1
      WHERE claim = $1::text::uuid OR app_xid = $3::text::xid8)
      AND $5 ~ '^[0-9a-f]{32}$'
      AND ($4, $5) = ((extract(epoch FROM pg_postmaster_start_time()) * 1000000)::bigint,
        current_setting('cluster_name'))
    ELSE false END IS TRUE";
/// Counts a claim out once, and only as it was observed.
const RETIRE_SQL: &str = "WITH retired AS (
    UPDATE public.nntune_placement_claims_v1 SET retired_at = clock_timestamp()
     WHERE claim = $1::text::uuid AND retired_at IS NULL
       AND (app_xid, app_started_us, app_incarnation)
         IS NOT DISTINCT FROM ($2::text::xid8, $3::bigint, $4::text)
     RETURNING 1)
  UPDATE public.nntune_placement_gate_v1 SET in_flight = in_flight - 1
   WHERE singleton AND EXISTS (SELECT FROM retired)";
/// No publication counted in or left unsettled, and no writer holding the gate.
const IDLE_SQL: &str =
    "SELECT in_flight = 0 AND NOT offline AND writer IS NULL AND operation IS NULL
    AND NOT EXISTS (SELECT FROM public.nntune_placement_claims_v1 WHERE retired_at IS NULL)
  FROM public.nntune_placement_gate_v1 WHERE singleton AND installed";
/// Closes the gate for one reference write, only while it is idle. Every
/// version of the publisher and the mirror writer waits while `writer` and
/// `operation` are set. The writer is the reference's import, and the
/// operation names the app transaction that writes it and that primary's start.
const HOLD_SQL: &str = "UPDATE public.nntune_placement_gate_v1 SET writer = $1::text::uuid, operation = $2
  WHERE singleton AND installed AND NOT offline AND writer IS NULL AND operation IS NULL AND in_flight = 0
    AND NOT EXISTS (SELECT FROM public.nntune_placement_claims_v1 WHERE retired_at IS NULL)";
/// The reference write the gate is held for, if any.
const HELD_SQL: &str = "SELECT writer::text, operation FROM public.nntune_placement_gate_v1
  WHERE singleton AND operation LIKE 'reference:%'";
/// Whether that write has ended: committed once its row is there, aborted only
/// under the start and incarnation it was bound to. A commit the statement's
/// snapshot does not show yet reads as not ended.
const WRITTEN_SQL: &str =
    "SELECT (EXISTS (SELECT FROM public.flac_imports WHERE import_id = $1::text::uuid)
  OR pg_xact_status($2::text::xid8) = 'aborted' AND $4 ~ '^[0-9a-f]{32}$'
    AND ($3, $4) = ((extract(epoch FROM pg_postmaster_start_time()) * 1000000)::bigint,
      current_setting('cluster_name'))) IS TRUE";
/// Reopens the gate for the hold as it was observed.
const RELEASE_SQL: &str =
    "UPDATE public.nntune_placement_gate_v1 SET writer = NULL, operation = NULL
  WHERE singleton AND writer = $1::text::uuid AND operation = $2";
const DURABLE_SQL: &str = "SELECT set_config('synchronous_commit', 'on', true),
  set_config('lock_timeout', '5s', true)";

type Param<'a> = (&'a (dyn ToSql + Sync), Type);

pub(crate) struct Gate {
    coordinator: PgClient,
    /// The app environment whose transactions this publisher's claims cover.
    publisher: String,
}

pub(crate) struct Claim(String);

impl Claim {
    pub(crate) fn new(uuid: String) -> Self {
        Self(uuid)
    }
}

impl Gate {
    pub(crate) fn new(coordinator: PgClient, publisher: String) -> Self {
        Self {
            coordinator,
            publisher,
        }
    }

    /// Whether this claim is counted in. False when the gate is closed,
    /// missing or the commit unconfirmed; then publish nothing.
    pub(crate) async fn claim(&mut self, claim: &Claim) -> bool {
        let params: [Param; 2] = [(&claim.0, Type::TEXT), (&self.publisher, Type::TEXT)];
        durably(&mut self.coordinator, CLAIM_SQL, &params).await
    }

    /// Ties the claim to `tx` and its primary before its final read, and
    /// writes its receipt in `tx`. On failure, abort `tx`.
    pub(crate) async fn bind(&mut self, claim: &Claim, tx: &Transaction<'_>) -> Result<(), ()> {
        let row = tx.query_typed_one(XACT_SQL, &[]).await.map_err(drop)?;
        let xid: String = row.try_get(0).map_err(drop)?;
        let started: i64 = row.try_get(1).map_err(drop)?;
        let incarnation: String = row.try_get(2).map_err(drop)?;
        let params: [Param; 4] = [
            (&claim.0, Type::TEXT),
            (&xid, Type::TEXT),
            (&started, Type::INT8),
            (&incarnation, Type::TEXT),
        ];
        if !durably(&mut self.coordinator, BIND_SQL, &params).await {
            return Err(());
        }
        let params: [Param; 2] = [(&claim.0, Type::TEXT), (&self.publisher, Type::TEXT)];
        match tx.execute_typed(RECEIPT_SQL, &params).await {
            Ok(1) => Ok(()),
            _ => Err(()),
        }
    }

    /// Whether no publication is in flight and no catalogue change is under
    /// way. False when that cannot be read.
    pub(crate) async fn idle(&self) -> bool {
        let row = self.coordinator.query_typed_opt(IDLE_SQL, &[]).await;
        matches!(
            row.map(|r| r.map(|r| r.try_get::<_, bool>(0))),
            Ok(Some(Ok(true)))
        )
    }

    /// Closes the gate to publications and catalogue changes, bound to `tx` and its primary,
    /// until [`Gate::settle_reference`] proves `tx`'s write of reference `import` ended, even
    /// if connections drop. On false, do not write: either is in flight, the primary has no
    /// incarnation to prove an abort by, or the commit is unconfirmed.
    pub(crate) async fn hold(&mut self, tx: &impl PgQuery, import: &str) -> bool {
        let Ok(row) = tx.query_typed_one(XACT_SQL, &[]).await else {
            return false;
        };
        let (Ok(xid), Ok(started), Ok(incarnation)) = (
            row.try_get::<_, String>(0),
            row.try_get::<_, i64>(1),
            row.try_get::<_, String>(2),
        ) else {
            return false;
        };
        if incarnation.len() != 32
            || !incarnation
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        {
            return false;
        }
        let operation = format!("reference:{xid}:{started}:{incarnation}");
        let params: [Param; 2] = [(&import, Type::TEXT), (&operation, Type::TEXT)];
        durably(&mut self.coordinator, HOLD_SQL, &params).await
    }

    /// Reopens the gate a reference hold closed, once `app` shows its write
    /// ended ([`WRITTEN_SQL`]). A hold whose write may still commit, or whose
    /// outcome cannot be proven, stays and keeps both out.
    pub(crate) async fn settle_reference(&mut self, app: &mut impl PgConnect) {
        let Ok(read) = self.coordinator.read_committed().await else {
            return;
        };
        let Ok(Some(row)) = read.query_typed_opt(HELD_SQL, &[]).await else {
            return;
        };
        drop(read);
        let (Ok(import), Ok(operation)) =
            (row.try_get::<_, String>(0), row.try_get::<_, String>(1))
        else {
            return;
        };
        let Some((xid, started, incarnation)) = bound(&operation) else {
            return;
        };
        let Ok(tx) = app.transaction().await else {
            return;
        };
        let params: [Param; 4] = [
            (&import, Type::TEXT),
            (&xid, Type::TEXT),
            (&started, Type::INT8),
            (&incarnation, Type::TEXT),
        ];
        let written = tx.query_typed_one(WRITTEN_SQL, &params).await;
        drop(tx);
        if matches!(written.map(|row| row.try_get::<_, bool>(0)), Ok(Ok(true))) {
            let params: [Param; 2] = [(&import, Type::TEXT), (&operation, Type::TEXT)];
            durably(&mut self.coordinator, RELEASE_SQL, &params).await;
        }
    }

    /// The placement as the gate's own primary holds it now.
    pub(crate) async fn mirror(&mut self) -> Result<PgMirror<PgTransaction<'_>>, ()> {
        let read = self.coordinator.read_committed().await.map_err(drop)?;
        Ok(PgMirror::new(read))
    }

    /// Counts out this claim and any abandoned one once `app` shows its
    /// transaction ended by the writer's rule ([`ENDED_SQL`]), or it never
    /// bound one. Any other claim stays counted and the writer waits.
    pub(crate) async fn settle(&mut self, app: &mut Client, claim: &Claim) {
        self.settle_claims(app, Some(&claim.0)).await;
    }

    /// Without a current claim, OPEN_SQL selects only this publisher's
    /// claims older than a minute. Age never proves a transaction ended.
    pub(crate) async fn settle_claims(&mut self, app: &mut Client, current: Option<&str>) {
        let Ok(read) = self.coordinator.read_committed().await else {
            return;
        };
        let params: [Param; 2] = [(&self.publisher, Type::TEXT), (&current, Type::TEXT)];
        let open = read.query_typed(OPEN_SQL, &params);
        let Ok(rows) = open.await else {
            return;
        };
        drop(read);
        for row in rows {
            let (Ok(id), Ok(xid), Ok(started), Ok(incarnation)) = (
                row.try_get::<_, String>(0),
                row.try_get::<_, Option<String>>(1),
                row.try_get::<_, Option<i64>>(2),
                row.try_get::<_, Option<String>>(3),
            ) else {
                continue;
            };
            let ended = match &xid {
                None => true,
                Some(xid) => {
                    let incarnation = incarnation.as_deref();
                    ended(app, &id, &self.publisher, xid, started, incarnation).await
                }
            };
            if ended {
                let params: [Param; 4] = [
                    (&id, Type::TEXT),
                    (&xid, Type::TEXT),
                    (&started, Type::INT8),
                    (&incarnation, Type::TEXT),
                ];
                durably(&mut self.coordinator, RETIRE_SQL, &params).await;
            }
        }
    }
}

/// The app transaction, start and incarnation a reference hold names.
fn bound(operation: &str) -> Option<(&str, i64, &str)> {
    let mut parts = operation.strip_prefix("reference:")?.split(':');
    let (xid, started, incarnation) = (parts.next()?, parts.next()?, parts.next()?);
    parts.next().is_none().then_some(())?;
    Some((xid, started.parse().ok()?, incarnation))
}

/// Whether the claim's app transaction, bound under `started` and
/// `incarnation`, has ended ([`ENDED_SQL`]), read outside any cache.
async fn ended(
    app: &mut Client,
    claim: &str,
    publisher: &str,
    xid: &str,
    started: Option<i64>,
    incarnation: Option<&str>,
) -> bool {
    let Ok(tx) = app.transaction().await else {
        return false;
    };
    let params: [Param; 5] = [
        (&claim, Type::TEXT),
        (&publisher, Type::TEXT),
        (&xid, Type::TEXT),
        (&started, Type::INT8),
        (&incarnation, Type::TEXT),
    ];
    let ended = tx.query_typed_one(ENDED_SQL, &params).await;
    matches!(ended.map(|row| row.try_get::<_, bool>(0)), Ok(Ok(true)))
}

/// Runs one statement that must change exactly one row, and true only once
/// its commit is confirmed.
async fn durably(coordinator: &mut PgClient, sql: &str, params: &[Param<'_>]) -> bool {
    let Ok(tx) = coordinator.read_committed().await else {
        return false;
    };
    if tx.query_typed(DURABLE_SQL, &[]).await.is_err() {
        return false;
    }
    match tx.execute_typed(sql, params).await {
        Ok(1) => tx.commit().await.is_ok(),
        _ => false,
    }
}
