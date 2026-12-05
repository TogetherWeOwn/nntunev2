//! Unmounted PostgreSQL lookup for private music playback.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use nntune_core::s3_locator::{S3Binding, S3Locator};
use tokio_postgres::{types::Type, Row};

use crate::{
    handlers::{browser_playback_relay::BrowserReceipt, StoreError},
    meter_sink::is_uuid_shaped,
    playback::LeaseRow,
    postgres::{PgConnect, PgQuery},
    storage_digest_read::{uuid_text, DigestReadTarget, ReadUuid},
    worker_entry::query_play_lease_row,
};

/// Independent pins for this exact committed receipt, supplied by the
/// trusted receipt store and provider configuration. The publication's
/// scoped storage reference uses the canonical track UUID as its ID.
pub struct PublicationPins<'a> {
    pub environment: [u8; 16],
    pub library: [u8; 16],
    pub accepted_seq: i64,
    pub provider_configuration: [u8; 16],
    pub bucket: &'a str,
    pub version: &'a str,
}

#[derive(PartialEq, Eq)]
pub struct ResolvedMusic {
    pub target: DigestReadTarget,
    pub locator: S3Locator,
    pub grant_deadline: SystemTime,
}

/// Call with a receipt and its pins from the authenticated private listening
/// flow and a bounded database connection. The lookup reads one committed
/// snapshot. Before any provider access, the caller still needs the committed
/// protected digest read for this target, matching custody and a live lease.
pub async fn resolve(
    client: &mut impl PgConnect,
    receipt: &BrowserReceipt,
    pins: &PublicationPins<'_>,
    grant_secret: &[u8],
    now: impl Fn() -> SystemTime,
) -> Result<Option<ResolvedMusic>, StoreError> {
    if !grant_valid(receipt, grant_secret, &now) {
        return Ok(None);
    }
    let tx = client.read_only_snapshot().await.map_err(|_| StoreError)?;
    let found = resolve_in(&tx, receipt, pins, grant_secret, &now).await?;
    tx.commit().await.map_err(|_| StoreError)?;
    Ok(found
        .filter(|current| current.authorizes(receipt, &now))
        .map(|current| current.music))
}

pub(crate) fn grant_valid(
    receipt: &BrowserReceipt,
    grant_secret: &[u8],
    now: &impl Fn() -> SystemTime,
) -> bool {
    now_secs(now).is_some_and(|time| receipt.valid_private_grant(grant_secret, time))
}

fn now_secs(now: &impl Fn() -> SystemTime) -> Option<u64> {
    now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|time| time.as_secs())
}

/// The receipt's publication with the lease row read beside it. Recheck
/// [`Current::authorizes`] after the snapshot commits.
pub struct Current {
    pub music: ResolvedMusic,
    lease: LeaseRow,
}

impl Current {
    pub fn authorizes(&self, receipt: &BrowserReceipt, now: &impl Fn() -> SystemTime) -> bool {
        lease_authorizes(&self.lease, receipt, now)
    }
}

fn lease_authorizes(
    lease: &LeaseRow,
    receipt: &BrowserReceipt,
    now: &impl Fn() -> SystemTime,
) -> bool {
    let expected = &receipt.lease;
    let exp = receipt.grant.exp_unix;
    lease.epoch == expected.epoch
        && exp <= lease.expires_at.min(lease.continuation_deadline)
        && now_secs(now).is_some_and(|time| {
            time < exp
                && lease.is_continuation(
                    &expected.session_id,
                    &expected.play_id,
                    &expected.track_id,
                    time,
                )
        })
}

/// The current-authority reads inside a caller's read-only snapshot. Both
/// reads are sent before either reply is awaited, so the driver pipelines
/// them behind any request the caller already queued in this snapshot.
pub(crate) async fn resolve_in(
    tx: &impl PgQuery,
    receipt: &BrowserReceipt,
    pins: &PublicationPins<'_>,
    grant_secret: &[u8],
    now: &impl Fn() -> SystemTime,
) -> Result<Option<Current>, StoreError> {
    if !grant_valid(receipt, grant_secret, now) {
        return Ok(None);
    }
    let (lease, publication) = futures_util::future::join(
        query_play_lease_row(tx, &receipt.user_id, &receipt.lease.play_id),
        lookup(
            tx,
            &receipt.lease.track_id,
            pins,
            Some(&receipt.artifact_sha256),
        ),
    )
    .await;
    let Some(lease) = lease?.filter(|lease| lease_authorizes(lease, receipt, now)) else {
        return Ok(None);
    };
    let Some((mut music, _)) = publication? else {
        return Ok(None);
    };
    music.grant_deadline = UNIX_EPOCH
        .checked_add(Duration::from_secs(receipt.grant.exp_unix))
        .ok_or(StoreError)?;
    Ok(Some(Current { music, lease }))
}

#[derive(Clone, Copy)]
pub(crate) struct PublicationScope<'a> {
    pub environment: [u8; 16],
    pub library: [u8; 16],
    pub provider_configuration: [u8; 16],
    pub bucket: &'a str,
}

impl<'a> From<&PublicationPins<'a>> for PublicationScope<'a> {
    fn from(pins: &PublicationPins<'a>) -> Self {
        Self {
            environment: pins.environment,
            library: pins.library,
            provider_configuration: pins.provider_configuration,
            bucket: pins.bucket,
        }
    }
}

pub(crate) async fn lookup(
    db: &impl PgQuery,
    track: &str,
    pins: &PublicationPins<'_>,
    digest: Option<&str>,
) -> Result<Option<(ResolvedMusic, Row)>, StoreError> {
    if pins.accepted_seq <= 0 || !valid_version(pins.version) {
        return Ok(None);
    }
    lookup_scoped(
        db,
        track,
        pins.into(),
        Some((pins.accepted_seq, pins.version)),
        digest,
    )
    .await
}

fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 1024
        && version.bytes().all(|b| b.is_ascii_graphic() && b != b',')
}

pub(crate) async fn lookup_scoped(
    db: &impl PgQuery,
    track: &str,
    scope: PublicationScope<'_>,
    pin: Option<(i64, &str)>,
    digest: Option<&str>,
) -> Result<Option<(ResolvedMusic, Row)>, StoreError> {
    if !is_uuid_shaped(track)
        || track.bytes().any(|b| b.is_ascii_uppercase())
        || scope.bucket.len() > 63
        || scope.bucket.contains('\0')
    {
        return Ok(None);
    }
    let (seq, version) = pin.unzip();
    let row = db
        .query_typed_opt(
            include_str!("private_catalogue_read.sql"),
            &[
                (&track, Type::TEXT),
                (&uuid_text(scope.environment), Type::TEXT),
                (&uuid_text(scope.library), Type::TEXT),
                (&seq, Type::INT8),
                (&uuid_text(scope.provider_configuration), Type::TEXT),
                (&scope.bucket, Type::TEXT),
                (&version, Type::TEXT),
                (&digest, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| StoreError)?;
    let Some(row) = row else {
        return Ok(None);
    };
    let id = |column| {
        row.try_get::<_, ReadUuid>(column)
            .map(|uuid| uuid.0)
            .map_err(|_| StoreError)
    };
    let version: &str = row.try_get("s3_version_id").map_err(|_| StoreError)?;
    if !valid_version(version) {
        return Ok(None);
    }
    let locator = S3Locator::new(
        scope.bucket.into(),
        row.try_get("s3_key").map_err(|_| StoreError)?,
        S3Binding::from_pin(scope.bucket, version.into()),
    )
    .map_err(|_| StoreError)?;
    let digest: &[u8] = row.try_get("plaintext_sha256").map_err(|_| StoreError)?;
    let target = DigestReadTarget {
        environment: scope.environment,
        library: scope.library,
        reference: id("track_id")?,
        object: id("object_id")?,
        generation: id("generation_id")?,
        provider_configuration: scope.provider_configuration,
        root_version: id("root_version_id")?,
        plaintext_sha256: digest.try_into().map_err(|_| StoreError)?,
        plaintext_bytes: row.try_get("plaintext_bytes").map_err(|_| StoreError)?,
    };
    Ok(Some((
        ResolvedMusic {
            target,
            locator,
            grant_deadline: UNIX_EPOCH,
        },
        row,
    )))
}

#[cfg(all(test, feature = "postgres-tests", not(target_arch = "wasm32")))]
#[path = "private_catalogue_read_postgres.rs"]
mod postgres_tests;
