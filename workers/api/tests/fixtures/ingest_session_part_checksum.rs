use super::*;
use crate::ingest_session_complete::CompleteRequest;
use crate::ingest_session_lifecycle::{abort, status, LifecycleError, State};
use crate::ingest_session_part::{
    confirm_delivery, register, PartCommitment, PartError, PartScope,
};
use crate::ingest_session_upload::UploadIntent;

pub(super) async fn prove(
    observer: &Client,
    writer: &mut Client,
    auth: Authorization<'_>,
    intent: &UploadIntent,
    request: &Request<'_>,
    reload: impl AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) {
    let [_, environment, library, session, _, _] = intent.context.identities;
    observer
        .batch_execute(include_str!("../../src/ingest_session_part_schema.sql"))
        .await
        .unwrap();
    observer.batch_execute(
        "GRANT SELECT, INSERT ON public.ingest_session_part_checksums TO upload_fixture_writer;",
    ).await.unwrap();
    let sid = uuid_text(session);
    observer.execute(
        "UPDATE public.ingest_session_reservations SET idle_deadline = clock_timestamp() + interval '10 minutes'
         WHERE id = $1::text::uuid", &[&sid],
    ).await.unwrap();
    let idle = async || {
        observer.query_one(
        "SELECT idle_deadline FROM public.ingest_session_reservations WHERE id = $1::text::uuid",
        &[&sid],
    ).await.unwrap().get::<_, SystemTime>(0)
    };
    let original = idle().await;
    let scope = PartScope {
        environment,
        library,
        session,
    };
    let mut part = PartCommitment {
        number: 1,
        checksum: [7; 32],
    };
    let expiry = register(writer, auth, &scope, &part, &reload)
        .await
        .unwrap();
    assert!(expiry <= auth.record.expires_at);
    let progressed = idle().await;
    assert!(progressed > original);
    assert_eq!(
        register(writer, auth, &scope, &part, &reload).await,
        Ok(expiry)
    );
    assert_eq!(idle().await, progressed);
    let (completion, claim) =
        super::completion_claim::prove(observer, writer, auth, intent, request, &reload).await;
    let completion = CompleteRequest::new(&completion).unwrap();
    part.checksum = [8; 32];
    assert_eq!(
        register(writer, auth, &scope, &part, &reload).await,
        Err(PartError::Conflict)
    );
    part.number = 2;
    assert_eq!(
        register(writer, auth, &scope, &part, &reload).await,
        Err(PartError::Refused)
    );
    assert_eq!(idle().await, progressed);
    observer.execute(
        "UPDATE public.ingest_session_reservations SET idle_deadline = clock_timestamp() - interval '1 second'
         WHERE id = $1::text::uuid", &[&sid],
    ).await.unwrap();
    part.number = 1;
    part.checksum = [7; 32];
    super::completion_claim::refuse_closed(writer, auth, intent, &completion, &claim, &reload)
        .await;
    assert_eq!(
        register(writer, auth, &scope, &part, &reload).await,
        Err(PartError::Conflict)
    );
    let mut grant = auth.grant.clone();
    grant.actions.extend([Action::Status, Action::Abort]);
    let auth = Authorization {
        grant: &grant,
        ..auth
    };
    assert_eq!(
        status(writer, auth, &scope).await.unwrap().state,
        State::Expired
    );
    let reload = async |id: &str| {
        Ok(reload(id).await?.map(|mut state| {
            state.grant.actions.push(Action::Abort);
            state
        }))
    };
    assert_eq!(
        abort(writer, auth, &scope, &reload).await,
        Err(LifecycleError::Conflict)
    );
    // Restore the fixture's clock offset to exercise a live abort and replay.
    observer.execute(
        "UPDATE public.ingest_session_reservations SET idle_deadline = clock_timestamp() + interval '10 minutes'
         WHERE id = $1::text::uuid", &[&sid],
    ).await.unwrap();
    assert_eq!(
        status(writer, auth, &scope).await.unwrap().state,
        State::Active
    );
    let durable = async || {
        let row = observer
            .query_one(
                "SELECT write_lease_id::text, write_lease_generation::text, terminal_reason,
                    (SELECT count(*) FROM public.ingest_session_cleanup_intents
                     WHERE session_id = s.id AND kind = 'terminal_reconcile')
             FROM public.ingest_session_reservations s WHERE s.id = $1::text::uuid",
                &[&sid],
            )
            .await
            .unwrap();
        (
            row.get::<_, Option<String>>(0),
            row.get::<_, Option<String>>(1),
            row.get::<_, Option<String>>(2),
            row.get::<_, i64>(3),
        )
    };
    let before = durable().await;
    assert!(before.0.is_some() && before.1.is_some());
    assert_eq!((before.2.as_deref(), before.3), (None, 0));
    assert_eq!(
        abort(writer, auth, &scope, async |_: &str| Ok(None)).await,
        Err(LifecycleError::Forbidden)
    );
    let no_abort = async |id: &str| {
        Ok(reload(id).await?.map(|mut current| {
            current
                .grant
                .actions
                .retain(|action| *action != Action::Abort);
            current
        }))
    };
    assert_eq!(
        abort(writer, auth, &scope, no_abort).await,
        Err(LifecycleError::Forbidden)
    );
    assert_eq!(durable().await, before);
    let cutoff = register(writer, auth, &scope, &part, &reload)
        .await
        .unwrap();
    assert_eq!(
        confirm_delivery(writer, auth, &scope, &part, cutoff, &reload).await,
        Ok(())
    );
    assert_eq!(
        confirm_delivery(writer, auth, &scope, &part, cutoff + 1, &reload).await,
        Err(PartError::Conflict)
    );
    assert_eq!(
        confirm_delivery(writer, auth, &scope, &part, cutoff, async |_: &str| Ok(
            None
        ))
        .await,
        Err(PartError::Authority(
            crate::native_rest::CredentialError::Unauthenticated
        ))
    );
    assert_eq!(
        confirm_delivery(writer, auth, &scope, &part, cutoff, async |id: &str| {
            Ok(reload(id).await?.map(|mut current| {
                current
                    .grant
                    .actions
                    .retain(|action| *action != Action::Upload);
                current
            }))
        })
        .await,
        Err(PartError::Authority(
            crate::native_rest::CredentialError::Forbidden
        ))
    );
    let aborted = abort(writer, auth, &scope, &reload).await.unwrap();
    assert_eq!(aborted.state, State::Aborted);
    let terminal = (None, None, Some("aborted".to_owned()), 1);
    assert_eq!(durable().await, terminal);
    super::completion_claim::refuse_closed(writer, auth, intent, &completion, &claim, &reload)
        .await;
    assert_eq!(
        confirm_delivery(writer, auth, &scope, &part, cutoff, &reload).await,
        Err(PartError::Conflict)
    );
    assert_eq!(abort(writer, auth, &scope, reload).await, Ok(aborted));
    assert_eq!(durable().await, terminal);
}
