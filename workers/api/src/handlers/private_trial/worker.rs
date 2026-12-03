//! Worker-only adapter for the synthetic trial target.

use nntune_core::media_envelope::EnvelopeContext;
use nntune_ingest::{
    digest_candidate_store::CandidateIntent,
    matching::{
        admin_publish_match::{release_lookup, CompleteReleaseCandidates, FileNumbering},
        MbSearchHit,
    },
    multipart::{
        s3_completion::{
            S3CompletionSender, PRIVATE_TRIAL_FIXTURE_BUCKET, PRIVATE_TRIAL_KOFRA_BUCKET,
        },
        session_outcome::CompletionScope,
    },
};
use serde::Deserialize;
use std::{
    cell::Cell,
    time::{Duration, UNIX_EPOCH},
};
use worker::{Env, Method, Request as WorkerRequest, WorkerVersionMetadata};
use zeroize::Zeroizing;

use crate::{
    handlers,
    ingest_session_auth::Job,
    ingest_session_caller::{Authorization, PreparedUpload},
    ingest_session_request::Request,
    logging::Level,
    native_rest::Pepper,
    storage_digest_read::uuid_text,
    worker_entry::{emit_record, now_millis, private_browser_worker::hex, with_deadline},
};

use super::super::{
    production_smoke_deadline, PRODUCTION_ORIGIN, PRODUCTION_SMOKE_BUCKET, STAGING_ORIGIN,
};
use super::super::{
    registered::registered_header,
    registration::{
        authorize_enrollment, connect_stage_role, connect_stage_role_with_phase, load_authority,
        Enrollment, IdentityProbeError,
    },
};
use super::{
    CommittedPublication, Fixture, MatchEvidence, Permit, Target,
    TrialError::{self, Refused, Unconfirmed},
};

const BINDINGS: [&str; 4] = [
    "PRIVATE_TRIAL_UPLOAD_DB",
    "PRIVATE_TRIAL_AUTH_DB",
    "PRIVATE_TRIAL_PUBLISH_DB",
    "PRIVATE_TRIAL_ENROLL_DB",
];
pub(crate) const APP_BINDING: &str = "PRIVATE_TRIAL_APP_DB";
pub(crate) const APP_ROLE: &str = "nntune_trial_app";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Selection {
    invite_id: i64,
    job_id: String,
    session_id: String,
    object_id: String,
    generation_id: String,
    map_id: String,
    credential_id: String,
    title: String,
    release_mbid: String,
    #[serde(skip)]
    fixture: Fixture,
    #[serde(skip)]
    origin: &'static str,
}

fn var(env: &Env, name: &str) -> Option<String> {
    Some(env.var(name).ok()?.to_string())
}

pub(crate) fn smoke_probe_version(env: &Env, requested_scope: Option<&str>) -> Option<String> {
    let scope = var(env, "PRIVATE_PRODUCTION_SMOKE_SCOPE")?;
    if Some(scope.as_str()) != requested_scope || production_smoke_deadline(env).is_none() {
        return None;
    }
    let version = env
        .get_binding::<WorkerVersionMetadata>("PRIVATE_PRODUCTION_SMOKE_VERSION")
        .ok()?
        .id();
    crate::meter_sink::is_uuid_shaped(&version).then_some(version)
}

fn secret(env: &Env, name: &str) -> Result<Zeroizing<String>, TrialError> {
    env.secret(name)
        .map(|value| Zeroizing::new(value.to_string()))
        .map_err(|_| Unconfirmed)
}

pub(crate) fn upload_storage(
    env: &Env,
) -> Result<(&'static str, [Zeroizing<String>; 2]), TrialError> {
    let (bucket, access_key, secret_key) =
        if var(env, "PRIVATE_PLAYBACK_S3_ENV_CREDENTIALS").as_deref() == Some("true") {
            (
                if production_smoke_deadline(env).is_some() {
                    PRODUCTION_SMOKE_BUCKET
                } else {
                    PRIVATE_TRIAL_KOFRA_BUCKET
                },
                "PRIVATE_TRIAL_S3_ENV_ACCESS_KEY_ID",
                "PRIVATE_TRIAL_S3_ENV_SECRET_ACCESS_KEY",
            )
        } else {
            (
                PRIVATE_TRIAL_FIXTURE_BUCKET,
                "PRIVATE_TRIAL_S3_ACCESS_KEY_ID",
                "PRIVATE_TRIAL_S3_SECRET_ACCESS_KEY",
            )
        };
    if var(env, "PRIVATE_PLAYBACK_S3_BUCKET").as_deref() != Some(bucket) {
        return Err(Refused);
    }
    Ok((bucket, [secret(env, access_key)?, secret(env, secret_key)?]))
}

fn uuid(raw: &str) -> Option<[u8; 16]> {
    if !crate::meter_sink::is_uuid_shaped(raw) {
        return None;
    }
    let id = hex(&raw.replace('-', ""))?;
    (id[6] >> 4 == 4 && id[8] >> 6 == 2).then_some(id)
}

pub(crate) fn selected(env: &Env) -> Option<Selection> {
    let origin = if production_smoke_deadline(env).is_some() {
        PRODUCTION_ORIGIN
    } else if var(env, "SUBSONIC_MEASUREMENT_STAGE").as_deref() == Some("staging") {
        STAGING_ORIGIN
    } else {
        return None;
    };
    if var(env, "PRIVATE_TRIAL_UPLOAD_ENABLED").as_deref() != Some("true")
        || var(env, "PRIVATE_PLAYBACK_ENABLED").as_deref() != Some("true")
    {
        return None;
    }
    let raw = secret(env, "PRIVATE_TRIAL_UPLOAD_TARGET")
        .ok()
        .filter(|value| value.len() <= 2_048)?;
    let fixture = match var(env, "PRIVATE_TRIAL_COMPANION_UPLOAD").as_deref() {
        None | Some("false") => Fixture::ToneA,
        Some("true") => Fixture::ToneB,
        _ => return None,
    };
    serde_json::from_str::<Selection>(&raw)
        .ok()
        .filter(|target| (1..=64).contains(&target.credential_id.len()))
        .map(|mut target| {
            target.fixture = fixture;
            target.origin = origin;
            target
        })
}

impl Selection {
    pub(crate) fn target(&self) -> Target<'_> {
        Target {
            invite_id: self.invite_id,
            job_id: &self.job_id,
            fixture: self.fixture,
            origin: self.origin,
        }
    }

    pub(crate) async fn run(
        &self,
        env: &Env,
        permit: Permit<'_>,
        body: &[u8],
    ) -> Result<CommittedPublication, TrialError> {
        let step_up_end = permit
            .actor
            .created_at
            .saturating_add(crate::session::PRIVILEGE_REAUTH_WINDOW_SECS + 1);
        let cutoff = permit
            .policy
            .expires_at
            .min(permit.actor.expires_at)
            .min(step_up_end);
        let until = UNIX_EPOCH
            .checked_add(Duration::from_secs(cutoff))
            .ok_or(Refused)?;
        let retain = i64::try_from(permit.policy.expires_at).map_err(|_| Refused)?;
        let scope = |name| uuid(&var(env, name)?);
        let environment = scope("PRIVATE_PLAYBACK_ENVIRONMENT").ok_or(Unconfirmed)?;
        let library = scope("PRIVATE_PLAYBACK_LIBRARY").ok_or(Unconfirmed)?;
        let configuration = scope("PRIVATE_PLAYBACK_S3_CONFIGURATION").ok_or(Unconfirmed)?;
        let root_version = scope("PRIVATE_PLAYBACK_ROOT_VERSION").ok_or(Unconfirmed)?;
        if permit
            .policy
            .library_scope
            .as_ref()
            .is_none_or(|scope| !scope.matches(environment, library))
        {
            return Err(Refused);
        }
        let (bucket, [access_key, secret_key]) = upload_storage(env)?;
        let root = secret(env, "PRIVATE_PLAYBACK_ROOT_KEY")?;
        let root = Zeroizing::new(hex::<32>(&root).ok_or(Unconfirmed)?);
        let bearer = secret(env, "PRIVATE_TRIAL_UPLOAD_BEARER")?;
        let pepper = secret(env, "PRIVATE_TRIAL_UPLOAD_PEPPER")?;
        let version = secret(env, "PRIVATE_TRIAL_UPLOAD_PEPPER_VERSION")?
            .parse()
            .ok()
            .ok_or(Unconfirmed)?;
        let peppers = [Pepper {
            version,
            bytes: pepper.as_bytes(),
        }];
        let sender = S3CompletionSender::new(
            configuration,
            bucket.into(),
            &var(env, "PRIVATE_TRIAL_S3_ENDPOINT").ok_or(Unconfirmed)?,
            var(env, "PRIVATE_TRIAL_S3_REGION").ok_or(Unconfirmed)?,
            access_key.to_string(),
            secret_key.to_string(),
        )
        .map_err(|_| Unconfirmed)?;
        let bindings = BINDINGS;
        let roles = bindings
            .iter()
            .map(|name| secret(env, &format!("{name}_ROLE")))
            .collect::<Result<Vec<_>, _>>()?;
        if roles
            .iter()
            .map(|r| r.as_str())
            .collect::<std::collections::HashSet<_>>()
            .len()
            != roles.len()
        {
            return Err(Refused);
        }
        let mut writer = connect_stage_role(env, bindings[0], &roles[0]).await?;
        let reader = connect_stage_role(env, bindings[1], &roles[1]).await?;
        let mut publisher = connect_stage_role(env, bindings[2], &roles[2]).await?;
        permit.preflight(&mut publisher).await?;
        let session = uuid_text(uuid(&self.session_id).ok_or(Refused)?);
        let object = uuid(&self.object_id).ok_or(Refused)?;
        let generation = uuid(&self.generation_id).ok_or(Refused)?;
        let map = uuid(&self.map_id).ok_or(Refused)?;
        let request = Request {
            file_bytes: self.fixture.bytes() as u64,
            content_sha256: permit.digest,
            title: "Synthetic trial tone",
            artist: "NNTune",
            album: Some(&self.title),
        };
        let fingerprint = request.fingerprint().map_err(|_| Refused)?;
        let actor = permit.actor.user_id.clone();
        let actor = actor.as_str();
        let upload_scope = CompletionScope {
            environment,
            library,
            principal: actor,
            session: &session,
            fingerprint: fingerprint.bytes(),
            seal: generation,
            revision: 0,
            offset: 0,
        };
        let job = Job {
            id: &session,
            owner_id: actor,
            environment: &uuid_text(environment),
            library_id: &uuid_text(library),
        };

        let identities = [environment, library, object, generation, configuration];
        authorize_enrollment(
            &reader,
            &self.credential_id,
            &upload_scope,
            &bearer,
            &peppers,
            now_millis() / 1000,
        )
        .await?;
        let (header, sealed) = if let Some(header) =
            registered_header(&writer, &upload_scope, identities, map, &self.job_id).await?
        {
            (header, None)
        } else {
            let mirror = self.mirror(env)?;
            let mut registrar = connect_stage_role(env, bindings[3], &roles[3]).await?;
            let enrollment = Enrollment {
                session: &session,
                job: &self.job_id,
                actor,
                fingerprint: fingerprint.bytes(),
                fixture: self.fixture,
            };
            let fixture = enrollment
                .register(&mut registrar, body, identities, map, root_version, &root)
                .await?;
            (fixture.context.header, Some((fixture, mirror)))
        };
        let current = load_authority(&reader, &self.credential_id, &upload_scope)
            .await
            .map_err(|_| Unconfirmed)?
            .ok_or(Refused)?;
        let auth = Authorization {
            record: &current.record,
            grant: &current.grant,
            bearer: &bearer,
            peppers: &peppers,
        };
        let context = EnvelopeContext {
            identities: [
                root_version,
                environment,
                library,
                object,
                generation,
                configuration,
            ],
            plaintext_len: self.fixture.bytes() as u64,
            header,
        };
        let intent = CandidateIntent {
            identities,
            plaintext_len: context.plaintext_len,
            map_id: map,
            header,
            reservation_generation: sealed
                .as_ref()
                .map_or(1, |(f, _)| f.intent.reservation_generation),
        };
        let prepared = PreparedUpload {
            scope: upload_scope,
            job: &job,
            request: &request,
            context: &context,
            intent: &intent,
        };
        let reload =
            async |id: &str, scope: &CompletionScope<'_>| load_authority(&reader, id, scope).await;
        let Some((fixture, mirror)) = sealed else {
            return permit
                .replay(&mut publisher, &mut writer, bucket, auth, prepared, reload)
                .await;
        };
        let sender = sender.with_media_address(&fixture.record, &permit.digest);
        let lookup = release_lookup(&self.title).map_err(|_| Refused)?;
        let recordings = serde_json::json!({
            "release_mbid": mirror.release_mbid, "recordings": mirror.recordings
        })
        .to_string();
        let evidence = MatchEvidence {
            query: &self.title,
            candidates: Some(CompleteReleaseCandidates {
                lookup: &lookup,
                hits: mirror.exact_title_candidates,
            }),
            recordings: (200, &recordings),
            numbering: FileNumbering {
                disc: Some("1"),
                track: Some("1"),
            },
        };
        fixture
            .send(
                &mut writer,
                auth,
                prepared,
                &sender,
                bucket,
                &root,
                until,
                retain,
                reload,
                async |writer, committed| {
                    permit
                        .publish(
                            &mut publisher,
                            writer,
                            auth,
                            prepared,
                            committed,
                            evidence,
                            reload,
                        )
                        .await
                },
            )
            .await
    }
    fn mirror(&self, env: &Env) -> Result<MirrorEvidence, TrialError> {
        let verified = secret(env, "PRIVATE_TRIAL_MIRROR_EVIDENCE")?;
        if verified.len() > 16_384 {
            return Err(Unconfirmed);
        }
        let result: MirrorEvidence = serde_json::from_str(&verified).map_err(|_| Unconfirmed)?;
        if result.release_mbid != self.release_mbid || result.title != self.title {
            return Err(Refused);
        }
        Ok(result)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct MirrorEvidence {
    release_mbid: String,
    title: String,
    exact_title_candidates: Vec<MbSearchHit>,
    recordings: Vec<serde_json::Value>,
}
pub(crate) const IDENTITY_PATH: &str = "/v1/admin/private-trial/db-identity";

pub(crate) async fn probe_identity(
    req: &WorkerRequest,
    env: &Env,
    build_sha: &str,
    trace_id: &str,
) -> handlers::Response {
    let bindings = match var(env, "PRIVATE_TRIAL_IDENTITY_MODE").as_deref() {
        Some("upload") => &BINDINGS[..1],
        Some("all") => &BINDINGS[..],
        Some("app") => &[APP_BINDING],
        _ => return handlers::not_found(),
    };
    let authorized = crate::subsonic_measurement::authorized_runner(
        req.inner(),
        env,
        now_millis() / 1000,
        "PRIVATE_TRIAL_IDENTITY_RUNNER",
    );
    if req.method() != Method::Post
        || !req.url().is_ok_and(|url| {
            url.as_str() == "https://staging.nntune.com/v1/admin/private-trial/db-identity"
        })
        || ["PRIVATE_TRIAL_UPLOAD_ENABLED", "PRIVATE_PLAYBACK_ENABLED"]
            .iter()
            .any(|name| !matches!(var(env, name).as_deref(), None | Some("false")))
        || authorized.is_none()
    {
        return handlers::not_found();
    }
    let phase = Cell::new("version_metadata");
    let failure = |binding: Option<&str>, error: IdentityProbeError| {
        let diagnostic = serde_json::json!({
            "binding": binding, "phase": phase.get(), "error_class": error.class,
            "sqlstate": error.sqlstate,
        });
        let mut fields = diagnostic.clone();
        fields["build_sha"] = serde_json::json!(build_sha);
        let _ = emit_record(
            Level::Warn,
            "api.private_trial.identity_failed",
            trace_id,
            fields,
        );
        handlers::json_response(
            503,
            serde_json::json!({
                "code": "service_unavailable", "message": "service unavailable", "retryable": true,
                "build_sha": build_sha, "diagnostic": diagnostic,
            }),
        )
    };
    let Ok(version) = env.get_binding::<WorkerVersionMetadata>("PRIVATE_TRIAL_IDENTITY_VERSION")
    else {
        return failure(None, IdentityProbeError::new("missing_or_invalid_binding"));
    };
    let mut rows = Vec::with_capacity(bindings.len());
    for &binding in bindings {
        phase.set("role_env");
        match with_deadline(
            read_identity(env, binding, &phase),
            4_000,
            IdentityProbeError::new("deadline"),
        )
        .await
        {
            Ok(row) => rows.push((binding, row)),
            Err(error) => return failure(Some(binding), error),
        }
    }
    handlers::json_response(
        200,
        serde_json::json!({"build_sha": build_sha, "version_id": version.id(), "rows": rows}),
    )
}

async fn read_identity(
    env: &Env,
    binding: &str,
    phase: &Cell<&'static str>,
) -> Result<serde_json::Value, IdentityProbeError> {
    let role = if binding == APP_BINDING {
        Zeroizing::new(APP_ROLE.to_owned())
    } else {
        secret(env, &format!("{binding}_ROLE"))
            .ok()
            .filter(|role| !role.is_empty())
            .ok_or(IdentityProbeError::new("missing_or_invalid_binding"))?
    };
    let mut client = connect_stage_role_with_phase(env, binding, &role, None, phase).await?;
    phase.set("identity_begin");
    let tx = client.build_transaction().read_only(true);
    let tx = tx.start().await?;
    phase.set("identity_query");
    let row = tx
        .query_typed_one(include_str!("identity.sql"), &[])
        .await?;
    let ledger = if binding == APP_BINDING {
        Some(
            tx.query_typed_one(include_str!("app_identity_ledger.sql"), &[])
                .await?,
        )
    } else {
        None
    };
    phase.set("identity_rollback");
    tx.rollback().await?;
    phase.set("identity_decode");
    let json: &str = row.try_get(0)?;
    let parse = |raw: &str| {
        serde_json::from_str::<serde_json::Value>(raw)
            .map_err(|_| IdentityProbeError::new("invalid_identity"))
    };
    let identity: serde_json::Value = parse(json)?;
    if let Some(ledger) = ledger {
        let json: &str = ledger.try_get(0)?;
        let ledger: serde_json::Value = parse(json)?;
        return Ok(serde_json::json!({"identity": identity, "ledger": ledger}));
    }
    Ok(identity)
}
