//! The owner's released tracks as the catalogue holds them, and which
//! releases play a held job's target.

use tokio_postgres::{types::Type, Transaction};

use super::Target;
use crate::meter_sink::is_uuid_shaped;

/// The owner's (`$1`) tracks published in environment `$2` and library `$3`:
/// each from a finished ingest job, stored as a live validated object. A past
/// `retain_until` is no fault: it only frees an unreferenced object to delete.
pub(crate) const PUBLISHED_TRACKS: &str = "FROM public.ingest_jobs j
     JOIN public.catalogue_s3_sources s ON s.source_job_id = j.id
     JOIN public.tracks t ON t.id = s.track_id
     JOIN public.storage_validated_digest_winners w USING (object_id)
     JOIN public.storage_validated_digest_references r
       ON (r.environment_id, r.library_id, r.reference_id, r.object_id) =
          (w.environment_id, w.library_id, s.track_id, w.object_id)
     WHERE j.user_id = $1 AND j.status = 'done'
       AND (w.environment_id, w.library_id) = ($2::text::uuid, $3::text::uuid)
       AND NOT w.quarantined AND w.deleting_at IS NULL AND w.delete_until <= clock_timestamp()";

/// For each target, a release or a recording on one, the releases where a
/// released track of the owner's plays it, in id order after the release
/// given with it, at most `limit` each.
pub(crate) async fn playing(
    tx: &Transaction<'_>,
    (owner, environment, library): (&str, &str, &str),
    wanted: &[(Target, Option<String>)],
    limit: usize,
) -> Result<Vec<Vec<String>>, ()> {
    let uuid = |id: &str| is_uuid_shaped(id).then(|| id.to_ascii_lowercase());
    let targets: Vec<_> = wanted.iter().map(|(t, _)| uuid(&t.mbid)).collect();
    let after: Vec<_> = (wanted.iter())
        .map(|(_, after)| after.as_deref().and_then(uuid))
        .collect();
    let limit = i64::try_from(limit).map_err(drop)?;
    let rows = tx
        .query_typed(
            &format!(
                "SELECT want.n, p.release_id::text
                 FROM unnest($4::text[]::uuid[], $5::text[]::uuid[])
                   WITH ORDINALITY AS want (target, after, n)
                 CROSS JOIN LATERAL (SELECT DISTINCT t.release_id {PUBLISHED_TRACKS}
                     AND s.accepted_seq > 0
                     AND (t.release_id = want.target OR t.mbid = want.target)
                     AND t.release_id > coalesce(want.after, '00000000-0000-0000-0000-000000000000')
                   ORDER BY t.release_id LIMIT $6) p
                 ORDER BY want.n, p.release_id"
            ),
            &[
                (&owner, Type::TEXT),
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&targets, Type::TEXT_ARRAY),
                (&after, Type::TEXT_ARRAY),
                (&limit, Type::INT8),
            ],
        )
        .await
        .map_err(drop)?;
    let mut releases = vec![Vec::new(); wanted.len()];
    for row in rows {
        let n: i64 = row.try_get(0).map_err(drop)?;
        let at = usize::try_from(n - 1).map_err(drop)?;
        releases
            .get_mut(at)
            .ok_or(())?
            .push(row.try_get(1).map_err(drop)?);
    }
    Ok(releases)
}

/// The jobs whose released tracks of the owner's are on `release`.
pub(crate) async fn tickets(
    tx: &Transaction<'_>,
    (owner, environment, library): (&str, &str, &str),
    release: &str,
) -> Result<Vec<String>, ()> {
    let row = tx
        .query_typed_one(
            &format!(
                "SELECT coalesce(array_agg(DISTINCT j.id), '{{}}') {PUBLISHED_TRACKS}
                   AND s.accepted_seq > 0 AND t.release_id = $4::text::uuid"
            ),
            &[
                (&owner, Type::TEXT),
                (&environment, Type::TEXT),
                (&library, Type::TEXT),
                (&release, Type::TEXT),
            ],
        )
        .await
        .map_err(drop)?;
    row.try_get(0).map_err(drop)
}
