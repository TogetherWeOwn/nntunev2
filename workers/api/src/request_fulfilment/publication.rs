use nntune_core::s3_locator::{S3Binding, S3Locator};
use nntune_ingest::{
    catalogue_publication::{stage_with_duration, PublishedObject, VerifiedOccurrence},
    multipart::readback_inventory::VerifiedCompletedReadback,
    track_writers::TrackRow,
};
use tokio_postgres::{types::Type, Client, Transaction};

use super::{service_admission::admit_requesters, VerifiedFile};
use crate::{
    ingest_session_caller::{PreparedUpload, UploadError},
    private_listening::PrivateListening,
    storage_digest_read::uuid_text,
};

/// A retained, unquarantined object published by the owner in the scope.
const PUBLISHED: &str = "FROM public.ingest_jobs j
     JOIN public.catalogue_s3_sources s ON s.source_job_id = j.id
     JOIN public.storage_validated_digest_winners w USING (object_id)
     JOIN public.storage_validated_digest_references r
       ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
          (w.environment_id, w.library_id, s.track_id, w.object_id)
     WHERE j.user_id = $1 AND j.status = 'done'
       AND (w.environment_id, w.library_id) = ($2::text::uuid, $3::text::uuid)
       AND w.retain_until > clock_timestamp()
       AND NOT w.quarantined AND w.deleting_at IS NULL AND w.delete_until <= clock_timestamp()";

pub(crate) async fn published(
    writer: &Client,
    ticket: &str,
    owner: &str,
    environment: [u8; 16],
    library: [u8; 16],
) -> Result<bool, UploadError> {
    let (environment, library) = (uuid_text(environment), uuid_text(library));
    writer
        .query_typed_opt(
            &format!("SELECT 1 {PUBLISHED} AND j.id = $4"),
            &[
                (&owner, Type::TEXT),
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&ticket, Type::TEXT),
            ],
        )
        .await
        .map(|row| row.is_some())
        .map_err(|_| UploadError::Unconfirmed)
}

/// The ticket that published `verified`'s bytes in the scope, if any.
pub(crate) async fn published_twin(
    writer: &Client,
    verified: &VerifiedFile,
    owner: &str,
    environment: [u8; 16],
    library: [u8; 16],
) -> Result<Option<String>, UploadError> {
    let (environment, library) = (uuid_text(environment), uuid_text(library));
    let bytes = i64::try_from(verified.bytes).map_err(|_| UploadError::Refused)?;
    let row = writer
        .query_typed_opt(
            &format!(
                "SELECT j.id {PUBLISHED} AND w.plaintext_sha256 = decode($4, 'hex')
                   AND w.plaintext_bytes = $5 ORDER BY j.id LIMIT 1"
            ),
            &[
                (&owner, Type::TEXT),
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&verified.sha256, Type::TEXT),
                (&bytes, Type::INT8),
            ],
        )
        .await
        .map_err(|_| UploadError::Unconfirmed)?;
    row.map(|row| row.try_get(0).map_err(|_| UploadError::Unconfirmed))
        .transpose()
}

pub(crate) async fn publish(
    tx: &mut Transaction<'_>,
    ticket: &str,
    track: TrackRow<'_>,
    prepared: &PreparedUpload<'_>,
    verified: &VerifiedCompletedReadback<'_, '_>,
    (retain_until, policy): (i64, Option<&PrivateListening>),
) -> Result<(), UploadError> {
    use UploadError::{Refused, Unconfirmed};
    let owner = prepared.scope.principal;
    let inventory = verified.inventory();
    let pin = inventory.media();
    let version = pin.version.ok_or(Refused)?;
    let duration = verified.flac_duration_ms().ok_or(Refused)?;
    let root = prepared.context.identities[0];
    let object = prepared.intent.identities[2];
    let locator = S3Locator::new(
        inventory.bucket().into(),
        pin.object_key.into(),
        S3Binding::from_pin(inventory.bucket(), version.into()),
    )
    .map_err(|_| Refused)?;
    let page_versions = inventory
        .pages()
        .iter()
        .map(|(_, pin)| pin.version.ok_or(Refused))
        .collect::<Result<Vec<_>, _>>()?;
    tx.query_typed_opt(
        "WITH owner AS MATERIALIZED (SELECT id FROM public.users
           WHERE id = $2 AND role = 'admin' AND deleting_at IS NULL FOR SHARE)
         INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, status)
         SELECT $1, id, $1, 'done' FROM owner RETURNING id",
        &[(&ticket, Type::TEXT), (&owner, Type::TEXT)],
    )
    .await
    .map_err(|_| Unconfirmed)?
    .ok_or(Refused)?;
    tx.execute_typed(
        "INSERT INTO public.storage_s3_locator_intents (object_id, root_version_id, s3_bucket, s3_key, s3_version_id)
         VALUES ($1::text::uuid, $2::text::uuid, $3, $4, $5)",
        &[(&uuid_text(object), Type::TEXT), (&uuid_text(root), Type::TEXT), (&locator.bucket(), Type::TEXT), (&locator.key(), Type::TEXT), (&version, Type::TEXT)],
    ).await.map_err(|_| Unconfirmed)?;
    let occurrence = VerifiedOccurrence {
        job_id: ticket,
        owner_id: owner,
        object_id: object,
        track,
    };
    let receipt = PublishedObject {
        intent: prepared.intent,
        locator: &locator,
        plaintext_sha256: verified.origin().plaintext_sha256(),
        root_version_id: root,
        page_versions: &page_versions,
    };
    let track = stage_with_duration(tx, &occurrence, &receipt, Some(duration))
        .await
        .map_err(|_| Unconfirmed)?;
    admit_requesters(tx, policy, owner, (&track, ticket)).await;
    let attached: bool = tx
        .query_typed_one(
            include_str!("../handlers/private_trial/reference.sql"),
            &[(&track, Type::TEXT), (&retain_until, Type::INT8)],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .try_get(0)
        .map_err(|_| Unconfirmed)?;
    if !attached {
        return Err(Refused);
    }
    Ok(())
}
