use super::*;
use crate::ingest_session_key::{create, CreateResult, CreateScope};
use crate::ingest_session_part::PartError;
use crate::ingest_session_upload::load_upload;
use nntune_core::media_envelope::unwrap_scheme2;

pub(super) async fn prove(
    observer: &Client,
    authority: &Client,
    writer: &mut Client,
    auth: Authorization<'_>,
    request: &Request<'_>,
    [environment, library, configuration, root_version]: [[u8; 16]; 4],
) {
    observer
        .batch_execute(
            "GRANT SELECT (envelope_bytes) ON public.storage_object_intents TO upload_fixture_writer;
         GRANT INSERT (object_id, generation_id, environment_id, library_id,
             provider_configuration_version_id, plaintext_bytes, envelope_bytes, header_tag)
           ON public.storage_object_intents TO upload_fixture_writer;
         GRANT INSERT (object_id, root_version_id, wrapped_record)
           ON public.storage_object_envelope_intents TO upload_fixture_writer;
         GRANT INSERT (object_id, environment_id, library_id, plaintext_bytes, plaintext_sha256)
           ON public.storage_plaintext_digest_claim_intents TO upload_fixture_writer;
         GRANT SELECT (object_id, plaintext_sha256)
           ON public.storage_plaintext_digest_claim_intents TO upload_fixture_writer;",
        )
        .await
        .unwrap();
    let scope = CreateScope {
        environment,
        library,
        configuration,
        root_version,
    };
    let root = [0xaf; 32];
    let key = "fixture-programmatic-create";
    let fingerprint = request.fingerprint().unwrap();
    let reload_scope = CompletionScope {
        environment,
        library,
        principal: OWNER,
        session: "unused by authorization fixture",
        fingerprint: fingerprint.bytes(),
        seal: [0; 16],
        revision: 0,
        offset: 0,
    };
    let reload = async |id: &str| {
        Ok(load_authority(authority, id, &reload_scope)
            .await?
            .map(|mut current| {
                current.grant.actions.push(Action::Create);
                current
            }))
    };
    assert!(matches!(
        create(writer, auth, &scope, request, key, &root, async |_| Ok(
            None
        ))
        .await,
        Err(Refused)
    ));
    let CreateResult::New(created) = create(writer, auth, &scope, request, key, &root, reload)
        .await
        .unwrap()
    else {
        panic!("rolled-back create left a reservation");
    };
    let created = *created;
    let session = created.context.identities[3];
    let bytes: Vec<u8> = observer
        .query_one(
            "SELECT wrapped_record FROM public.storage_object_envelope_intents
             WHERE object_id = $1::text::uuid",
            &[&uuid_text(session)],
        )
        .await
        .unwrap()
        .get(0);
    let unwrapped = unwrap_scheme2(&root, &created.context, &bytes).unwrap();
    assert!(*unwrapped == *created.into_file_key().expose_secret());
    assert!(matches!(
        create(writer, auth, &scope, request, key, &root, reload).await.unwrap(),
        CreateResult::Replay(id) if id == session
    ));
    let changed = Request {
        title: "other",
        ..*request
    };
    assert!(matches!(
        create(writer, auth, &scope, &changed, key, &root, reload).await,
        Err(Refused)
    ));
    assert!(matches!(
        load_upload(writer, auth, &scope, session, async |_: &str| Ok(None)).await,
        Err(PartError::Authority(
            crate::native_rest::CredentialError::Unauthenticated
        ))
    ));
    let no_upload = async |id: &str| {
        Ok(reload(id).await?.map(|mut current| {
            current
                .grant
                .actions
                .retain(|action| *action != Action::Upload);
            current
        }))
    };
    assert!(matches!(
        load_upload(writer, auth, &scope, session, no_upload).await,
        Err(PartError::Authority(
            crate::native_rest::CredentialError::Forbidden
        ))
    ));
    let unchanged: bool = observer.query_one(
        "SELECT write_lease_id IS NULL AND write_lease_generation IS NULL AND terminal_reason IS NULL
         FROM public.ingest_session_reservations WHERE id = $1::text::uuid",
        &[&uuid_text(session)],
    ).await.unwrap().get(0);
    assert!(unchanged);
    let upload = load_upload(writer, auth, &scope, session, &reload)
        .await
        .unwrap();
    let recovered = load_upload(writer, auth, &scope, session, reload)
        .await
        .unwrap();
    assert_eq!(upload.lease, recovered.lease);
    assert_eq!(upload.record.as_slice(), bytes);
    assert_eq!(upload.plaintext_sha256, request.content_sha256);
    super::part_checksum::prove(observer, writer, auth, &upload, request, &reload).await;
    assert!(matches!(
        load_upload(writer, auth, &scope, session, reload).await,
        Err(PartError::Conflict)
    ));
}
