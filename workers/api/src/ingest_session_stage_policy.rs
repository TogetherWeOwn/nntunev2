//! Bounded staging grant configuration. Verify the credential digest before
//! opening a database connection, then load the current native record.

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
        // Compare all configured digests, independent of the matched slot.
        for candidate in &self.credentials {
            if bool::from(presented.as_bytes().ct_eq(candidate.hmac_sha256.as_bytes())) {
                admitted = Some(candidate.id.as_str());
            }
        }
        admitted
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounds_and_authenticates_a_staging_grant() {
        let id = "12345678-1234-4123-8123-123456789abc";
        let pepper = b"synthetic staging credential pepper";
        let grant = serde_json::json!({ "id": "fixture", "hmac_sha256": credential_hmac("fixture", pepper) });
        let mut body = serde_json::json!({
            "environment": id, "library": id, "configuration": id, "root_version": id,
            "credentials": [grant],
        });
        let policy = StagePolicy::parse(&body.to_string()).unwrap();
        assert_eq!(policy.credential("fixture", pepper), Some("fixture"));
        assert_eq!(policy.credential("wrong", pepper), None);
        assert_eq!(
            [
                policy.environment,
                policy.library,
                policy.configuration,
                policy.root_version
            ],
            [uuid(id).unwrap(); 4]
        );
        body["credentials"] = serde_json::json!([grant, grant]);
        assert!(StagePolicy::parse(&body.to_string()).is_none());
    }
}

#[cfg(all(target_arch = "wasm32", feature = "encrypted-upload-caller"))]
pub mod worker {
    use nntune_ingest::multipart::s3_completion::S3CompletionSender;
    use tokio_postgres::{types::Type, Client};
    use worker::Env;
    use zeroize::Zeroizing;

    use super::StagePolicy;
    use crate::{
        handlers::{private_trial::registration::connect_stage_role, StoreError},
        ingest_session_auth::{Action, Grant},
        ingest_session_caller::{CurrentAuthorization, AUTHORITY_TIMEOUT_MS},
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
            let policy = StagePolicy::parse(&secret(env, "PROGRAMMATIC_INGEST_POLICY")?)?;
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

        pub async fn connect_reader(env: &Env) -> Result<Client, StoreError> {
            connect_stage_role(
                env,
                "PROGRAMMATIC_INGEST_AUTH_DB",
                "nntune_ingest_session_auth",
            )
            .await
            .map_err(|_| StoreError)
        }

        pub async fn connect_writer(env: &Env) -> Result<Client, StoreError> {
            connect_stage_role(
                env,
                "PROGRAMMATIC_INGEST_WRITER_DB",
                "nntune_ingest_session_writer",
            )
            .await
            .map_err(|_| StoreError)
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
            let sender = S3CompletionSender::new(
                self.policy.configuration,
                bucket.clone(),
                &var(env, "PROGRAMMATIC_INGEST_S3_ORIGIN")?,
                var(env, "PROGRAMMATIC_INGEST_S3_REGION")?,
                secret(env, "PROGRAMMATIC_INGEST_S3_ACCESS_KEY_ID")?.to_string(),
                secret(env, "PROGRAMMATIC_INGEST_S3_SECRET_ACCESS_KEY")?.to_string(),
            )
            .ok()?;
            Some((sender, bucket))
        }

        pub fn root(env: &Env) -> Option<Zeroizing<[u8; 32]>> {
            let raw = secret(env, "PROGRAMMATIC_INGEST_MEDIA_ROOT")?;
            hex::<32>(&raw).map(Zeroizing::new)
        }
    }

    pub(super) fn var(env: &Env, name: &str) -> Option<String> {
        env.var(name).ok().map(|value| value.to_string())
    }

    fn secret(env: &Env, name: &str) -> Option<Zeroizing<String>> {
        env.secret(name)
            .ok()
            .map(|value| Zeroizing::new(value.to_string()))
    }
}
