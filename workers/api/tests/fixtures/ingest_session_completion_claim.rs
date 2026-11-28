use super::*;
use crate::{
    ingest_session_complete::{
        claim, prior_claim, start_validation, CompleteRequest, CompletionClaim,
    },
    ingest_session_http::{Complete, Operation, Route},
    ingest_session_key::CreateScope,
    ingest_session_upload::{load_upload, UploadIntent},
};

pub(super) async fn prove(
    observer: &Client,
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    request: &Request<'_>,
    reload: impl AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) -> (Complete, CompletionClaim) {
    observer
        .batch_execute(include_str!(
            "../../src/ingest_session_completion_schema.sql"
        ))
        .await
        .unwrap();
    observer.batch_execute(
        "GRANT SELECT, INSERT ON public.ingest_session_completion_claims TO upload_fixture_writer;
         GRANT UPDATE (validation_started) ON public.ingest_session_completion_claims TO upload_fixture_writer;",
    ).await.unwrap();
    observer
        .execute(
            "UPDATE public.ingest_session_reservations
         SET multipart_object_id = id, multipart_bucket = $2, multipart_upload_id = $3
         WHERE id = $1::text::uuid",
            &[&intent.session, &BUCKET, &UPLOAD],
        )
        .await
        .unwrap();
    let [root_version, environment, library, session, _, configuration] = intent.context.identities;
    assert!(!intent.provider_open);
    let scope = CreateScope {
        environment,
        library,
        configuration,
        root_version,
    };
    let reopened = load_upload(writer, auth, &scope, session, &reload)
        .await
        .unwrap();
    assert!(reopened.provider_open);
    assert_eq!(reopened.lease, intent.lease);
    let mut library = uuid_text(library);
    for boundary in [20, 16, 12, 8] {
        library.insert(boundary, '-')
    }
    let make = |checksum, etag: &str, library: &str, title: &str| {
        let mut source = serde_json::json!({
            "library_id": library, "plaintext_bytes": request.file_bytes,
            "plaintext_sha256": hex(&request.content_sha256), "title": title, "artist": request.artist,
        });
        if let Some(album) = request.album {
            source["album"] = album.into()
        }
        let body = serde_json::json!({
            "source": source,
            "parts": [{ "part_number": 1, "etag": etag, "ciphertext_sha256": STANDARD.encode([checksum; 32]) }],
        });
        let Operation::Complete(_, decoded) = Route::Complete(session)
            .decode(body.to_string().as_bytes())
            .unwrap()
        else {
            panic!("expected a completion")
        };
        decoded
    };
    let different_sum = make(8, "\"fixture\"", &library, request.title);
    let changed = CompleteRequest::new(&different_sum).unwrap();
    assert!(matches!(
        claim(writer, auth, intent, &changed, &reload).await,
        Err(Refused)
    ));
    let body = make(7, "\"fixture\"", &library, request.title);
    let valid = CompleteRequest::new(&body).unwrap();
    assert!(prior_claim(writer, auth, intent, &valid, &reload)
        .await
        .unwrap()
        .is_none());
    for (namespace, title) in [
        ("01234567-89ab-4cde-8102-0123456789ab", request.title),
        (library.as_str(), "different source"),
    ] {
        let wrong_source = make(7, "\"fixture\"", namespace, title);
        let wrong_source = CompleteRequest::new(&wrong_source).unwrap();
        assert!(matches!(
            claim(writer, auth, intent, &wrong_source, &reload).await,
            Err(Refused)
        ));
    }
    refuses_expiry_during_insert(observer, writer, auth, intent, &valid, &reload).await;
    let first = claim(writer, auth, intent, &valid, &reload).await.unwrap();
    assert!(first.first);
    let replay = claim(writer, auth, intent, &valid, &reload).await.unwrap();
    assert!(!replay.first);
    assert_eq!(first.map_id, replay.map_id);
    assert_eq!(
        prior_claim(writer, auth, intent, &valid, &reload)
            .await
            .unwrap()
            .unwrap()
            .map_id,
        first.map_id
    );
    assert!(matches!(
        prior_claim(writer, auth, intent, &changed, &reload).await,
        Err(Refused)
    ));
    let changed = make(7, "\"different\"", &library, request.title);
    let changed = CompleteRequest::new(&changed).unwrap();
    assert!(matches!(
        claim(writer, auth, intent, &changed, &reload).await,
        Err(Refused)
    ));
    assert!(matches!(
        prior_claim(writer, auth, intent, &changed, &reload).await,
        Err(Refused)
    ));
    assert_eq!(
        start_validation(writer, auth, intent, &first, &changed, &reload).await,
        Err(Unconfirmed)
    );
    let mut wrong_map = CompletionClaim {
        map_id: first.map_id,
        first: false,
    };
    wrong_map.map_id[0] ^= 1;
    assert_eq!(
        start_validation(writer, auth, intent, &wrong_map, &valid, &reload).await,
        Err(Unconfirmed)
    );
    let revoked = async |id: &str| {
        Ok(reload(id).await?.map(|mut state| {
            state.record.revoked_at = Some(state.record.created_at);
            state
        }))
    };
    assert!(matches!(
        prior_claim(writer, auth, intent, &valid, &revoked).await,
        Err(Refused)
    ));
    assert_eq!(
        start_validation(writer, auth, intent, &first, &valid, revoked).await,
        Err(Refused)
    );
    observer.execute(
        "UPDATE public.ingest_session_reservations SET write_lease_id = gen_random_uuid() WHERE id = $1::text::uuid",
        &[&intent.session],
    ).await.unwrap();
    assert!(matches!(
        prior_claim(writer, auth, intent, &valid, &reload).await,
        Err(Refused)
    ));
    observer
        .execute(
            "UPDATE public.ingest_session_reservations SET write_lease_id = $2::text::uuid,
         write_lease_generation = gen_random_uuid() WHERE id = $1::text::uuid",
            &[&intent.session, &intent.lease],
        )
        .await
        .unwrap();
    assert!(matches!(
        prior_claim(writer, auth, intent, &valid, &reload).await,
        Err(Refused)
    ));
    let deadline: SystemTime = observer.query_one(
        "SELECT idle_deadline FROM public.ingest_session_reservations WHERE id = $1::text::uuid",
        &[&intent.session],
    ).await.unwrap().get(0);
    observer
        .execute(
            "UPDATE public.ingest_session_reservations SET write_lease_generation = $2::text::uuid,
         idle_deadline = clock_timestamp() + interval '1.5 seconds' WHERE id = $1::text::uuid",
            &[&intent.session, &uuid_text(intent.completion_scope().seal)],
        )
        .await
        .unwrap();
    // Let the live row lock succeed, then cross the idle deadline during the
    // authority reload. The second clock check must still prevent admission.
    let reloaded = std::cell::Cell::new(false);
    let crossed_idle = async |id: &str| {
        reloaded.set(true);
        tokio::time::sleep(Duration::from_millis(1_650)).await;
        reload(id).await
    };
    assert!(matches!(
        prior_claim(writer, auth, intent, &valid, crossed_idle).await,
        Err(Refused)
    ));
    assert!(reloaded.get());
    observer.execute(
        "UPDATE public.ingest_session_reservations SET idle_deadline = $2 WHERE id = $1::text::uuid",
        &[&intent.session, &deadline],
    ).await.unwrap();
    assert_eq!(
        start_validation(writer, auth, intent, &first, &valid, &reload).await,
        Ok(())
    );
    assert_eq!(
        start_validation(writer, auth, intent, &replay, &valid, &reload).await,
        Err(Unconfirmed)
    );
    (body, first)
}

pub(super) async fn refuse_closed(
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    body: &CompleteRequest<'_>,
    existing: &CompletionClaim,
    reload: impl AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) {
    assert!(matches!(
        claim(writer, auth, intent, body, &reload).await,
        Err(Refused)
    ));
    assert!(matches!(
        prior_claim(writer, auth, intent, body, &reload).await,
        Err(Refused)
    ));
    assert_eq!(
        start_validation(writer, auth, intent, existing, body, reload).await,
        Err(Refused)
    );
}

async fn refuses_expiry_during_insert(
    observer: &Client,
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    body: &CompleteRequest<'_>,
    reload: impl AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) {
    // Advance a sequence inside the INSERT so the test can prove the write
    // was reached and rolled back after the reloaded authority expired.
    observer
        .batch_execute(
            "CREATE SEQUENCE public.fixture_completion_insert_seen;
         GRANT USAGE ON SEQUENCE public.fixture_completion_insert_seen TO upload_fixture_writer;
         CREATE FUNCTION public.fixture_completion_insert_pause() RETURNS trigger
         LANGUAGE plpgsql AS $fixture$
         BEGIN
           PERFORM nextval('public.fixture_completion_insert_seen');
           PERFORM pg_sleep(2.15);
           RETURN NEW;
         END $fixture$;
         CREATE TRIGGER fixture_completion_insert_pause BEFORE INSERT
         ON public.ingest_session_completion_claims FOR EACH ROW
         EXECUTE FUNCTION public.fixture_completion_insert_pause();",
        )
        .await
        .unwrap();
    let expiring = async |id: &str| {
        Ok(reload(id).await?.map(|mut state| {
            state.record.expires_at = now_millis() / 1000 + 2;
            state
        }))
    };
    assert!(matches!(
        claim(writer, auth, intent, body, expiring).await,
        Err(Refused)
    ));
    let inserted: bool = observer
        .query_one(
            "SELECT is_called FROM public.fixture_completion_insert_seen",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        inserted,
        "credential must still be live when the insert begins"
    );
    observer.batch_execute(
        "DROP TRIGGER fixture_completion_insert_pause ON public.ingest_session_completion_claims;
         DROP FUNCTION public.fixture_completion_insert_pause();
         DROP SEQUENCE public.fixture_completion_insert_seen;",
    ).await.unwrap();
}
