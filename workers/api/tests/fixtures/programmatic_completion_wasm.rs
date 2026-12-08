use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use nntune_ingest::multipart::s3_completion::S3CompletionSender;
use sha2::{Digest, Sha256};
use std::time::{Duration, UNIX_EPOCH};
use tokio_postgres::types::Type;
use worker::{
    js_sys::{Function, Uint8Array},
    Env,
};

use crate::{
    handlers::private_trial::registration::connect_stage_role,
    ingest_session_auth::{Action, Grant},
    ingest_session_caller::{Authorization, CurrentAuthorization, UploadError},
    ingest_session_complete::{claim, reserve_verification, settle_verification, CompleteRequest},
    ingest_session_complete_worker::{
        complete_active, complete_and_publish, CompleteStorage, CompletionError,
    },
    ingest_session_http::{Operation, Route},
    ingest_session_key::{create, CreateResult, CreateScope},
    ingest_session_part::{register, PartCommitment, PartScope},
    ingest_session_request::Request,
    ingest_session_upload::load_upload,
    native_rest::{issue_credential, Pepper, Scope},
    request_fulfilment::{
        publication::{publish, published},
        runtime_ingest::seal_source,
    },
    storage_digest_read::uuid_text,
    worker_entry::now_millis,
};

const WRITER: &str = "programmatic_completion_fixture_writer";
const BUCKET: &str = "completion-fixture-staging";
const FLAC: &[u8] =
    include_bytes!("../../../../fixtures/synthetic-flac/private-staging/tone-a.flac");

fn id(fill: u8) -> [u8; 16] {
    let mut bytes = [fill; 16];
    bytes[6] = 0x40;
    bytes[8] = 0x80;
    bytes
}

fn wire_id(id: [u8; 16]) -> String {
    let mut output = uuid_text(id);
    for boundary in [20, 16, 12, 8] {
        output.insert(boundary, '-');
    }
    output
}

#[wasm_bindgen]
pub async fn programmatic_completion_worker_test(
    env: JsValue,
    mode: &str,
    case: u8,
    install: Function,
    revoked: Function,
) -> Result<(), JsValue> {
    let env: Env = env.unchecked_into();
    let mut writer = connect_stage_role(&env, "COMPLETION_FIXTURE_DB", WRITER)
        .await
        .unwrap();
    let until = now_millis() / 1000 + 300;
    let pepper = Pepper {
        version: 1,
        bytes: b"synthetic completion fixture pepper",
    };
    let auth_record = issue_credential(
        "programmatic-composition-fixture",
        &[Scope::IngestSubmit],
        300,
        now_millis() / 1000,
        &pepper,
    )
    .unwrap();
    let scope = CreateScope {
        environment: id(31 + case),
        library: id(41 + case),
        configuration: id(51),
        root_version: id(52),
    };
    let grant = Grant {
        credential_id: auth_record.record.id.clone(),
        environment: uuid_text(scope.environment),
        library_id: uuid_text(scope.library),
        actions: vec![Action::Create, Action::Upload],
    };
    let auth = Authorization {
        record: &auth_record.record,
        bearer: &auth_record.display_once,
        peppers: &[pepper],
        grant: &grant,
    };
    let reload = async |_: &str| {
        Ok(
            (!revoked.call0(&JsValue::NULL).unwrap().as_bool().unwrap()).then(|| {
                CurrentAuthorization {
                    record: auth_record.record.clone(),
                    grant: grant.clone(),
                }
            }),
        )
    };
    let root = [3; 32];
    let mut audio = FLAC.to_vec();
    if mode == "invalid-media" {
        audio[0] ^= 1;
    }
    let request = Request {
        file_bytes: audio.len() as u64,
        content_sha256: Sha256::digest(&audio).into(),
        title: "fixture",
        artist: "fixture",
        album: None,
    };
    let busy_slot = if mode == "busy" {
        let CreateResult::New(other) = create(
            &mut writer,
            auth,
            &scope,
            &request,
            "busy-fixture",
            &root,
            &reload,
        )
        .await
        .unwrap() else {
            panic!("expected independent contention fixture");
        };
        let object = uuid_text(other.context.identities[3]);
        let generation: Option<i64> = writer
            .query_typed_one(
                "SELECT public.reserve_storage_digest($1::text::uuid, 60)",
                &[(&object, Type::TEXT)],
            )
            .await
            .unwrap()
            .get(0);
        Some((object, generation.unwrap()))
    } else {
        None
    };
    let CreateResult::New(created) = create(
        &mut writer,
        auth,
        &scope,
        &request,
        "completion-fixture",
        &root,
        &reload,
    )
    .await
    .unwrap() else {
        panic!("expected a new completion fixture");
    };
    let [_, _, _, session, generation, _] = created.context.identities;
    let header = nntune_core::media::Header::from_bytes(&created.context.header);
    let mut wire = header.to_bytes().to_vec();
    let fragments = futures_util::stream::iter(audio.chunks(7_919).map(|part| Ok(part.to_vec())));
    seal_source(
        created.into_sealer(),
        fragments,
        request.file_bytes,
        async |sealed| {
            wire.extend(sealed.bytes);
            Ok(())
        },
    )
    .await
    .unwrap();
    if mode == "authentication" {
        *wire.last_mut().unwrap() ^= 1;
    }
    if mode == "wire-header" {
        wire[0] ^= 1;
    }
    let sum: [u8; 32] = Sha256::digest(&wire).into();
    let key = format!("media/{}/{}", uuid_text(session), uuid_text(generation));
    install.call2(
        &JsValue::NULL,
        &JsValue::from_str(&key),
        Uint8Array::from(wire.as_slice()).as_ref(),
    )?;
    let body = serde_json::json!({
        "source": { "library_id": wire_id(scope.library), "plaintext_bytes": request.file_bytes,
          "plaintext_sha256": request.content_sha256.iter().map(|byte| format!("{byte:02x}")).collect::<String>(), "title": request.title, "artist": request.artist },
        "parts": [{ "part_number": 1, "etag": "\"fixture-etag\"", "ciphertext_sha256": STANDARD.encode(sum) }],
    });
    let Operation::Complete(_, body) = Route::Complete(session)
        .decode(body.to_string().as_bytes())
        .unwrap()
    else {
        panic!("expected completion request");
    };
    let receipts = CompleteRequest::new(&body).unwrap();
    let sender = S3CompletionSender::new(
        scope.configuration,
        BUCKET.into(),
        "https://fixture.test:8443",
        "fixture-region".into(),
        "FIXTUREACCESS".into(),
        "fixture-secret".into(),
    )
    .unwrap();
    let wrong_root = [4; 32];
    let storage = CompleteStorage {
        sender: &sender,
        root: if mode == "envelope-authentication" {
            &wrong_root
        } else {
            &root
        },
        bucket: BUCKET,
        retain_until: until as i64 + 60,
    };
    let part_scope = PartScope {
        environment: scope.environment,
        library: scope.library,
        session,
    };
    register(
        &mut writer,
        auth,
        &part_scope,
        &PartCommitment {
            number: 1,
            checksum: sum,
        },
        &reload,
    )
    .await
    .unwrap();
    let intent = load_upload(&mut writer, auth, &scope, session, &reload)
        .await
        .unwrap();
    if mode == "unopened" {
        assert_eq!(
            complete_active(
                &mut writer,
                auth,
                &intent,
                &request,
                &receipts,
                &storage,
                &reload
            )
            .await,
            Err(CompletionError::Upload(UploadError::Refused))
        );
        return Ok(());
    }
    sender
        .open_upload(
            &mut writer,
            &intent.completion_scope(),
            &intent.lease,
            &intent.context,
            &key,
            UNIX_EPOCH + Duration::from_secs(intent.expires_at),
        )
        .await
        .unwrap();
    let intent = load_upload(&mut writer, auth, &scope, session, &reload)
        .await
        .unwrap();
    if mode == "fulfilment" {
        let ticket = "rf-fixture";
        let owner = &auth.record.user_id;
        assert!(
            !published(&writer, ticket, owner, scope.environment, scope.library)
                .await
                .unwrap()
        );
        let release = wire_id(id(81));
        let recording = wire_id(id(82));
        let track = nntune_ingest::track_writers::TrackRow {
            release_id: &release,
            title: "Synthetic fixture",
            medium_no: 1,
            track_no: 1,
            mbid: &recording,
            file_ordinal: 0,
        };
        complete_and_publish(
            &mut writer,
            auth,
            &intent,
            &request,
            &receipts,
            &storage,
            &reload,
            async |tx, prepared, verified| {
                publish(
                    tx,
                    ticket,
                    track.clone(),
                    prepared,
                    verified,
                    (storage.retain_until, None),
                )
                .await
            },
        )
        .await
        .unwrap();
        assert!(
            published(&writer, ticket, owner, scope.environment, scope.library)
                .await
                .unwrap()
        );
        assert!(
            !published(&writer, ticket, owner, scope.environment, id(41))
                .await
                .unwrap()
        );
        let row = writer
            .query_typed_one(
                "SELECT t.mbid::text, t.title, l.s3_version_id, r.terminal_reason
             FROM public.catalogue_s3_sources s JOIN public.tracks t ON t.id = s.track_id
             JOIN public.storage_s3_locator_intents l USING (object_id)
             JOIN public.ingest_session_reservations r ON r.id = s.object_id
             WHERE s.source_job_id = $1",
                &[(&ticket, Type::TEXT)],
            )
            .await
            .unwrap();
        assert_eq!(row.get::<_, &str>(0), recording);
        assert_eq!(row.get::<_, &str>(1), "Synthetic fixture");
        assert_eq!(row.get::<_, &str>(2), "fixture-media-version");
        assert_eq!(row.get::<_, &str>(3), "completed");
        return Ok(());
    }
    let occupied = if mode == "reserved" {
        let held = claim(&mut writer, auth, &intent, &receipts, &reload)
            .await
            .unwrap();
        reserve_verification(&mut writer, auth, &intent, &held, &receipts, &reload)
            .await
            .unwrap();
        Some(held)
    } else {
        None
    };
    let first = complete_active(
        &mut writer,
        auth,
        &intent,
        &request,
        &receipts,
        &storage,
        &reload,
    )
    .await;
    match mode {
        "invalid-media" | "wire-header" => assert_eq!(first, Err(CompletionError::InvalidMedia)),
        "authentication" | "envelope-authentication" => {
            assert_eq!(first, Err(CompletionError::Authentication))
        }
        "reserved" => assert_eq!(first, Err(CompletionError::Upload(UploadError::Refused))),
        "provider-integrity" => assert_eq!(
            first,
            Err(CompletionError::Upload(UploadError::Unconfirmed))
        ),
        "busy" => assert_eq!(
            first,
            Err(CompletionError::Publish(UploadError::Unconfirmed))
        ),
        "late-revoke" => assert_eq!(first, Err(CompletionError::Publish(UploadError::Refused))),
        _ => panic!("unknown completion fixture"),
    }
    let identity = uuid_text(session);
    let state = writer.query_typed_one(
        "SELECT s.terminal_reason, c.validation_started,
                EXISTS (SELECT FROM public.storage_digest_map_intents WHERE object_id = s.id),
                EXISTS (SELECT FROM public.storage_digest_inventory_intents v
                        JOIN public.storage_digest_map_intents m ON m.map_id = v.map_id WHERE m.object_id = s.id),
                EXISTS (SELECT FROM public.storage_validated_digest_winners WHERE object_id = s.id),
                c.verification_state,
                EXISTS (SELECT FROM public.ingest_session_cleanup_intents
                        WHERE session_id = s.id AND kind = 'terminal_reconcile')
         FROM public.ingest_session_reservations s JOIN public.ingest_session_completion_claims c ON c.session_id = s.id
         WHERE s.id = $1::text::uuid", &[(&identity, Type::TEXT)],
    ).await.unwrap();
    let terminal = matches!(
        mode,
        "authentication" | "envelope-authentication" | "invalid-media" | "wire-header"
    );
    assert_eq!(
        state.get::<_, Option<String>>(0).as_deref(),
        terminal.then_some("aborted")
    );
    let verification = match mode {
        "authentication" | "envelope-authentication" => "quarantined",
        "reserved" => "reserved",
        _ => "available",
    };
    assert_eq!(state.get::<_, String>(5), verification);
    assert_eq!(state.get::<_, bool>(6), terminal);
    assert!(!state.get::<_, bool>(3));
    assert!(!state.get::<_, bool>(4));
    assert_eq!(state.get::<_, bool>(1), mode == "late-revoke");
    assert_eq!(state.get::<_, bool>(2), mode == "late-revoke");
    if let Some(held) = occupied {
        writer
            .execute_typed(
                "UPDATE public.ingest_session_reservations
             SET idle_deadline = clock_timestamp() - interval '1 second'
             WHERE id = $1::text::uuid",
                &[(&identity, Type::TEXT)],
            )
            .await
            .unwrap();
        settle_verification(&writer, &intent, &held, &receipts, false, true)
            .await
            .unwrap();
        let row = writer
            .query_typed_one(
                "SELECT s.terminal_reason = 'expired', c.verification_state = 'quarantined',
                    EXISTS (SELECT FROM public.ingest_session_cleanup_intents
                            WHERE session_id = s.id AND kind = 'terminal_reconcile')
             FROM public.ingest_session_reservations s
             JOIN public.ingest_session_completion_claims c ON c.session_id = s.id
             WHERE s.id = $1::text::uuid",
                &[(&identity, Type::TEXT)],
            )
            .await
            .unwrap();
        assert!(row.get::<_, bool>(0) && row.get::<_, bool>(1) && row.get::<_, bool>(2));
    }
    if let Some((object, generation)) = busy_slot {
        let released: bool = writer
            .query_typed_one(
                "SELECT public.release_storage_digest($1::text::uuid, $2)",
                &[(&object, Type::TEXT), (&generation, Type::INT8)],
            )
            .await
            .unwrap()
            .get(0);
        assert!(released);
        complete_active(
            &mut writer,
            auth,
            &intent,
            &request,
            &receipts,
            &storage,
            reload,
        )
        .await
        .unwrap();
        let row = writer.query_typed_one(
            "SELECT s.terminal_reason = 'completed',
                    EXISTS (SELECT FROM public.storage_digest_inventory_intents WHERE map_id = s.completed_map_id)
             FROM public.ingest_session_reservations s WHERE s.id = $1::text::uuid", &[(&identity, Type::TEXT)],
        ).await.unwrap();
        assert!(row.get::<_, bool>(0) && row.get::<_, bool>(1));
    }
    Ok(())
}
