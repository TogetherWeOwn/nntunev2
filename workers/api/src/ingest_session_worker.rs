use std::time::{Duration, UNIX_EPOCH};

use base64::{engine::general_purpose::STANDARD, Engine};
use nntune_core::digest_geometry::{DigestGeometry, CIPHERTEXT_PART_BYTES};
use serde_json::{json, Value};
use tokio_postgres::Client;
use worker::{Env, Request, Response};
use zeroize::Zeroizing;

use crate::{
    ingest_session_caller::{Authorization, UploadError, AUTHORITY_TIMEOUT_MS},
    ingest_session_complete::{already_stored, CompleteRequest},
    ingest_session_complete_worker::{complete_active, CompleteStorage, CompletionError},
    ingest_session_http::{Operation, Route, WireError, PRODUCTION_TARGET},
    ingest_session_key::{create, CreateResult},
    ingest_session_lifecycle::{abort, status, LifecycleError, State, Status},
    ingest_session_part::{confirm_delivery, register, PartCommitment, PartError, PartScope},
    ingest_session_stage_policy::worker::StageRuntime,
    ingest_session_upload::load_upload,
    native_rest::{self, CredentialError, Scope},
    storage_digest_read::uuid_text,
    worker_entry::{collect_worker_body, now_millis, with_deadline, CollectedBody},
};

#[derive(Clone, Copy)]
struct Problem(u16, &'static str);

const INVALID: Problem = Problem(400, "invalid_request");
const UNAUTHENTICATED: Problem = Problem(401, "unauthenticated");
const FORBIDDEN: Problem = Problem(403, "forbidden");
const NOT_FOUND: Problem = Problem(404, "not_found");
const CONFLICT: Problem = Problem(409, "conflict");
const ALREADY_STORED: Problem = Problem(409, "already_stored");
const TOO_LARGE: Problem = Problem(413, "body_too_large");
const INVALID_MEDIA: Problem = Problem(422, "invalid_media");
const UNAVAILABLE: Problem = Problem(503, "unavailable");

pub(crate) async fn dispatch(mut req: Request, env: &Env) -> worker::Result<Response> {
    let target = crate::ingest_session_stage_policy::worker::database_target(env);
    let admitted = match target {
        Some(target) if target == &PRODUCTION_TARGET => req
            .url()
            .ok()
            .is_some_and(|url| url.origin().ascii_serialization() == "https://nntune.com"),
        Some(_) => true,
        None => false,
    };
    let result = if admitted {
        handle(&mut req, env).await
    } else {
        Err(NOT_FOUND)
    };
    let (status, body) = match result {
        Ok(result) => result,
        Err(Problem(status, error)) => (status, json!({ "error": error })),
    };
    let mut response = Response::from_json(&body)?.with_status(status);
    response.headers_mut().set("cache-control", "no-store")?;
    Ok(response)
}

async fn handle(req: &mut Request, env: &Env) -> Result<(u16, Value), Problem> {
    let url = req.url().map_err(|_| INVALID)?;
    if url.scheme() != "https" || url.query().is_some() || url.fragment().is_some() {
        return Err(INVALID);
    }
    let route = Route::parse(req.method().as_ref(), &req.path()).ok_or(NOT_FOUND)?;
    let auth_header = Zeroizing::new(
        req.headers()
            .get("authorization")
            .map_err(|_| UNAUTHENTICATED)?
            .ok_or(UNAUTHENTICATED)?,
    );
    let bearer = native_rest::extract_bearer_key(Some(&auth_header))
        .ok()
        .filter(|key| native_rest::is_plausible_credential_shape(key))
        .ok_or(UNAUTHENTICATED)?;
    let runtime = StageRuntime::from_env(env).ok_or(UNAVAILABLE)?;
    let credential = runtime.credential(bearer).ok_or(UNAUTHENTICATED)?;
    let reader = StageRuntime::connect_reader(env)
        .await
        .map_err(|_| UNAVAILABLE)?;
    let current = runtime
        .read_authority(&reader, credential)
        .await
        .map_err(|_| UNAVAILABLE)?
        .ok_or(UNAUTHENTICATED)?;
    let peers = [runtime.pepper()];
    let now = now_millis() / 1000;
    if now >= current.record.expires_at {
        return Err(UNAUTHENTICATED);
    }
    native_rest::authorize(
        &current.record,
        bearer,
        Scope::IngestSubmit,
        now,
        &current.record.user_id,
        &peers,
    )
    .map_err(credential_error)?;
    let body = with_deadline(
        async { Ok(collect_worker_body(req, route.body_cap()).await) },
        10_000,
        UNAVAILABLE,
    )
    .await?;
    let body = match body {
        CollectedBody::Complete(body) => body,
        CollectedBody::Oversized => return Err(TOO_LARGE),
        CollectedBody::TransportFailure => return Err(INVALID),
    };
    if !body.is_empty()
        && req
            .headers()
            .get("content-type")
            .map_err(|_| INVALID)?
            .as_deref()
            != Some("application/json")
    {
        return Err(INVALID);
    }
    let operation = route.decode(&body).map_err(|error| match error {
        WireError::Invalid => INVALID,
        WireError::TooLarge => TOO_LARGE,
    })?;
    let auth = Authorization {
        record: &current.record,
        bearer,
        peppers: &peers,
        grant: &current.grant,
    };
    let mut writer = StageRuntime::connect_writer(env)
        .await
        .map_err(|_| UNAVAILABLE)?;
    operate(&mut writer, req, env, &runtime, auth, &reader, operation).await
}

async fn operate(
    writer: &mut Client,
    req: &Request,
    env: &Env,
    runtime: &StageRuntime,
    auth: Authorization<'_>,
    reader: &Client,
    operation: Operation,
) -> Result<(u16, Value), Problem> {
    let scoped = runtime.scope();
    let reload = async |id: &str| runtime.read_authority(reader, id).await;
    let scope = |session| PartScope {
        environment: scoped.environment,
        library: scoped.library,
        session,
    };
    let status_of = async |client: &Client, session| {
        with_deadline(
            async {
                status(client, auth, &scope(session))
                    .await
                    .map_err(lifecycle)
            },
            AUTHORITY_TIMEOUT_MS,
            UNAVAILABLE,
        )
        .await
    };
    match operation {
        Operation::Create(source) => {
            if source.library_id != scoped.library {
                return Err(FORBIDDEN);
            }
            let request = source.request().map_err(|_| INVALID)?;
            let key = req
                .headers()
                .get("idempotency-key")
                .map_err(|_| INVALID)?
                .ok_or(INVALID)?;
            crate::ingest_session_request::replay(
                &key,
                &request.fingerprint().map_err(|_| INVALID)?,
                None,
            )
            .map_err(|_| INVALID)?;
            let root = StageRuntime::root(env).ok_or(UNAVAILABLE)?;
            match create(writer, auth, &scoped, &request, &key, &root, reload)
                .await
                .map_err(upload)?
            {
                CreateResult::Replay(id) => {
                    Ok((200, status_json(id, status_of(writer, id).await?)))
                }
                CreateResult::New(created) => {
                    let created = *created;
                    let id = created.context.identities[3];
                    let header = native_rest::lowercase_hex(&created.context.header);
                    let geometry =
                        DigestGeometry::new(created.context.plaintext_len).ok_or(UNAVAILABLE)?;
                    let status = status_of(writer, id).await?;
                    if status.state != State::Active {
                        return Err(CONFLICT);
                    }
                    let key = created.into_file_key();
                    let file_key = Zeroizing::new(native_rest::lowercase_hex(key.expose_secret()));
                    let mut body = status_json(id, status);
                    body["ciphertext_bytes"] = geometry.sealed_len().into();
                    body["part_count"] =
                        geometry.sealed_len().div_ceil(CIPHERTEXT_PART_BYTES).into();
                    body["media_header"] = header.into();
                    body["file_key"] = file_key.as_str().into();
                    Ok((201, body))
                }
            }
        }
        Operation::Status(id) => Ok((200, status_json(id, status_of(writer, id).await?))),
        Operation::Abort(id) => {
            let result = abort(writer, auth, &scope(id), reload)
                .await
                .map_err(lifecycle)?;
            Ok((200, status_json(id, result)))
        }
        Operation::Part(id, number, checksum) => {
            let (sender, _) = runtime.sender(env).ok_or(UNAVAILABLE)?;
            let commitment = PartCommitment { number, checksum };
            let cutoff = register(writer, auth, &scope(id), &commitment, &reload)
                .await
                .map_err(part_error)?;
            let intent = load_upload(writer, auth, &scoped, id, &reload)
                .await
                .map_err(part_error)?;
            let sender = sender.with_media_address(&intent.record, &intent.plaintext_sha256);
            let [_, _, _, object, generation, _] = intent.context.identities;
            let key = format!("media/{}/{}", uuid_text(object), uuid_text(generation));
            let cutoff = UNIX_EPOCH
                .checked_add(Duration::from_secs(cutoff.min(intent.expires_at)))
                .ok_or(UNAVAILABLE)?;
            let target = sender
                .open_upload(
                    writer,
                    &intent.completion_scope(),
                    &intent.lease,
                    &intent.context,
                    &key,
                    cutoff,
                )
                .await
                .map_err(|_| UNAVAILABLE)?;
            let checksum = STANDARD.encode(checksum);
            let part = sender
                .presign_part(&target, number, &checksum, cutoff)
                .ok_or(UNAVAILABLE)?;
            confirm_delivery(
                writer,
                auth,
                &scope(id),
                &commitment,
                part.expires_at,
                reload,
            )
            .await
            .map_err(part_error)?;
            Ok((
                200,
                json!({ "url": part.url, "expires_at": part.expires_at, "headers": {
                "content-length": part.ciphertext_bytes.to_string(), "x-amz-checksum-sha256": checksum,
            } }),
            ))
        }
        Operation::Complete(id, body) => {
            let request = body.source.request().map_err(|_| INVALID)?;
            if body.source.library_id != scoped.library {
                return Err(FORBIDDEN);
            }
            let receipt = CompleteRequest::new(&body).map_err(|_| INVALID)?;
            let state = status_of(writer, id).await?;
            if state.state == State::Completed {
                receipt
                    .verify_completed(writer, auth, &scope(id))
                    .await
                    .map_err(upload)?;
                return Ok((200, status_json(id, state)));
            }
            if state.state != State::Active {
                return Err(CONFLICT);
            }
            let intent = load_upload(writer, auth, &scoped, id, &reload)
                .await
                .map_err(part_error)?;
            let (sender, bucket) = runtime.sender(env).ok_or(UNAVAILABLE)?;
            let sender = sender.with_media_address(&intent.record, &intent.plaintext_sha256);
            let root = StageRuntime::root(env).ok_or(UNAVAILABLE)?;
            let retain_until =
                i64::try_from(now_millis() / 1000 + 86_400).map_err(|_| UNAVAILABLE)?;
            let storage = CompleteStorage {
                sender: &sender,
                root: &root,
                bucket: &bucket,
                retain_until,
            };
            let completed =
                complete_active(writer, auth, &intent, &request, &receipt, &storage, reload).await;
            // Only a caller whose bytes passed the readback gets this far.
            if matches!(completed, Err(CompletionError::Publish(_)))
                && already_stored(writer, &intent).await.map_err(upload)?
            {
                return Err(ALREADY_STORED);
            }
            completed.map_err(|error| match error {
                CompletionError::Upload(error) => upload(error),
                CompletionError::Publish(_) => upload(UploadError::Unconfirmed),
                CompletionError::Authentication | CompletionError::InvalidMedia => INVALID_MEDIA,
            })?;
            Ok((200, status_json(id, status_of(writer, id).await?)))
        }
    }
}

fn status_json(id: [u8; 16], status: Status) -> Value {
    let mut session = uuid_text(id);
    for boundary in [20, 16, 12, 8] {
        session.insert(boundary, '-')
    }
    json!({ "session_id": session, "state": status.state, "expires_at": status.expires_at })
}

fn upload(error: UploadError) -> Problem {
    match error {
        UploadError::Refused => CONFLICT,
        UploadError::Unconfirmed => UNAVAILABLE,
    }
}

fn lifecycle(error: LifecycleError) -> Problem {
    match error {
        LifecycleError::Forbidden => FORBIDDEN,
        LifecycleError::Missing => NOT_FOUND,
        LifecycleError::Conflict => CONFLICT,
        LifecycleError::Unconfirmed => UNAVAILABLE,
    }
}

fn part_error(error: PartError) -> Problem {
    match error {
        PartError::Authority(error) => credential_error(error),
        PartError::NotFound => NOT_FOUND,
        PartError::Refused => INVALID,
        PartError::Conflict => CONFLICT,
        PartError::Unconfirmed => UNAVAILABLE,
    }
}

fn credential_error(error: CredentialError) -> Problem {
    match error {
        CredentialError::Unauthenticated => UNAUTHENTICATED,
        CredentialError::Forbidden => FORBIDDEN,
        CredentialError::RandomnessUnavailable => UNAVAILABLE,
    }
}
