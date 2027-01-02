use serde::Deserialize;
use subtle::ConstantTimeEq as _;

use crate::{ingest_session_http::uuid, native_rest::credential_hmac};

const MAX_POLICY_BYTES: usize = 4096;
const MAX_CREDENTIALS: usize = 16;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WirePolicy {
    environment: String,
    library: String,
    configuration: String,
    root_version: String,
    credentials: Vec<CredentialGrant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialGrant {
    id: String,
    hmac_sha256: String,
}

pub(crate) struct StagePolicy {
    pub environment: [u8; 16],
    pub library: [u8; 16],
    pub configuration: [u8; 16],
    pub root_version: [u8; 16],
    credentials: Vec<CredentialGrant>,
}

impl StagePolicy {
    pub fn parse(raw: &str) -> Option<Self> {
        if raw.len() > MAX_POLICY_BYTES || !raw.trim_start().starts_with('{') {
            return None;
        }
        let config: WirePolicy = serde_json::from_str(raw).ok()?;
        if !(1..=MAX_CREDENTIALS).contains(&config.credentials.len())
            || config.credentials.iter().any(|grant| {
                !(1..=64).contains(&grant.id.len())
                    || !grant
                        .id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
                    || grant.hmac_sha256.len() != 64
                    || !grant
                        .hmac_sha256
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
        {
            return None;
        }
        for (index, current) in config.credentials.iter().enumerate() {
            if config.credentials[..index]
                .iter()
                .any(|other| other.id == current.id || other.hmac_sha256 == current.hmac_sha256)
            {
                return None;
            }
        }
        Some(Self {
            environment: uuid(&config.environment)?,
            library: uuid(&config.library)?,
            configuration: uuid(&config.configuration)?,
            root_version: uuid(&config.root_version)?,
            credentials: config.credentials,
        })
    }

    pub fn credential(&self, bearer: &str, pepper: &[u8]) -> Option<&str> {
        let presented = credential_hmac(bearer, pepper);
        let mut admitted = None;
        for candidate in &self.credentials {
            if bool::from(presented.as_bytes().ct_eq(candidate.hmac_sha256.as_bytes())) {
                admitted = Some(candidate.id.as_str());
            }
        }
        admitted
    }

    #[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
    fn admits_production_fulfilment(
        &self,
        playback: Option<&str>,
        source_audio: Option<&str>,
        pins: [Option<&str>; 4],
        ingest_root: &[u8; 32],
        playback_root: &[u8; 32],
    ) -> bool {
        playback == Some("true")
            && source_audio == Some("1")
            && pins
                .into_iter()
                .zip([
                    self.environment,
                    self.library,
                    self.configuration,
                    self.root_version,
                ])
                .all(|(value, pin)| value.and_then(uuid) == Some(pin))
            && bool::from(ingest_root.ct_eq(playback_root))
    }
}

/// Why a stage role could not be connected.
#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleConnectError {
    /// The database accepted the role's login, then gave no answer before the deadline.
    Busy,
    /// Anything else, including a timeout before the login was accepted.
    Setup,
}

#[cfg(any(test, all(target_arch = "wasm32", feature = "encrypted-upload-caller")))]
impl RoleConnectError {
    /// Only a login the database accepted proves the binding, credentials and role are
    /// right, so only a deadline after it is temporary. A refusal at login, such as
    /// too many connections for the role, can also come from the role's own setup.
    pub fn from_probe(class: &str, phase: &str) -> Self {
        if class == "deadline" && phase == "role_query" {
            Self::Busy
        } else {
            Self::Setup
        }
    }
}

#[cfg(test)]
#[path = "../tests/fixtures/ingest_session_stage_policy.rs"]
mod tests;

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub mod worker {
    use nntune_core::s3_kofra::KofraPin;
    use nntune_ingest::multipart::s3_completion::S3CompletionSender;
    use tokio_postgres::{types::Type, Client};
    use worker::Env;
    use zeroize::Zeroizing;

    use super::{RoleConnectError, StagePolicy};
    use nntune_core::s3_storage_prefix::StoragePrefix;

    use crate::{
        handlers::{private_trial::registration::connect_role_in_database, StoreError},
        ingest_session_auth::{Action, Grant},
        ingest_session_caller::{CurrentAuthorization, AUTHORITY_TIMEOUT_MS},
        ingest_session_http::{Arming, DatabaseTarget, PRODUCTION_TARGET},
        ingest_session_key::CreateScope,
        native_rest::Pepper,
        storage_digest_read::uuid_text,
        worker_entry::{
            native_credential_from_row, private_browser_worker::hex, with_deadline,
            NATIVE_REST_COLUMNS,
        },
    };

    pub struct StageRuntime {
        policy: StagePolicy,
        pepper: Zeroizing<Vec<u8>>,
        pepper_version: u32,
    }

    impl StageRuntime {
        pub fn from_env(env: &Env) -> Option<Self> {
            Self::with_policy(env, "PROGRAMMATIC_INGEST_POLICY")
        }

        fn with_policy(env: &Env, policy_name: &str) -> Option<Self> {
            let policy = StagePolicy::parse(&secret(env, policy_name)?)?;
            let pepper = Zeroizing::new(
                crate::b64::decode(&secret(env, "NATIVE_REST_PEPPER_BASE64")?).ok()?,
            );
            if !(crate::session::MIN_SECRET_LEN..=256).contains(&pepper.len()) {
                return None;
            }
            let pepper_version = var(env, "NATIVE_REST_PEPPER_VERSION")
                .or_else(|| secret(env, "NATIVE_REST_PEPPER_VERSION").map(|raw| raw.to_string()))?
                .parse()
                .ok()?;
            Some(Self {
                policy,
                pepper,
                pepper_version,
            })
        }

        pub(crate) fn for_fulfilment(env: &Env, target: &DatabaseTarget) -> Option<Self> {
            if target != &PRODUCTION_TARGET {
                return Self::from_env(env);
            }
            let runtime = Self::with_policy(env, "REQUEST_FULFILMENT_INGEST_POLICY")?;
            let pins = [
                "PRIVATE_PLAYBACK_ENVIRONMENT",
                "PRIVATE_PLAYBACK_LIBRARY",
                "PRIVATE_PLAYBACK_S3_CONFIGURATION",
                "PRIVATE_PLAYBACK_ROOT_VERSION",
            ]
            .map(|name| var(env, name));
            let ingest_root = Self::root(env)?;
            let playback_root =
                Zeroizing::new(hex::<32>(&secret(env, "PRIVATE_PLAYBACK_ROOT_KEY")?)?);
            runtime
                .policy
                .admits_production_fulfilment(
                    var(env, "PRIVATE_PLAYBACK_ENABLED").as_deref(),
                    var(env, "REQUEST_FULFILMENT_SOURCE_AUDIO").as_deref(),
                    pins.each_ref().map(Option::as_deref),
                    &ingest_root,
                    &playback_root,
                )
                .then_some(runtime)
        }

        pub fn credential(&self, bearer: &str) -> Option<&str> {
            self.policy.credential(bearer, &self.pepper)
        }

        pub fn scope(&self) -> CreateScope {
            CreateScope {
                environment: self.policy.environment,
                library: self.policy.library,
                configuration: self.policy.configuration,
                root_version: self.policy.root_version,
            }
        }

        pub fn pepper(&self) -> Pepper<'_> {
            Pepper {
                version: self.pepper_version,
                bytes: &self.pepper,
            }
        }

        pub async fn connect_reader(env: &Env) -> Result<Client, RoleConnectError> {
            let target = database_target(env).ok_or(RoleConnectError::Setup)?;
            let binding = target.binding("PROGRAMMATIC_INGEST_AUTH_DB");
            connect_role(env, binding, &target.reader, &target).await
        }

        pub async fn connect_writer(env: &Env) -> Result<Client, RoleConnectError> {
            let target = database_target(env).ok_or(RoleConnectError::Setup)?;
            let binding = target.binding("PROGRAMMATIC_INGEST_WRITER_DB");
            connect_role(env, binding, &target.writer, &target).await
        }

        pub(crate) async fn connect_fulfilment_writer(
            env: &Env,
            target: &DatabaseTarget,
            bucket: &str,
        ) -> Result<Client, RoleConnectError> {
            let role = target
                .fulfilment_writer(bucket)
                .ok_or(RoleConnectError::Setup)?;
            let binding = target.binding("REQUEST_FULFILMENT_INGEST_DB");
            connect_role(env, binding, role, target).await
        }

        pub async fn read_authority(
            &self,
            reader: &Client,
            credential: &str,
        ) -> Result<Option<CurrentAuthorization>, StoreError> {
            if !self
                .policy
                .credentials
                .iter()
                .any(|grant| grant.id == credential)
            {
                return Ok(None);
            }
            let query = format!(
                "SELECT {NATIVE_REST_COLUMNS} FROM public.native_rest_credentials WHERE id = $1"
            );
            let row = with_deadline(
                async {
                    reader
                        .query_typed_opt(&query, &[(&credential, Type::TEXT)])
                        .await
                        .map_err(|_| StoreError)
                },
                AUTHORITY_TIMEOUT_MS,
                StoreError,
            )
            .await?;
            row.map(|row| {
                let record = native_credential_from_row(&row)?.record;
                let grant = Grant {
                    credential_id: record.id.clone(),
                    environment: uuid_text(self.policy.environment),
                    library_id: uuid_text(self.policy.library),
                    actions: vec![
                        Action::Create,
                        Action::Status,
                        Action::Abort,
                        Action::Upload,
                    ],
                };
                Ok(CurrentAuthorization { record, grant })
            })
            .transpose()
        }

        pub fn sender(&self, env: &Env) -> Option<(S3CompletionSender, String)> {
            let bucket = var(env, "PROGRAMMATIC_INGEST_S3_BUCKET")?;
            let prefix = if KofraPin::bucket(&bucket) {
                "KOFRA_S3_RW"
            } else {
                "PROGRAMMATIC_INGEST_S3"
            };
            let sender = S3CompletionSender::new(
                self.policy.configuration,
                bucket.clone(),
                &var(env, "PROGRAMMATIC_INGEST_S3_ORIGIN")?,
                var(env, "PROGRAMMATIC_INGEST_S3_REGION")?,
                secret(env, &format!("{prefix}_ACCESS_KEY_ID"))?.to_string(),
                secret(env, &format!("{prefix}_SECRET_ACCESS_KEY"))?.to_string(),
            )
            .ok()?
            .with_storage(match database_target(env) {
                Some(target) => target.storage_prefix(&bucket)?,
                None => StoragePrefix::for_deployment(None, &bucket)?,
            })?;
            Some((sender, bucket))
        }

        pub fn root(env: &Env) -> Option<Zeroizing<[u8; 32]>> {
            let raw = secret(env, "PROGRAMMATIC_INGEST_MEDIA_ROOT")?;
            hex::<32>(&raw).map(Zeroizing::new)
        }
    }

    pub fn database_target(env: &Env) -> Option<DatabaseTarget> {
        let [stage, staging_flag, production_flag, test_site_origin] = [
            "NNTUNE_STAGE",
            "INGEST_STAGING_ENABLED",
            "PROGRAMMATIC_INGEST_PRODUCTION_ENABLED",
            "TEST_SITE_ORIGIN",
        ]
        .map(|name| arm_flag(env, name));
        let [origin, bucket] =
            ["RP_ORIGIN", "PROGRAMMATIC_INGEST_S3_BUCKET"].map(|name| var(env, name));
        crate::ingest_session_http::database_target(&Arming {
            stage: stage.as_deref(),
            staging_flag: staging_flag.as_deref(),
            origin: origin.as_deref(),
            bucket: bucket.as_deref(),
            production_flag: production_flag.as_deref(),
            test_site_origin: test_site_origin.as_deref(),
        })
    }

    fn arm_flag(env: &Env, name: &str) -> Option<String> {
        let value = worker::js_sys::Reflect::get(env.as_ref(), &name.into()).ok()?;
        (!value.is_undefined()).then(|| value.as_string().unwrap_or_default())
    }

    async fn connect_role(
        env: &Env,
        binding: &str,
        role: &str,
        target: &DatabaseTarget,
    ) -> Result<Client, RoleConnectError> {
        let oid = secret(env, "PROGRAMMATIC_INGEST_DATABASE_OID")
            .and_then(|raw| raw.parse::<u32>().ok())
            .filter(|oid| *oid != 0)
            .ok_or(RoleConnectError::Setup)?;
        let phase = std::cell::Cell::new("");
        connect_role_in_database(env, binding, role, Some(oid), &target.database, &phase)
            .await
            .map_err(|error| RoleConnectError::from_probe(error.class, phase.get()))
    }

    pub(super) fn var(env: &Env, name: &str) -> Option<String> {
        env.var(name).ok().map(|value| value.to_string())
    }

    pub(crate) fn secret(env: &Env, name: &str) -> Option<Zeroizing<String>> {
        env.secret(name)
            .ok()
            .map(|value| Zeroizing::new(value.to_string()))
    }
}
