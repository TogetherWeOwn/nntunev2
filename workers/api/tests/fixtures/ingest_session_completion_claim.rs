use super::*;
use crate::{
    ingest_session_complete::{claim, prior_claim, start_validation, CompleteRequest},
    ingest_session_http::{Operation, Route},
    ingest_session_upload::UploadIntent,
};

pub(super) async fn prove(
    observer: &Client,
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    request: &Request<'_>,
    reload: impl AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) {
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
    let [_, _, library, session, _, _] = intent.context.identities;
    let mut library = uuid_text(library);
    for boundary in [20, 16, 12, 8] {
        library.insert(boundary, '-')
    }
    let make = |checksum, etag| {
        let mut source = serde_json::json!({
            "library_id": library, "plaintext_bytes": request.file_bytes,
            "plaintext_sha256": hex(&request.content_sha256), "title": request.title, "artist": request.artist,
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
    let changed = make(8, "\"fixture\"");
    let changed = CompleteRequest::new(&changed).unwrap();
    assert!(matches!(
        claim(writer, auth, intent, &changed, &reload).await,
        Err(Refused)
    ));
    let valid = make(7, "\"fixture\"");
    let valid = CompleteRequest::new(&valid).unwrap();
    assert!(prior_claim(writer, auth, intent, &valid, &reload)
        .await
        .unwrap()
        .is_none());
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
    let changed = make(7, "\"different\"");
    let changed = CompleteRequest::new(&changed).unwrap();
    assert!(matches!(
        claim(writer, auth, intent, &changed, &reload).await,
        Err(Refused)
    ));
    assert_eq!(
        start_validation(writer, auth, intent, &first, &valid, &reload).await,
        Ok(())
    );
    assert_eq!(
        start_validation(writer, auth, intent, &replay, &valid, &reload).await,
        Err(Unconfirmed)
    );
}
