use nntune_core::s3_locator::{S3Binding, S3Locator};
use nntune_ingest::{
    catalogue_publication::{
        stage_before_owner_fence, PublicationError, PublishedObject, VerifiedOccurrence,
        MAX_TRACK_TITLE_BYTES,
    },
    multipart::readback_inventory::VerifiedCompletedReadback,
    track_writers::{validate_track_row, TrackRow},
};
use tokio_postgres::{
    types::{ToSql, Type},
    Client, Transaction,
};

use super::{service_admission::admit_requesters, VerifiedFile};
use crate::{
    ingest_session_caller::{PreparedUpload, UploadError},
    private_listening::PrivateListening,
    storage_digest_read::uuid_text,
};

/// A retained, unquarantined object published by the owner in the scope.
const PUBLISHED: &str = "FROM public.ingest_jobs j
     JOIN public.catalogue_s3_sources s ON s.source_job_id = j.id
     JOIN public.tracks t ON t.id = s.track_id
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

/// The ticket already serving `track`, when it plays.
pub(crate) async fn serving(
    writer: &Client,
    track: TrackRow<'_>,
    (owner, environment, library): (&str, [u8; 16], [u8; 16]),
) -> Result<Option<String>, UploadError> {
    let (environment, library) = (uuid_text(environment), uuid_text(library));
    let row = writer
        .query_typed_opt(
            &format!(
                "SELECT j.id {PUBLISHED}
                   AND (t.release_id, t.medium_no, t.track_no, t.mbid)
                     = ($4::text::uuid, $5, $6, $7::text::uuid)
                 ORDER BY j.id LIMIT 1"
            ),
            &[
                (&owner, Type::TEXT),
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&track.release_id, Type::TEXT),
                (&track.medium_no, Type::INT4),
                (&track.track_no, Type::INT4),
                (&track.mbid, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| UploadError::Unconfirmed)?;
    row.map(|row| row.try_get(0))
        .transpose()
        .map_err(|_| UploadError::Unconfirmed)
}

/// Publishes `track` under `ticket` against an object that already holds
/// `verified`'s bytes, as [`publish`] would after an upload. The library
/// keeps one object per digest, so a sibling edition's identical file can
/// only be published this way. Returns the ticket now serving `track`:
/// `ticket`, or the twin's own when it already serves this very track;
/// `None` when no such object exists.
pub(crate) async fn adopt_twin(
    tx: &mut Transaction<'_>,
    ticket: &str,
    track: TrackRow<'_>,
    verified: &VerifiedFile,
    (owner, environment, library): (&str, [u8; 16], [u8; 16]),
    (retain_until, policy): (i64, Option<&PrivateListening>),
) -> Result<Option<String>, UploadError> {
    use UploadError::{Refused, Unconfirmed};
    validate_track_row(&track).map_err(|_| Refused)?;
    if track.title.len() > MAX_TRACK_TITLE_BYTES {
        return Err(Refused);
    }
    let (environment, library) = (uuid_text(environment), uuid_text(library));
    let bytes = i64::try_from(verified.bytes).map_err(|_| Refused)?;
    let twin = tx
        .query_typed_opt(
            &format!(
                "SELECT w.object_id::text, t.duration_ms, j.id,
                   (t.release_id, t.medium_no, t.track_no, t.mbid) = ($6::text::uuid, $7, $8, $9::text::uuid)
                 {PUBLISHED} AND w.plaintext_sha256 = decode($4, 'hex')
                   AND w.plaintext_bytes = $5
                 ORDER BY 4 DESC, j.id LIMIT 1 FOR UPDATE OF w"
            ),
            &[
                (&owner, Type::TEXT),
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&verified.sha256, Type::TEXT),
                (&bytes, Type::INT8),
                (&track.release_id, Type::TEXT),
                (&track.medium_no, Type::INT4),
                (&track.track_no, Type::INT4),
                (&track.mbid, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    let Some(twin) = twin else {
        return Ok(None);
    };
    let (object, duration): (String, Option<i32>) = (
        twin.try_get(0).map_err(|_| Unconfirmed)?,
        twin.try_get(1).map_err(|_| Unconfirmed)?,
    );
    // Re-pointing the track's source would orphan the ticket that serves it.
    if twin.try_get(3).map_err(|_| Unconfirmed)? {
        return twin.try_get(2).map(Some).map_err(|_| Unconfirmed);
    }
    let seq: i64 = tx
        .query_typed_opt(
            "WITH owner AS MATERIALIZED (SELECT id FROM public.users
               WHERE id = $2 AND role = 'admin' AND deleting_at IS NULL)
             INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, status)
             SELECT $1, id, $1, 'done' FROM owner RETURNING accepted_seq",
            &[(&ticket, Type::TEXT), (&owner, Type::TEXT)],
        )
        .await
        .map_err(|_| Unconfirmed)?
        .ok_or(Refused)?
        .try_get(0)
        .map_err(|_| Unconfirmed)?;
    let identity: [(&(dyn ToSql + Sync), Type); 5] = [
        (&track.release_id, Type::TEXT),
        (&track.medium_no, Type::INT4),
        (&track.track_no, Type::INT4),
        (&track.mbid, Type::TEXT),
        (&duration, Type::INT4),
    ];
    tx.execute_typed(
        "INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, duration_ms, title)
         VALUES ($1::text::uuid, $2, $3, $4::text::uuid, $5, $6)
         ON CONFLICT (release_id, medium_no, track_no) DO NOTHING",
        &[
            identity[0].clone(),
            identity[1].clone(),
            identity[2].clone(),
            identity[3].clone(),
            identity[4].clone(),
            (&track.title, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| Unconfirmed)?;
    let track_id: String = tx
        .query_typed_opt(
            "SELECT id::text FROM public.tracks
             WHERE release_id = $1::text::uuid AND medium_no = $2 AND track_no = $3
               AND mbid = $4::text::uuid AND ($5::integer IS NULL OR duration_ms = $5)
             FOR NO KEY UPDATE",
            &identity,
        )
        .await
        .map_err(|_| Unconfirmed)?
        .ok_or(Refused)?
        .try_get(0)
        .map_err(|_| Unconfirmed)?;
    tx.query_typed_opt(
        "INSERT INTO public.catalogue_s3_sources AS current (track_id, source_job_id, accepted_seq, object_id)
         VALUES ($1::text::uuid, $2, $3, $4::text::uuid)
         ON CONFLICT (track_id) DO UPDATE
             SET source_job_id = EXCLUDED.source_job_id,
                 accepted_seq = EXCLUDED.accepted_seq,
                 object_id = EXCLUDED.object_id
         WHERE current.accepted_seq < EXCLUDED.accepted_seq AND EXISTS (
             SELECT FROM public.storage_validated_digest_winners prior
             WHERE prior.object_id = current.object_id
               AND (prior.environment_id, prior.library_id) = ($5::text::uuid, $6::text::uuid))
         RETURNING 1",
        &[
            (&track_id, Type::TEXT),
            (&ticket, Type::TEXT),
            (&seq, Type::INT8),
            (&object, Type::TEXT),
            (&environment, Type::TEXT),
            (&library, Type::TEXT),
        ],
    )
    .await
    .map_err(|_| Unconfirmed)?
    .ok_or(Refused)?;
    admit_requesters(tx, policy, owner, (&track_id, ticket)).await;
    attach_reference(tx, &track_id, retain_until).await?;
    fence_owner(tx, owner).await?;
    Ok(Some(ticket.to_owned()))
}

/// Whether another upload holds a live digest lease on `verified`'s bytes.
pub(crate) async fn digest_reserved(
    tx: &Transaction<'_>,
    verified: &VerifiedFile,
    environment: [u8; 16],
    library: [u8; 16],
) -> Result<bool, UploadError> {
    let (environment, library) = (uuid_text(environment), uuid_text(library));
    let bytes = i64::try_from(verified.bytes).map_err(|_| UploadError::Refused)?;
    tx.query_typed_opt(
        "SELECT 1 FROM public.storage_digest_reservations
         WHERE (environment_id, library_id) = ($1::text::uuid, $2::text::uuid)
           AND plaintext_sha256 = decode($3, 'hex') AND plaintext_bytes = $4
           AND expires_at > clock_timestamp()",
        &[
            (&environment, Type::TEXT),
            (&library, Type::TEXT),
            (&verified.sha256, Type::TEXT),
            (&bytes, Type::INT8),
        ],
    )
    .await
    .map(|row| row.is_some())
    .map_err(|_| UploadError::Unconfirmed)
}

/// Ends the digest lease `object`'s upload took, and no other's: a later
/// attempt's lease names its own object.
pub(crate) async fn release_lease(
    writer: &Client,
    verified: &VerifiedFile,
    (environment, library): ([u8; 16], [u8; 16]),
    object: [u8; 16],
) -> Result<(), UploadError> {
    let (environment, library) = (uuid_text(environment), uuid_text(library));
    let bytes = i64::try_from(verified.bytes).map_err(|_| UploadError::Refused)?;
    writer
        .query_typed(
            "SELECT public.release_storage_digest(object_id, generation)
             FROM public.storage_digest_reservations
             WHERE (environment_id, library_id) = ($1::text::uuid, $2::text::uuid)
               AND plaintext_sha256 = decode($3, 'hex') AND plaintext_bytes = $4
               AND object_id = $5::text::uuid",
            &[
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&verified.sha256, Type::TEXT),
                (&bytes, Type::INT8),
                (&uuid_text(object), Type::TEXT),
            ],
        )
        .await
        .map(|_| ())
        .map_err(|_| UploadError::Unconfirmed)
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
           WHERE id = $2 AND role = 'admin' AND deleting_at IS NULL)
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
    let track = stage_before_owner_fence(tx, &occurrence, &receipt, Some(duration))
        .await
        .map_err(|error| match error {
            PublicationError::Refused => Refused,
            PublicationError::Indeterminate => Unconfirmed,
        })?;
    admit_requesters(tx, policy, owner, (&track, ticket)).await;
    attach_reference(tx, &track, retain_until).await?;
    fence_owner(tx, owner).await
}

/// The writer fence (ADR 0002), taken after the inserts: the cron runs far from
/// the database, and this account's play starts wait while the lock is held.
async fn fence_owner(tx: &Transaction<'_>, owner: &str) -> Result<(), UploadError> {
    tx.query_typed_opt(
        "SELECT id FROM public.users
         WHERE id = $1 AND role = 'admin' AND deleting_at IS NULL FOR SHARE",
        &[(&owner, Type::TEXT)],
    )
    .await
    .map_err(|_| UploadError::Unconfirmed)?
    .map(|_| ())
    .ok_or(UploadError::Refused)
}

async fn attach_reference(
    tx: &mut Transaction<'_>,
    track: &str,
    retain_until: i64,
) -> Result<(), UploadError> {
    let attached: bool = tx
        .query_typed_one(
            include_str!("../handlers/private_trial/reference.sql"),
            &[(&track, Type::TEXT), (&retain_until, Type::INT8)],
        )
        .await
        .map_err(|_| UploadError::Unconfirmed)?
        .try_get(0)
        .map_err(|_| UploadError::Unconfirmed)?;
    attached.then_some(()).ok_or(UploadError::Refused)
}
