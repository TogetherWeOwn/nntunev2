use nntune_core::{
    digest_enrollment::OriginManifest, digest_geometry::DigestGeometry,
    media_envelope::EnvelopeContext,
};
use tokio_postgres::{Client, Transaction};

use super::now;
use crate::{
    admin_auto_publish::{
        completed_upload::{stage_completed_release, VerifiedUpload},
        AuthorizedRelease, CommittedFlac, ExpectedFile, StageOutcome,
    },
    admin_review::ObjectRef,
    catalogue_publication::{
        stage_with_duration, PublicationError, PublishedObject, VerifiedOccurrence,
    },
    digest_candidate_store::{
        outcome::{read_completion, stage_completion},
        CandidateIntent,
    },
    matching::{
        admin_publish_match::{release_lookup, CompleteReleaseCandidates, FileNumbering},
        MbSearchHit,
    },
    multipart::{
        readback_inventory::{ReadbackScope, VerifiedCompletedReadback},
        session_outcome::CompletionScope,
        UploadTarget,
    },
    track_writers::TrackRow,
};

#[path = "catalogue_postgres_wasm.rs"]
mod postgres;

const OWNER: &str = "catalogue-owner";
const SESSION: &str = "99000000-0000-4000-8000-000000000001";
const LEASE: &str = "99000000-0000-4000-8000-000000000002";
const ALBUM: &str = "Synthetic Signals";
const RELEASE: &str = "ab340000-0000-4000-8000-000000000000";

pub(super) struct PendingPublication {
    writer: Client,
    scope: CompletionScope<'static>,
    intent: CandidateIntent,
    retain_until: i64,
}

pub(super) async fn prepare(
    context: &EnvelopeContext,
    origin: &OriginManifest,
    record: &[u8],
    map_id: [u8; 16],
    target: UploadTarget<'_>,
) -> PendingPublication {
    let [_, environment, library, object_id, generation, configuration] = context.identities;
    let ids = context.identities.map(hex::encode);
    let intent = CandidateIntent {
        identities: [environment, library, object_id, generation, configuration],
        plaintext_len: context.plaintext_len,
        map_id,
        header: context.header,
        reservation_generation: 1,
    };
    let hashes = origin
        .candidate_page_hashes(
            &intent.identities,
            intent.plaintext_len,
            &map_id,
            &intent.header,
        )
        .expect("test fixture");
    let offset = i64::try_from(intent.plaintext_len).expect("test fixture");
    let geometry = DigestGeometry::new(intent.plaintext_len).expect("test fixture");
    let sealed = i64::try_from(geometry.sealed_len()).expect("test fixture");
    let scope = CompletionScope {
        environment,
        library,
        principal: OWNER,
        session: SESSION,
        fingerprint: &[0xfa; 32],
        seal: generation,
        revision: 1,
        offset,
    };
    let writer = postgres::connect().await;
    writer
        .batch_execute(concat!(
            include_str!("../../../api/tests/fixtures/storage_s3_locator_schema.sql"),
            include_str!("catalogue_source_schema.sql"),
            include_str!("auto_publish_candidate.sql"),
            include_str!("catalogue_upload_wasm.sql"),
        ))
        .await
        .expect("test fixture");
    writer
        .execute(
            "INSERT INTO public.storage_environments VALUES ($1::text::uuid)",
            &[&ids[1]],
        )
        .await
        .expect("test fixture");
    writer.execute(
        "INSERT INTO public.storage_library_namespaces VALUES ($1::text::uuid, $2::text::uuid, NULL)",
        &[&ids[2], &ids[1]],
    ).await.expect("test fixture");
    writer
        .query_one(
            "SELECT pg_temp.prepare_catalogue_candidate($1, $2, $3, $4, $5, $6, $7, $8)",
            &[
                &ids.as_slice(),
                &hex::encode(map_id),
                &offset,
                &sealed,
                &intent.header.as_slice(),
                &origin.plaintext_sha256().as_slice(),
                &hashes[0].as_slice(),
                &record,
            ],
        )
        .await
        .expect("test fixture");
    writer.execute(
        "INSERT INTO public.ingest_session_reservations
         (id, library_id, principal_id, idempotency_key, fingerprint, absolute_deadline,
          idle_deadline, checkpoint_generation, checkpoint_revision, checkpoint_offset,
          write_lease_id, write_lease_generation, multipart_object_id, multipart_bucket, multipart_upload_id)
         VALUES ($1::text::uuid, $2::text::uuid, $3, 'synthetic-upload', $4,
                 statement_timestamp() + interval '5 minutes', statement_timestamp() + interval '5 minutes',
                 $5::text::uuid, 1, $6, $7::text::uuid, $5::text::uuid, $8::text::uuid, $9, $10)",
        &[&SESSION, &ids[2], &OWNER, &scope.fingerprint.as_slice(), &ids[4],
          &offset, &LEASE, &ids[3], &target.bucket, &target.upload_id],
    ).await.expect("test fixture");

    let retain_until = i64::try_from(
        now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("test fixture")
            .as_secs(),
    )
    .expect("test fixture")
        + 600;
    PendingPublication {
        writer,
        scope,
        intent,
        retain_until,
    }
}

impl PendingPublication {
    pub(super) async fn assert_unpublished(&self, target: UploadTarget<'_>) {
        let mut observer = postgres::connect().await;
        assert!(
            read_completion(&mut observer, &self.scope, async |_, _| Ok(
                self.retain_until
            ))
            .await
            .expect("test fixture")
            .is_none(),
            "failed completion recorded a durable outcome"
        );
        let row = observer
            .query_one(
                "SELECT s.terminal_reason IS NULL AND s.completed_map_id IS NULL
                     AND s.write_lease_id = $2::text::uuid AND s.multipart_upload_id = $3
                     AND s.multipart_bucket = $4 AND s.multipart_object_id = $5::text::uuid
                     AND NOT EXISTS (SELECT FROM public.storage_digest_inventory_intents WHERE map_id = $6::text::uuid)
                     AND NOT EXISTS (SELECT FROM public.storage_validated_digest_winners WHERE object_id = s.multipart_object_id)
                     AND NOT EXISTS (SELECT FROM public.catalogue_s3_sources WHERE object_id = s.multipart_object_id)
                     AND NOT EXISTS (SELECT FROM public.tracks WHERE release_id = $7::text::uuid)
                 FROM public.ingest_session_reservations s WHERE s.id = $1::text::uuid",
                &[&SESSION, &LEASE, &target.upload_id, &target.bucket, &hex::encode(self.intent.identities[2]),
                  &hex::encode(self.intent.map_id), &RELEASE],
            )
            .await
            .expect("test fixture");
        assert!(
            row.get::<_, bool>(0),
            "the exact upload must remain pending"
        );
    }
}

pub(super) async fn publish(
    pending: PendingPublication,
    verified: &VerifiedCompletedReadback<'_, '_>,
    root: [u8; 16],
    object: ObjectRef,
) -> String {
    let PendingPublication {
        mut writer,
        scope,
        intent,
        retain_until,
    } = pending;
    let [environment, library, object_id, _, configuration] = intent.identities;
    let bucket = verified.inventory().bucket();
    let mut tx = writer.transaction().await.expect("test fixture");
    stage_completion(
        &mut tx,
        &scope,
        LEASE,
        &intent,
        ReadbackScope {
            bucket,
            configuration,
        },
        verified,
        retain_until,
    )
    .await
    .expect("test fixture");
    tx.commit().await.expect("test fixture");

    let mut outcomes = postgres::connect().await;
    let committed = read_completion(&mut outcomes, &scope, async |_, _| Ok(retain_until))
        .await
        .expect("test fixture")
        .expect("test fixture");
    assert!(verified.matches_committed_outcome(&committed));
    let seek = verified
        .flac_plaintext_range(&object.media, &object.plaintext_sha256, 5020..5021)
        .expect("the committed tone has a later seek anchor");
    let retry_seek = verified
        .flac_plaintext_range(&object.media, &object.plaintext_sha256, 10_030..10_032)
        .expect("the committed tone spans the final seek anchor");

    // Install the rehearsal storage locator from the committed outcome. The
    // production publication writer owns the track and source projections.
    writer
        .execute(
            "INSERT INTO public.storage_s3_locator_intents
         VALUES ($1::text::uuid, $2::text::uuid, $3, $4, $5, NULL)",
            &[
                &committed.object,
                &committed.root_version,
                &bucket,
                &object.media.locator().key(),
                &committed.media_version,
            ],
        )
        .await
        .expect("test fixture");
    let page_versions: Vec<_> = committed.page_versions.iter().map(String::as_str).collect();
    let upload = VerifiedUpload {
        scope,
        flac: CommittedFlac {
            verified,
            receipt: PublishedObject {
                intent: &intent,
                locator: object.media.locator(),
                plaintext_sha256: &object.plaintext_sha256,
                root_version_id: root,
                page_versions: &page_versions,
            },
        },
    };
    let job = AuthorizedRelease {
        job_id: "catalogue-old",
        owner_id: OWNER,
        environment,
        library,
        files: &[ExpectedFile {
            numbering: FileNumbering {
                disc: Some("1"),
                track: Some("1"),
            },
            object: &object,
        }],
    };
    let lookup = release_lookup(ALBUM).expect("test fixture");
    let mut tx = writer.transaction().await.expect("test fixture");
    let occurrence = VerifiedOccurrence {
        job_id: job.job_id,
        owner_id: OWNER,
        object_id,
        track: TrackRow {
            release_id: RELEASE,
            title: "Fixture",
            medium_no: 1,
            track_no: 1,
            mbid: "ab340000-0000-4000-8000-000000000001",
            file_ordinal: 0,
        },
    };
    for measured_ms in [i32::MAX as u64 + 1, u64::from(u32::MAX) + 2] {
        assert_eq!(
            stage_with_duration(
                &mut tx,
                &occurrence,
                &upload.flac.receipt,
                Some(measured_ms)
            )
            .await,
            Err(PublicationError::Refused),
        );
    }
    let mut stage_upload = async |tx: &mut Transaction<'_>, expected_version: Option<&str>| {
        let candidates = CompleteReleaseCandidates {
            lookup: &lookup,
            hits: vec![MbSearchHit {
                mbid: RELEASE.into(),
                title: ALBUM.into(),
                artist_name: None,
                artist_mbid: None,
                score: 0.9,
            }],
        };
        stage_completed_release(
            tx,
            &job,
            &[upload],
            ALBUM,
            Some(candidates),
            (200, include_str!("review_retry_recordings.json")),
            async |scope| {
                let mut outcome =
                    read_completion(&mut outcomes, scope, async |_, _| Ok(retain_until))
                        .await
                        .map_err(|_| PublicationError::Indeterminate)?
                        .expect("the scoped upload must be completed");
                if let Some(version) = expected_version {
                    assert_ne!(outcome.media_version, version);
                    outcome.media_version = version.into();
                }
                Ok(Some(outcome))
            },
        )
        .await
    };
    // Keep the authenticated upload and its locator intact. A different
    // version in the expected receipt must stop the handoff before staging.
    assert_eq!(
        stage_upload(&mut tx, Some("synthetic-other-media-version")).await,
        Err(PublicationError::Refused)
    );
    assert!(tx
        .query_one(
            "SELECT NOT EXISTS (SELECT FROM public.tracks WHERE release_id = $1::text::uuid)",
            &[&RELEASE],
        )
        .await
        .expect("test fixture")
        .get::<_, bool>(0));
    let StageOutcome::Staged(tracks) = stage_upload(&mut tx, None).await.expect("test fixture")
    else {
        panic!("expected the committed FLAC to publish");
    };
    let [track] = tracks.as_slice() else {
        panic!("expected one canonical track");
    };
    tx.commit().await.expect("test fixture");

    serde_json::json!({
        "track": track,
        "mediaVersion": committed.media_version,
        "seek": seek,
        "retrySeek": retry_seek,
    })
    .to_string()
}
