//! Commit the import and covers before upload so completion can identify the audio.
//! Stage it, out of every position, under a finite authorization; publish it
//! only inside the READ COMMITTED transaction that confirms its whole release.
//! Link covers only after playback is available. A NULL result never confirms either step.

use nntune_core::flac_import::SourceMetadata;
use serde_json::{json, Value};
use tokio_postgres::{
    error::SqlState,
    types::{ToSql, Type},
    Client, Error, GenericClient, IsolationLevel, Row, Transaction,
};

use super::import::{Cover, Decoded};
use super::placement::{At, Reference};
use super::pull::hex;
use super::stored_import::Imported;
use super::VerifiedFile;
use crate::ingest_session_caller::UploadError::{self, Refused, Unconfirmed};
use crate::postgres::PgQuery;

/// The versioned acoustic fingerprint an import records as evidence. It never
/// chooses what is shared or where a file is placed.
pub struct Fingerprint {
    pub version: String,
    pub bytes: Vec<u8>,
}

/// Transactions that lost a race (40001) are retried this many times in all.
const ATTEMPTS: usize = 3;

/// The edition position a placement proved, and the track row it names.
pub(crate) struct Position<'a> {
    pub release: &'a str,
    pub medium: i32,
    pub track: i32,
    pub recording: &'a str,
    pub title: &'a str,
}

/// Where one import is stored: the signed-in principal and its library.
#[derive(Clone, Copy)]
pub(crate) struct Scope<'a> {
    pub owner: &'a str,
    pub environment: &'a str,
    pub library: &'a str,
}

enum Failure {
    Raced,
    Refused,
    Unconfirmed,
}

fn failure(error: tokio_postgres::Error) -> Failure {
    match error.code() {
        Some(&SqlState::T_R_SERIALIZATION_FAILURE | &SqlState::T_R_DEADLOCK_DETECTED) => {
            Failure::Raced
        }
        Some(&SqlState::CHECK_VIOLATION | &SqlState::INSUFFICIENT_PRIVILEGE) => Failure::Refused,
        // Evidence that disagrees with what this import already recorded.
        Some(&SqlState::UNIQUE_VIOLATION) => Failure::Refused,
        _ => Failure::Unconfirmed,
    }
}

async fn begin(writer: &mut Client) -> Result<Transaction<'_>, UploadError> {
    let tx = writer
        .build_transaction()
        .isolation_level(IsolationLevel::ReadCommitted)
        .start()
        .await
        .map_err(|_| Unconfirmed)?;
    tx.batch_execute("SET LOCAL transaction_timeout = '10s'")
        .await
        .map_err(|_| Unconfirmed)?;
    Ok(tx)
}

/// Runs `step` in a fresh READ COMMITTED transaction, again after a lost race.
async fn retried<T>(
    writer: &mut Client,
    step: impl AsyncFn(&Transaction<'_>) -> Result<Option<T>, Failure>,
) -> Result<Option<T>, UploadError> {
    for _ in 0..ATTEMPTS {
        let tx = begin(writer).await?;
        match step(&tx).await {
            Ok(Some(done)) => {
                tx.commit().await.map_err(|_| Unconfirmed)?;
                return Ok(Some(done));
            }
            Ok(None) => {
                tx.rollback().await.map_err(|_| Unconfirmed)?;
                return Ok(None);
            }
            Err(Failure::Raced) => tx.rollback().await.map_err(|_| Unconfirmed)?,
            Err(Failure::Refused) => return Err(Refused),
            Err(Failure::Unconfirmed) => return Err(Unconfirmed),
        }
    }
    Err(Unconfirmed)
}

type Param<'a> = (&'a (dyn ToSql + Sync), Type);

const RECORD: &str = "public.flac_import_record(text, uuid, uuid, uuid, text, uuid, integer, integer,
    uuid, bytea, bigint, jsonb, jsonb, bytea, text, bytea, bigint, bytea, integer, smallint, smallint,
    integer, bigint, text, bytea)";

/// Whether the API login may look up and record pinned originals.
pub(crate) async fn intake_ready(app: &impl PgQuery) -> Result<bool, UploadError> {
    let query = async |sql: &str, params: &[Param<'_>]| app.query_typed_one(sql, params).await;
    ready(&["public.flac_imports"], &[RECORD], query).await
}

/// Whether the writer may deliver new imports, through the shared catalogue's
/// two views and four entry points and never the import tables.
pub(crate) async fn delivery_ready(writer: &Client) -> Result<bool, UploadError> {
    let read = [
        "public.request_fulfilment_references",
        "public.request_fulfilment_decoded",
    ];
    let execute = [
        RECORD,
        "public.flac_import_record_picture(text, uuid, smallint, bytea, bigint)",
        "public.flac_import_publish(text, uuid, uuid, timestamptz)",
        "public.flac_import_link_artwork(text, uuid, smallint, timestamptz)",
    ];
    let query = async |sql: &str, params: &[Param<'_>]| writer.query_typed_one(sql, params).await;
    ready(&read, &execute, query).await
}

/// Whether `query`'s login may read every relation in `read` and execute every
/// function in `execute`. One not there yet counts as not held, so a rollout
/// gap reads as not ready rather than as a refusal.
async fn ready(
    read: &[&str],
    execute: &[&str],
    query: impl AsyncFnOnce(&str, &[Param<'_>]) -> Result<Row, Error>,
) -> Result<bool, UploadError> {
    let row = query(
        "SELECT coalesce(bool_and(coalesce(held, false)), false) FROM (
             SELECT has_table_privilege(to_regclass(r), 'SELECT')
               AND (r <> 'public.request_fulfilment_references' OR EXISTS (
                   SELECT FROM pg_catalog.pg_attribute
                   WHERE attrelid = to_regclass(r) AND attname = 'recording_id' AND NOT attisdropped))
             FROM unnest($1::text[]) r
             UNION ALL
             SELECT has_function_privilege(to_regprocedure(f), 'EXECUTE') FROM unnest($2::text[]) f
         ) AS needed (held)",
        &[(&read, Type::TEXT_ARRAY), (&execute, Type::TEXT_ARRAY)],
    )
    .await
    .map_err(|_| Unconfirmed)?;
    row.try_get(0).map_err(|_| Unconfirmed)
}

/// Calls `flac_import_record` for one import through `query`, and refuses an
/// import the entry point did not verify.
#[allow(clippy::too_many_arguments)]
async fn record_import(
    query: impl AsyncFnOnce(&str, &[Param<'_>]) -> Result<Row, Error>,
    scope: Scope<'_>,
    import_id: &str,
    job: &str,
    at: &Position<'_>,
    imported: &Imported,
    metadata: &Value,
    fingerprint: &Fingerprint,
) -> Result<(), UploadError> {
    let (import, stored) = (&imported.import, &imported.stored);
    let audio = &import.audio;
    let source = source_evidence(&import.source).to_string();
    let metadata = metadata.to_string();
    let md5 = declared_md5(&import.source);
    let size = |n: u64| i64::try_from(n).map_err(|_| Refused);
    let received_bytes = size(import.received.bytes)?;
    let (stored_bytes, samples) = (size(stored.bytes)?, size(audio.samples())?);
    let mask = i32::try_from(audio.channel_mask()).map_err(|_| Refused)?;
    let rate = i32::try_from(audio.sample_rate()).map_err(|_| Refused)?;
    let (bits, channels) = (
        i16::from(audio.bits_per_sample()),
        i16::from(audio.channels()),
    );
    let decoded = audio.decoded_sha256();
    let params: [Param<'_>; 25] = [
        (&scope.owner, Type::TEXT),
        (&scope.environment, Type::TEXT),
        (&scope.library, Type::TEXT),
        (&import_id, Type::TEXT),
        (&job, Type::TEXT),
        (&at.release, Type::TEXT),
        (&at.medium, Type::INT4),
        (&at.track, Type::INT4),
        (&at.recording, Type::TEXT),
        (&import.received.sha256.as_slice(), Type::BYTEA),
        (&received_bytes, Type::INT8),
        (&source, Type::TEXT),
        (&metadata, Type::TEXT),
        (&md5, Type::BYTEA),
        (&None::<&str>, Type::TEXT),
        (&stored.sha256.as_slice(), Type::BYTEA),
        (&stored_bytes, Type::INT8),
        (&decoded.as_slice(), Type::BYTEA),
        (&rate, Type::INT4),
        (&bits, Type::INT2),
        (&channels, Type::INT2),
        (&mask, Type::INT4),
        (&samples, Type::INT8),
        (&fingerprint.version, Type::TEXT),
        (&fingerprint.bytes, Type::BYTEA),
    ];
    let verified: bool = query(
        "SELECT public.flac_import_record($1, $2::text::uuid, $3::text::uuid, $4::text::uuid, $5,
             $6::text::uuid, $7, $8, $9::text::uuid, $10, $11, $12::text::jsonb, $13::text::jsonb,
             $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24, $25)",
        &params,
    )
    .await
    .map_err(refused_or_unconfirmed)?
    .try_get(0)
    .map_err(|_| Unconfirmed)?;
    verified.then_some(()).ok_or(Refused)
}

/// Records the import and every cover it carries, committed before uploads.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn record(
    writer: &mut Client,
    scope: Scope<'_>,
    import_id: &str,
    job: &str,
    at: &Position<'_>,
    imported: &Imported,
    metadata: &Value,
    fingerprint: &Fingerprint,
    covers: &[Cover<'_>],
) -> Result<(), UploadError> {
    let tx = begin(writer).await?;
    let query = async |sql: &str, params: &[Param<'_>]| tx.query_typed_one(sql, params).await;
    let recorded = record_import(
        query,
        scope,
        import_id,
        job,
        at,
        imported,
        metadata,
        fingerprint,
    );
    recorded.await?;
    for cover in covers {
        let image_bytes = i64::try_from(cover.bytes().len()).map_err(|_| Refused)?;
        tx.execute_typed(
            "SELECT public.flac_import_record_picture($1, $2::text::uuid, $3, $4, $5)",
            &[
                (&scope.owner, Type::TEXT),
                (&import_id, Type::TEXT),
                (&i16::from(cover.picture_type()), Type::INT2),
                (&cover.sha256().as_slice(), Type::BYTEA),
                (&image_bytes, Type::INT8),
            ],
        )
        .await
        .map_err(refused_or_unconfirmed)?;
    }
    tx.commit().await.map_err(|_| Unconfirmed)
}

fn refused_or_unconfirmed(error: tokio_postgres::Error) -> UploadError {
    match failure(error) {
        Failure::Refused => Refused,
        Failure::Raced | Failure::Unconfirmed => Unconfirmed,
    }
}

/// Stages the import: its stored audio is kept by a reference of its own and
/// no track or position is touched. `None` means no object holds its audio
/// yet: upload its stored FLAC under its job and stage again.
pub(crate) async fn stage(
    writer: &mut Client,
    owner: &str,
    import_id: &str,
    authorized_until: i64,
) -> Result<Option<String>, UploadError> {
    retried(writer, async |tx| {
        tx.query_typed_one(
            "SELECT public.flac_import_publish($1, $2::text::uuid, NULL,
                 to_timestamp($3::bigint::double precision))::text",
            &[
                (&owner, Type::TEXT),
                (&import_id, Type::TEXT),
                (&authorized_until, Type::INT8),
            ],
        )
        .await
        .map_err(failure)?
        .try_get(0)
        .map_err(|_| Failure::Unconfirmed)
    })
    .await
}

/// The exact audio a staged import keeps, read through its staged reference:
/// the import's id marked UUID version 8. `None` once it is not staged.
pub(crate) async fn staged_audio(
    writer: &impl GenericClient,
    scope: Scope<'_>,
    import_id: &str,
) -> Result<Option<Decoded>, UploadError> {
    let row = writer
        .query_typed_opt(
            "SELECT d.decoded_sha256, d.sample_rate, d.bits_per_sample, d.channel_count,
                    d.channel_mask, d.sample_count
             FROM public.storage_validated_digest_references r
             JOIN public.request_fulfilment_decoded d ON d.object_id = r.object_id
             WHERE (r.environment_id, r.library_id, r.reference_id)
                 = ($1::text::uuid, $2::text::uuid,
                    overlay($3::uuid::text PLACING '8' FROM 15 FOR 1)::uuid)
               AND d.retired_at IS NULL",
            &[
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
                (&import_id, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    row.map(|row| decoded_at(&row, 0).ok_or(Unconfirmed))
        .transpose()
}

/// Publishes a staged import at its position under `ticket`, inside the
/// transaction that confirms its whole release. Publishing replaces its
/// staged reference. Returns the track, or `None` when the ticket already
/// published. Refused when the position takes other audio or recording.
pub(crate) async fn promote(
    tx: &Transaction<'_>,
    scope: Scope<'_>,
    (ticket, import_id): (&str, &str),
    at: &Position<'_>,
    duration_ms: Option<i32>,
    authorized_until: i64,
) -> Result<Option<String>, UploadError> {
    let error = refused_or_unconfirmed;
    // A release of this ticket that commits while this one waits on the
    // insert leaves its job behind, which the next statement sees.
    let job = tx
        .query_typed_opt(
            "WITH owner AS MATERIALIZED (SELECT id FROM public.users
               WHERE id = $2 AND role = 'admin' AND deleting_at IS NULL)
             INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, status)
             SELECT $1, id, $1, 'done' FROM owner
             ON CONFLICT DO NOTHING RETURNING accepted_seq",
            &[(&ticket, Type::TEXT), (&scope.owner, Type::TEXT)],
        )
        .await
        .map_err(error)?;
    let Some(job) = job else {
        let known = tx
            .query_typed_one(
                "SELECT EXISTS (SELECT FROM public.ingest_jobs WHERE id = $1)",
                &[(&ticket, Type::TEXT)],
            )
            .await
            .map_err(error)?;
        return match known.try_get(0).map_err(|_| Unconfirmed)? {
            true => Ok(None),
            false => Err(Refused),
        };
    };
    let seq: i64 = job.try_get(0).map_err(|_| Unconfirmed)?;
    let position: [(&(dyn ToSql + Sync), Type); 3] = [
        (&at.release, Type::TEXT),
        (&at.medium, Type::INT4),
        (&at.track, Type::INT4),
    ];
    tx.execute_typed(
        "INSERT INTO public.tracks (release_id, medium_no, track_no, mbid, duration_ms, title)
         VALUES ($1::text::uuid, $2, $3, $4::text::uuid, $5, $6)
         ON CONFLICT (release_id, medium_no, track_no) DO NOTHING",
        &[
            position[0].clone(),
            position[1].clone(),
            position[2].clone(),
            (&at.recording, Type::TEXT),
            (&duration_ms, Type::INT4),
            (&at.title, Type::TEXT),
        ],
    )
    .await
    .map_err(error)?;
    let track: String = tx
        .query_typed_one(
            "SELECT id::text FROM public.tracks
             WHERE (release_id, medium_no, track_no) = ($1::text::uuid, $2, $3)
             FOR NO KEY UPDATE",
            &position,
        )
        .await
        .map_err(error)?
        .try_get(0)
        .map_err(|_| Unconfirmed)?;
    let object: Option<String> = tx
        .query_typed_one(
            "SELECT public.flac_import_publish($1, $2::text::uuid, $3::text::uuid,
                 to_timestamp($4::bigint::double precision))::text",
            &[
                (&scope.owner, Type::TEXT),
                (&import_id, Type::TEXT),
                (&track, Type::TEXT),
                (&authorized_until, Type::INT8),
            ],
        )
        .await
        .map_err(error)?
        .try_get(0)
        .map_err(|_| Unconfirmed)?;
    // Its staged audio no longer exists.
    let object = object.ok_or(Refused)?;
    tx.query_typed_opt(
        "INSERT INTO public.catalogue_s3_sources AS current (track_id, source_job_id, accepted_seq, object_id)
         VALUES ($1::text::uuid, $2, $3, $4::text::uuid)
         ON CONFLICT (track_id) DO UPDATE
             SET source_job_id = EXCLUDED.source_job_id,
                 accepted_seq = EXCLUDED.accepted_seq,
                 object_id = EXCLUDED.object_id
         WHERE current.accepted_seq < 0 AND EXISTS (
             SELECT FROM public.storage_validated_digest_winners prior
             WHERE prior.object_id = current.object_id
               AND (prior.environment_id, prior.library_id) = ($5::text::uuid, $6::text::uuid))
         RETURNING 1",
        &[
            (&track, Type::TEXT),
            (&ticket, Type::TEXT),
            (&seq, Type::INT8),
            (&object, Type::TEXT),
            (&scope.environment, Type::TEXT),
            (&scope.library, Type::TEXT),
        ],
    )
    .await
    .map_err(error)?
    .ok_or(Refused)?;
    Ok(Some(track))
}

/// Links one of the import's covers to its release. `None` means the release
/// already shows another image for that picture, which stays.
pub(crate) async fn link_cover(
    writer: &mut Client,
    scope: Scope<'_>,
    import_id: &str,
    picture_type: u8,
    authorized_until: i64,
) -> Result<Option<String>, UploadError> {
    retried(writer, async |tx| {
        tx.query_typed_one(
            "SELECT public.flac_import_link_artwork($1, $2::text::uuid, $3,
                 to_timestamp($4::bigint::double precision))::text",
            &[
                (&scope.owner, Type::TEXT),
                (&import_id, Type::TEXT),
                (&i16::from(picture_type), Type::INT2),
                (&authorized_until, Type::INT8),
            ],
        )
        .await
        .map_err(failure)?
        .try_get(0)
        .map_err(|_| Failure::Unconfirmed)
    })
    .await
}

/// Removes the staged reference of every import recorded under these
/// tickets, on the API login, which may unlink new imports. Only a staged
/// reference is named, never an import's own id, so no track or artwork is
/// reachable; a promoted import's is gone already. Returns how many it removed.
pub(crate) async fn unstage(
    app: &impl PgQuery,
    scope: Scope<'_>,
    tickets: &[String],
) -> Result<i64, UploadError> {
    let row = app
        .query_typed_one(
            "SELECT count(*) FILTER (WHERE public.flac_import_unlink($1, $2::text::uuid, $3::text::uuid,
                 overlay(i.import_id::text PLACING '8' FROM 15 FOR 1)::uuid))
             FROM public.flac_imports i
             WHERE (i.environment_id, i.library_id) = ($2::text::uuid, $3::text::uuid)
               AND i.metadata ->> 'ticket' = ANY($4::text[])",
            &[
                (&scope.owner, Type::TEXT),
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
                (&tickets, Type::TEXT_ARRAY),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    row.try_get(0).map_err(|_| Unconfirmed)
}

/// An import recorded for a position of a release: its ticket, id, position
/// and the picture types it recorded. Recorded is not staged:
/// [`staged_audio`] says what it still keeps.
pub(crate) struct ReleaseImport {
    pub ticket: String,
    pub import: String,
    pub at: At,
    pub covers: Vec<u8>,
}

/// Every import recorded for `release`, from any delivery, newest first,
/// read on the API login.
pub(crate) async fn uploaded(
    app: &impl PgQuery,
    scope: Scope<'_>,
    release: &str,
) -> Result<Vec<ReleaseImport>, UploadError> {
    let rows = app
        .query_typed(
            "SELECT i.metadata ->> 'ticket', i.import_id::text, i.medium_no, i.track_no,
                    array(SELECT p.picture_type FROM public.flac_import_pictures p
                          WHERE p.import_id = i.import_id ORDER BY 1)
             FROM public.flac_imports i
             WHERE (i.environment_id, i.library_id, i.release_id)
                 = ($1::text::uuid, $2::text::uuid, $3::text::uuid)
               AND i.rejected_reason IS NULL AND i.metadata ? 'ticket'
             ORDER BY i.captured_at DESC, i.import_id",
            &[
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
                (&release, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    let recorded = |row: &Row| {
        let number = |i| u32::try_from(row.try_get::<_, i32>(i).ok()?).ok();
        let covers: Vec<i16> = row.try_get(4).ok()?;
        Some(ReleaseImport {
            ticket: row.try_get(0).ok()?,
            import: row.try_get(1).ok()?,
            at: (number(2)?, number(3)?),
            covers: covers
                .into_iter()
                .map(u8::try_from)
                .collect::<Result<_, _>>()
                .ok()?,
        })
    };
    rows.iter()
        .map(recorded)
        .collect::<Option<_>>()
        .ok_or(Unconfirmed)
}

/// Whether a live object in the library holds exactly these bytes, or an
/// upload has reserved them, so uploading them now could only be refused.
pub(crate) async fn held(
    writer: &Client,
    scope: Scope<'_>,
    sha256: &[u8; 32],
    bytes: u64,
) -> Result<bool, UploadError> {
    let bytes = i64::try_from(bytes).map_err(|_| Refused)?;
    writer
        .query_typed_opt(
            "SELECT 1 FROM public.storage_validated_digest_winners
             WHERE (environment_id, library_id, plaintext_sha256, plaintext_bytes)
                 = ($1::text::uuid, $2::text::uuid, $3, $4)
               AND deleting_at IS NULL
             UNION ALL
             SELECT 1 FROM public.storage_digest_reservations
             WHERE (environment_id, library_id, plaintext_sha256, plaintext_bytes)
                 = ($1::text::uuid, $2::text::uuid, $3, $4)
               AND expires_at > clock_timestamp()
             LIMIT 1",
            &[
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
                (&sha256.as_slice(), Type::BYTEA),
                (&bytes, Type::INT8),
            ],
        )
        .await
        .map(|row| row.is_some())
        .map_err(|_| Unconfirmed)
}

/// Records an original obtained independently of the source as the reference
/// audio at its position, never published, on the API login: the writer may
/// never record reference audio. Only [`super::reference`] calls it.
pub(crate) async fn record_reference(
    app: &impl PgQuery,
    scope: Scope<'_>,
    import_id: &str,
    at: &Position<'_>,
    imported: &Imported,
    provenance: &Value,
    fingerprint: &Fingerprint,
) -> Result<(), UploadError> {
    let metadata = json!({ "reference": provenance });
    let job = format!("reference-{import_id}");
    let query = async |sql: &str, params: &[Param<'_>]| app.query_typed_one(sql, params).await;
    record_import(
        query,
        scope,
        import_id,
        &job,
        at,
        imported,
        &metadata,
        fingerprint,
    )
    .await
}

/// Holds the reference writes at a position, its scope's release, medium and
/// track, to `tx` until it ends. Waits at most five seconds for another.
pub(crate) async fn lock_position(
    tx: &impl PgQuery,
    scope: Scope<'_>,
    at: &Position<'_>,
) -> Result<(), UploadError> {
    tx.query_typed(
        "SELECT pg_advisory_xact_lock(hashtextextended(
             concat_ws(':', 'nntune.reference', $1::text, $2::text, $3::text, $4::int4, $5::int4), 0))
         FROM (SELECT set_config('lock_timeout', '5s', true)) AS bounded",
        &[
            (&scope.environment, Type::TEXT),
            (&scope.library, Type::TEXT),
            (&at.release, Type::TEXT),
            (&at.medium, Type::INT4),
            (&at.track, Type::INT4),
        ],
    )
    .await
    .map(drop)
    .map_err(|_| Unconfirmed)
}

/// A reference `i` that no reference recorded later at its position withdraws.
/// A withdrawn reference stays recorded and stops counting.
macro_rules! live {
    () => {
        "NOT EXISTS (SELECT FROM public.flac_imports w
             WHERE (w.environment_id, w.library_id, w.release_id, w.medium_no, w.track_no)
                 = (i.environment_id, i.library_id, i.release_id, i.medium_no, i.track_no)
               AND w.rejected_reason IS NULL
               AND w.metadata -> 'reference' -> 'withdraws' ? i.import_id::text)"
    };
}

/// Whether a reference is recorded at a release's (disc, track), read on the
/// API login. A replay requires the same pin and unanimous recording and audio.
pub(crate) async fn reference_at(
    app: &impl PgQuery,
    scope: Scope<'_>,
    (release, disc, track): (&str, u32, u32),
    recording: &str,
    received: &VerifiedFile,
) -> Result<Option<bool>, UploadError> {
    let (disc, track) = (i64::from(disc), i64::from(track));
    let bytes = i64::try_from(received.bytes).map_err(|_| Refused)?;
    let row = app
        .query_typed_one(
            concat!(
                "SELECT CASE WHEN count(*) > 0 THEN
                    bool_and(i.recording_id IS NOT DISTINCT FROM $8::text::uuid)
                    AND count(DISTINCT (i.decoded_sha256, i.sample_rate, i.bits_per_sample,
                            i.channel_count, i.channel_mask, i.sample_count)) = 1
                    AND bool_or((i.received_sha256, i.received_bytes) = (decode($6, 'hex'), $7))
                    END
             FROM public.flac_imports i
             WHERE i.release_id = $1::text::uuid AND (i.medium_no, i.track_no) = ($2, $3)
               AND (i.environment_id, i.library_id) = ($4::text::uuid, $5::text::uuid)
               AND i.rejected_reason IS NULL
               AND jsonb_typeof(i.metadata -> 'reference') = 'object' AND ",
                live!()
            ),
            &[
                (&release, Type::TEXT),
                (&disc, Type::INT8),
                (&track, Type::INT8),
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
                (&received.sha256, Type::TEXT),
                (&bytes, Type::INT8),
                (&recording, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    row.try_get(0).map_err(|_| Unconfirmed)
}

/// Each reference that counts at a release's (disc, track), read on the API
/// login: its import, recording and the SHA-256 of the original it was pinned to.
pub(crate) async fn references_at(
    app: &impl PgQuery,
    scope: Scope<'_>,
    (release, disc, track): (&str, u32, u32),
) -> Result<Vec<(String, Option<String>, String)>, UploadError> {
    let (disc, track) = (i64::from(disc), i64::from(track));
    let rows = app
        .query_typed(
            concat!(
                "SELECT i.import_id::text, i.recording_id::text, encode(i.received_sha256, 'hex')
             FROM public.flac_imports i
             WHERE i.release_id = $1::text::uuid AND (i.medium_no, i.track_no) = ($2, $3)
               AND (i.environment_id, i.library_id) = ($4::text::uuid, $5::text::uuid)
               AND i.rejected_reason IS NULL
               AND jsonb_typeof(i.metadata -> 'reference') = 'object' AND ",
                live!()
            ),
            &[
                (&release, Type::TEXT),
                (&disc, Type::INT8),
                (&track, Type::INT8),
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    let held = |row: &Row| {
        Some((
            row.try_get(0).ok()?,
            row.try_get(1).ok()?,
            row.try_get(2).ok()?,
        ))
    };
    rows.iter()
        .map(held)
        .collect::<Option<_>>()
        .ok_or(Unconfirmed)
}

/// The reference audio at each position of a release, as the writer reads it
/// through the shared catalogue's reference view. Verified bytes prove only
/// themselves, so audio a publication placed, by a proof, its tags, an owner's
/// choice or a code, never becomes approved and never proves a later file.
pub(crate) async fn approved(
    writer: &Client,
    scope: Scope<'_>,
    release: &str,
) -> Result<Vec<Reference>, UploadError> {
    let rows = writer
        .query_typed(
            "SELECT i.medium_no, i.track_no, i.decoded_sha256, i.sample_rate, i.bits_per_sample,
                    i.channel_count, i.channel_mask, i.sample_count, i.recording_id::text
             FROM public.request_fulfilment_references i
             WHERE i.release_id = $1::text::uuid
               AND (i.environment_id, i.library_id) = ($2::text::uuid, $3::text::uuid)",
            &[
                (&release, Type::TEXT),
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    agreed(&rows)
}

/// The same references read on the API login for the intake, which judges a
/// new original against them.
pub(crate) async fn references(
    app: &impl PgQuery,
    scope: Scope<'_>,
    release: &str,
) -> Result<Vec<Reference>, UploadError> {
    let rows = app
        .query_typed(
            concat!(
                "SELECT i.medium_no, i.track_no, i.decoded_sha256, i.sample_rate, i.bits_per_sample,
                    i.channel_count, i.channel_mask, i.sample_count, i.recording_id::text
             FROM public.flac_imports i
             WHERE i.release_id = $1::text::uuid
               AND (i.environment_id, i.library_id) = ($2::text::uuid, $3::text::uuid)
               AND i.rejected_reason IS NULL
               AND jsonb_typeof(i.metadata -> 'reference') = 'object' AND ",
                live!()
            ),
            &[
                (&release, Type::TEXT),
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    agreed(&rows)
}

/// Match each index in `audio` against decoded reference hashes and sample formats.
/// The verified decode supplies a hash even without a declared MD5.
/// A lookup nominates positions. Only the uploaded audio proves a match.
pub(crate) async fn nominated(
    app: &impl PgQuery,
    scope: Scope<'_>,
    audio: &str,
) -> Result<Vec<(usize, String, At)>, UploadError> {
    let rows = app
        .query_typed(
            concat!(
                "SELECT DISTINCT f.n - 1, i.release_id::text, i.medium_no, i.track_no
             FROM jsonb_array_elements($3::text::jsonb) WITH ORDINALITY AS f(v, n)
             JOIN public.flac_imports i ON i.decoded_sha256 = decode(f.v ->> 'sha256', 'hex')
              AND i.sample_rate = (f.v ->> 'sample_rate')::integer
              AND i.bits_per_sample = (f.v ->> 'bits')::integer
              AND i.channel_count = (f.v ->> 'channels')::integer
              AND i.sample_count = (f.v ->> 'samples')::bigint
             WHERE (i.environment_id, i.library_id) = ($1::text::uuid, $2::text::uuid)
               AND i.rejected_reason IS NULL
               AND jsonb_typeof(i.metadata -> 'reference') = 'object' AND ",
                live!(),
                "
             ORDER BY 1, 2, 3, 4 LIMIT 2000"
            ),
            &[
                (&scope.environment, Type::TEXT),
                (&scope.library, Type::TEXT),
                (&audio, Type::TEXT),
            ],
        )
        .await
        .map_err(|_| Unconfirmed)?;
    let found = |row: &Row| {
        let number = |i| u32::try_from(row.try_get::<_, i32>(i).ok()?).ok();
        let file = usize::try_from(row.try_get::<_, i64>(0).ok()?).ok()?;
        Some((file, row.try_get(1).ok()?, (number(2)?, number(3)?)))
    };
    rows.iter()
        .map(found)
        .collect::<Option<_>>()
        .ok_or(Unconfirmed)
}

/// Missing or conflicting recording IDs disqualify the whole position, even
/// when all the decoded samples agree.
fn agreed(rows: &[Row]) -> Result<Vec<Reference>, UploadError> {
    let at = |row: &Row, i| {
        let n: i32 = row.try_get(i).ok()?;
        u32::try_from(n).ok()
    };
    let found = (rows.iter())
        .map(|row| {
            Some(Reference {
                at: (at(row, 0)?, at(row, 1)?),
                recording: row
                    .try_get::<_, Option<String>>(8)
                    .ok()?
                    .unwrap_or_default(),
                audio: decoded_at(row, 2)?,
            })
        })
        .collect::<Option<Vec<_>>>()
        .ok_or(Unconfirmed)?;
    let mut approved: Vec<Reference> = Vec::new();
    for original in &found {
        if !original.recording.is_empty()
            && found.iter().all(|r| r.at != original.at || r == original)
            && !approved.contains(original)
        {
            approved.push(original.clone());
        }
    }
    Ok(approved)
}

/// The exact decoded identity in six columns from `first`: SHA-256, rate,
/// bits, channels, mask (-1 for none) and samples. Every value must convert
/// exactly; a row that does not is not evidence.
pub(crate) fn decoded_at(row: &Row, first: usize) -> Option<Decoded> {
    let mask: i32 = row.try_get(first + 4).ok()?;
    Some(Decoded {
        sha256: row.try_get::<_, &[u8]>(first).ok()?.try_into().ok()?,
        sample_rate: u32::try_from(row.try_get::<_, i32>(first + 1).ok()?).ok()?,
        bits_per_sample: u8::try_from(row.try_get::<_, i16>(first + 2).ok()?).ok()?,
        channels: u8::try_from(row.try_get::<_, i16>(first + 3).ok()?).ok()?,
        channel_mask: (mask != -1).then(|| u32::try_from(mask)).transpose().ok()?,
        samples: u64::try_from(row.try_get::<_, i64>(first + 5).ok()?).ok()?,
    })
}

/// What the received file declared, as recorded before storage. Picture data
/// is not repeated: each picture is kept by its digest and size.
pub fn source_evidence(source: &SourceMetadata) -> Value {
    json!({
        "blocks": source.blocks.iter().map(|b| json!({
            "kind": b.kind, "offset": b.offset, "len": b.len, "sha256": hex(&b.sha256),
            "payload": b.payload.as_deref().map(hex),
        })).collect::<Vec<_>>(),
        "vendor": source.vendor,
        "fields": source.fields.iter().map(|f| json!([f.block, f.name, f.value])).collect::<Vec<_>>(),
        "pictures": source.pictures.iter().map(|p| json!({
            "block": p.block, "type": p.picture_type, "mime": p.mime,
            "description": p.description, "width": p.width, "height": p.height,
            "depth": p.depth, "colors": p.colors, "sha256": hex(&p.sha256), "bytes": p.data.len(),
        })).collect::<Vec<_>>(),
    })
}

/// The STREAMINFO MD5 the file declared, when it declared one.
pub fn declared_md5(source: &SourceMetadata) -> Option<Vec<u8>> {
    let info = source
        .blocks
        .iter()
        .find(|b| b.kind == 0)?
        .payload
        .as_deref()?;
    let md5 = info.get(18..34)?;
    md5.iter().any(|&b| b != 0).then(|| md5.to_vec())
}
