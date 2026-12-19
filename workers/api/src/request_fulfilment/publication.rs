use std::collections::BTreeMap;

use nntune_core::s3_locator::{S3Binding, S3Locator};
use nntune_ingest::{
    multipart::readback_inventory::VerifiedCompletedReadback, track_writers::TrackRow,
};
use tokio_postgres::{types::Type, Client, Transaction};

use super::import::Decoded;
use super::import_store::{decoded_at, Scope};
use super::settle::plays_listing;
use super::{Entry, Mirror, Playing, Released, Target, TargetKind, VerifiedFile};
use crate::{
    ingest_session_caller::{PreparedUpload, UploadError},
    storage_digest_read::uuid_text,
};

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

/// Recheck the whole edition inside the visibility transaction. A ticket can
/// predate the current job. Verify its actual track and object against every
/// active original, then read the separate mirror as late as possible.
pub(crate) async fn verify_release(
    tx: &Transaction<'_>,
    scope: Scope<'_>,
    mirror: &impl Mirror,
    release: &str,
    tickets: &[&str],
) -> Result<bool, ()> {
    let Some(held) = positions(tx, scope, release, tickets).await? else {
        return Ok(false);
    };
    let target = Target {
        kind: TargetKind::Release,
        mbid: release.to_owned(),
    };
    let Some(listed) = mirror.tracklist(&target).await.map_err(drop)? else {
        return Ok(false);
    };
    Ok(plays_listing(release, &listed, held))
}

/// Where these entries stand on `release`, from the catalogue alone. Only a
/// release that passed [`verify_release`] makes a held ticket visible or
/// publishes a staged import.
pub(crate) async fn released(
    tx: &Transaction<'_>,
    scope: Scope<'_>,
    release: &str,
    entries: &[Entry],
) -> Result<Released, ()> {
    let tickets: Vec<&str> = entries.iter().map(|e| e.ticket.as_str()).collect();
    if let Some(whole) = positions(tx, scope, release, &tickets).await? {
        return Ok(Released::Whole(whole.into_values().collect()));
    }
    let imports: Vec<&str> = (entries.iter())
        .filter_map(|e| Some(e.staged.as_ref()?.import.as_str()))
        .collect();
    let held = tx
        .query_typed_one(
            "SELECT EXISTS (SELECT FROM public.catalogue_s3_sources
                 WHERE source_job_id = ANY($1::text[]) AND accepted_seq < 0)
              OR EXISTS (SELECT FROM public.storage_validated_digest_references r
                 WHERE (r.environment_id, r.library_id) = ($3::text::uuid, $4::text::uuid)
                   AND r.reference_id IN (SELECT overlay(i::text PLACING '8' FROM 15 FOR 1)::uuid
                                          FROM unnest($2::text[]::uuid[]) i))",
            &[
                (&tickets, Type::TEXT_ARRAY),
                (&imports, Type::TEXT_ARRAY),
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
            ],
        )
        .await
        .map_err(drop)?;
    Ok(match held.try_get(0).map_err(drop)? {
        true => Released::Held,
        false => Released::Unproven,
    })
}

/// The recording each ticket's released track plays on `release`, by
/// position, when every ticket is released, plays the active original
/// approved at its own position and no position repeats.
async fn positions(
    tx: &Transaction<'_>,
    scope: Scope<'_>,
    release: &str,
    tickets: &[&str],
) -> Result<Option<BTreeMap<(u32, u32), String>>, ()> {
    let rows = tx
        .query_typed(
            &format!(
                "SELECT t.medium_no::integer, t.track_no::integer, t.mbid::text {PUBLISHED}
            AND j.id = ANY($4::text[]) AND t.release_id = $5::text::uuid AND s.accepted_seq > 0
            AND (SELECT bool_and(i.recording_id IS NOT NULL AND i.recording_id = t.mbid
                    AND (i.decoded_sha256, i.sample_rate, i.bits_per_sample, i.channel_count,
                         i.channel_mask, i.sample_count) =
                        (d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count,
                         d.channel_mask, d.sample_count))
                 FROM public.request_fulfilment_references i
                 JOIN public.request_fulfilment_decoded d ON d.object_id = w.object_id
                 WHERE d.retired_at IS NULL
                   AND (i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no) =
                       (w.environment_id, w.library_id, t.release_id, t.medium_no, t.track_no))
            FOR SHARE OF t, s"
            ),
            &[
                (&scope.owner, Type::TEXT),
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
                (&tickets, Type::TEXT_ARRAY),
                (&release, Type::TEXT),
            ],
        )
        .await
        .map_err(drop)?;
    if rows.is_empty() || rows.len() != tickets.len() {
        return Ok(None);
    }
    let mut held = BTreeMap::new();
    for row in &rows {
        let number = |i| u32::try_from(row.try_get::<_, i32>(i).map_err(drop)?).map_err(drop);
        let at = (number(0)?, number(1)?);
        if held
            .insert(at, row.try_get::<_, String>(2).map_err(drop)?)
            .is_some()
        {
            return Ok(None);
        }
    }
    Ok(Some(held))
}

/// The releases where a released track of the owner's plays one of
/// `targets`, a release or a recording, newest publication first and at most
/// `limit`, each with every released track of the owner's there when they
/// all hold [`positions`]. A release where any does not is left out.
pub(crate) async fn playing(
    tx: &Transaction<'_>,
    scope: Scope<'_>,
    targets: &[Target],
    limit: usize,
) -> Result<Vec<Playing>, ()> {
    let mbids: Vec<String> = (targets.iter())
        .map(|t| t.mbid.to_ascii_lowercase())
        .filter(|mbid| crate::meter_sink::is_uuid_shaped(mbid))
        .collect();
    if mbids.is_empty() {
        return Ok(Vec::new());
    }
    let limit = i64::try_from(limit).map_err(drop)?;
    let rows = tx
        .query_typed(
            &format!(
                "SELECT t.release_id::text, array_agg(DISTINCT j.id) {PUBLISHED}
               AND s.accepted_seq > 0 AND t.release_id IN (SELECT t.release_id {PUBLISHED}
                 AND s.accepted_seq > 0 AND (t.release_id = ANY($4::text[]::uuid[])
                   OR t.mbid = ANY($4::text[]::uuid[])))
             GROUP BY t.release_id ORDER BY max(s.accepted_seq) DESC, t.release_id LIMIT $5"
            ),
            &[
                (&scope.owner, Type::TEXT),
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
                (&mbids, Type::TEXT_ARRAY),
                (&limit, Type::INT8),
            ],
        )
        .await
        .map_err(drop)?;
    let mut playing = Vec::new();
    for row in rows {
        let release: String = row.try_get(0).map_err(drop)?;
        let tickets: Vec<String> = row.try_get(1).map_err(drop)?;
        let tickets: Vec<&str> = tickets.iter().map(String::as_str).collect();
        if let Some(positions) = positions(tx, scope, &release, &tickets).await? {
            playing.push(Playing { release, positions });
        }
    }
    Ok(playing)
}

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

/// The exact audio a ticket's track plays, whoever published it, read through
/// the shared catalogue's decoded view.
pub(crate) async fn audio(
    writer: &Client,
    ticket: &str,
    owner: &str,
    environment: [u8; 16],
    library: [u8; 16],
) -> Result<Option<Decoded>, UploadError> {
    let (environment, library) = (uuid_text(environment), uuid_text(library));
    let row = writer
        .query_typed_opt(
            &format!(
                "SELECT d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count,
                        d.channel_mask, d.sample_count
                 FROM public.request_fulfilment_decoded d
                 WHERE d.retired_at IS NULL
                   AND d.object_id = (SELECT w.object_id {PUBLISHED} AND j.id = $4 LIMIT 1)"
            ),
            &[
                (&owner, Type::TEXT),
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&ticket, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| UploadError::Unconfirmed)?;
    row.map(|row| decoded_at(&row, 0).ok_or(UploadError::Unconfirmed))
        .transpose()
}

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

/// Whether a track of another recording holds this position. Nothing frees
/// it, so no file of this recording can publish there.
pub(crate) async fn taken(writer: &Client, track: TrackRow<'_>) -> Result<bool, UploadError> {
    let row = writer
        .query_typed_one(
            "SELECT EXISTS (SELECT FROM public.tracks t
               WHERE (t.release_id, t.medium_no, t.track_no) = ($1::text::uuid, $2, $3)
                 AND t.mbid IS DISTINCT FROM $4::text::uuid)",
            &[
                (&track.release_id, Type::TEXT),
                (&track.medium_no, Type::INT4),
                (&track.track_no, Type::INT4),
                (&track.mbid, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| UploadError::Unconfirmed)?;
    row.try_get(0).map_err(|_| UploadError::Unconfirmed)
}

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

/// Records where a completed upload's object is stored, in the completion
/// transaction. Publication is the import's, once the upload has committed.
pub(crate) async fn locate(
    tx: &mut Transaction<'_>,
    prepared: &PreparedUpload<'_>,
    verified: &VerifiedCompletedReadback<'_, '_>,
) -> Result<(), UploadError> {
    use UploadError::{Refused, Unconfirmed};
    let inventory = verified.inventory();
    let pin = inventory.media();
    let version = pin.version.ok_or(Refused)?;
    let root = prepared.context.identities[0];
    let object = prepared.intent.identities[2];
    let locator = S3Locator::new(
        inventory.bucket().into(),
        pin.object_key.into(),
        S3Binding::from_pin(inventory.bucket(), version.into()),
    )
    .map_err(|_| Refused)?;
    tx.execute_typed(
        "INSERT INTO public.storage_s3_locator_intents (object_id, root_version_id, s3_bucket, s3_key, s3_version_id)
         VALUES ($1::text::uuid, $2::text::uuid, $3, $4, $5)",
        &[
            (&uuid_text(object), Type::TEXT),
            (&uuid_text(root), Type::TEXT),
            (&locator.bucket(), Type::TEXT),
            (&locator.key(), Type::TEXT),
            (&version, Type::TEXT),
        ],
    )
    .await
    .map(drop)
    .map_err(|_| Unconfirmed)
}
