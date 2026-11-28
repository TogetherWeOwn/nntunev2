use super::*;
use crate::ingest_session_lifecycle::{abort, status, LifecycleError, State};
use crate::ingest_session_part::{register, PartCommitment, PartError, PartScope};

pub(super) async fn prove(
    observer: &Client,
    writer: &mut Client,
    auth: Authorization<'_>,
    [environment, library, session]: [[u8; 16]; 3],
    reload: impl AsyncFn(&str) -> Result<Option<CurrentAuthorization>, StoreError>,
) {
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
    let aborted = abort(writer, auth, &scope, &reload).await.unwrap();
    assert_eq!(aborted.state, State::Aborted);
    assert_eq!(abort(writer, auth, &scope, reload).await, Ok(aborted));
}
