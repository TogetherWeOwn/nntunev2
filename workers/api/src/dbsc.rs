//! <https://w3c.github.io/webappsec-dbsc/>.

use super::*;
use p256::ecdsa::{signature::Verifier, Signature, VerifyingKey};
use serde::Serialize;
use std::collections::HashMap;

pub const START_PATH: &str = "/v1/session/dbsc/start";
pub const REFRESH_PATH: &str = "/v1/session/dbsc/refresh";
const PURPOSE_START: &str = "start";
const PURPOSE_REFRESH: &str = "refresh";
const PROOF_BYTES_MAX: usize = 2048;
const PROOFS_PER_IP: u64 = 600;
const PROOF_WINDOW_SECS: u64 = session::DBSC_COOKIE_TTL_SECS;

#[derive(Serialize, Deserialize)]
struct Jwk {
    crv: String,
    kty: String,
    x: String,
    y: String,
}

impl Jwk {
    fn parse(value: &serde_json::Value) -> Option<Self> {
        let text;
        let object = match value {
            serde_json::Value::Object(object) => object,
            serde_json::Value::String(string) => {
                text = serde_json::from_str::<serde_json::Value>(string).ok()?;
                text.as_object()?
            }
            _ => return None,
        };
        let member = |name: &str| object.get(name)?.as_str().map(str::to_owned);
        let jwk = Self {
            crv: member("crv")?,
            kty: member("kty")?,
            x: member("x")?,
            y: member("y")?,
        };
        (jwk.kty == "EC" && jwk.crv == "P-256" && jwk.verifying_key().is_some()).then_some(jwk)
    }

    fn verifying_key(&self) -> Option<VerifyingKey> {
        let coordinate = |encoded: &str| -> Option<[u8; 32]> {
            crate::b64::decode(encoded).ok()?.try_into().ok()
        };
        let point = p256::Sec1Point::from_affine_coordinates(
            &p256::FieldBytes::from(coordinate(&self.x)?),
            &p256::FieldBytes::from(coordinate(&self.y)?),
            false,
        );
        VerifyingKey::from_sec1_point(&point).ok()
    }
}

struct Proof {
    header: serde_json::Value,
    payload: serde_json::Value,
    signing_input: String,
    signature: Vec<u8>,
}

impl Proof {
    fn parse(jwt: &str) -> Option<Self> {
        if jwt.len() > PROOF_BYTES_MAX {
            return None;
        }
        let mut parts = jwt.split('.');
        let (header_b64, payload_b64, signature_b64) =
            (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() {
            return None;
        }
        let header: serde_json::Value =
            serde_json::from_slice(&crate::b64::decode(header_b64).ok()?).ok()?;
        let payload: serde_json::Value =
            serde_json::from_slice(&crate::b64::decode(payload_b64).ok()?).ok()?;
        if header["typ"] != "dbsc+jwt" || header["alg"] != "ES256" {
            return None;
        }
        Some(Self {
            header,
            payload,
            signing_input: format!("{header_b64}.{payload_b64}"),
            signature: crate::b64::decode(signature_b64).ok()?,
        })
    }

    fn challenge(&self) -> Option<&str> {
        self.payload["jti"].as_str()
    }

    /// The public key a registration carries. The spec puts it in the header
    /// (`jwk`); its own example, and older drafts, put it in the payload
    /// (`jwk` or `key`). Any placement is safe: it is only used to check the
    /// signature over the very same bytes.
    fn registered_key(&self) -> Option<Jwk> {
        [
            &self.header["jwk"],
            &self.payload["jwk"],
            &self.payload["key"],
        ]
        .into_iter()
        .find_map(Jwk::parse)
    }

    /// ES256 signatures in a JWS are the raw 64-byte `r || s`.
    fn signed_by(&self, key: &Jwk) -> bool {
        let Some(verifying) = key.verifying_key() else {
            return false;
        };
        Signature::from_slice(&self.signature).is_ok_and(|signature| {
            verifying
                .verify(self.signing_input.as_bytes(), &signature)
                .is_ok()
        })
    }
}

fn sf_string(value: &str) -> &str {
    let value = value.trim();
    let value = value.strip_prefix('"').unwrap_or(value);
    value.split(['"', ';']).next().unwrap_or("")
}

fn header<'h>(headers: &'h HashMap<String, String>, name: &str) -> Option<&'h str> {
    headers
        .get(name)
        .map(|value| sf_string(value))
        .filter(|value| !value.is_empty())
}

fn bound_cookie(token: &str, record: &SessionRecord, now: u64) -> String {
    session::set_cookie_header(
        token,
        session::DBSC_COOKIE_TTL_SECS.min(record.expires_at.saturating_sub(now)),
    )
}

pub(crate) async fn route<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    req: &Request,
    headers: &HashMap<String, String>,
) -> Option<Response>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    if req.method != "POST" || !matches!(req.path.as_str(), START_PATH | REFRESH_PATH) {
        return None;
    }
    if req.path == START_PATH && !ctx.dbsc_enabled().await {
        return Some(not_found());
    }
    let admitted = ctx
        .store
        .reserve_rate_limit(
            &rate_limit_ip_key(&ctx.source_ip),
            "session.dbsc",
            PROOFS_PER_IP,
            ctx.now,
            PROOF_WINDOW_SECS,
        )
        .await;
    Some(match admitted {
        Ok(true) if req.path == START_PATH => start(ctx, headers).await,
        Ok(true) => refresh(ctx, headers).await,
        // Not a 4xx: the browser keeps its session and tries again later.
        Ok(false) | Err(_) => unavailable(),
    })
}

async fn start<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, headers: &HashMap<String, String>) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let keys = ctx.cfg.session_keys();
    let Some(proof) = header(headers, "secure-session-response").and_then(Proof::parse) else {
        return invalid_request();
    };
    let Some(session_id) = proof.challenge().and_then(|challenge| {
        session::verify_dbsc_challenge(&keys, PURPOSE_START, challenge, ctx.now)
    }) else {
        return generic_auth();
    };
    let Some(key) = proof.registered_key().filter(|key| proof.signed_by(key)) else {
        return generic_auth();
    };
    let record = match ctx.store.session_by_id(session_id).await {
        Ok(Some(record)) if !record.revoked && ctx.now < record.expires_at => record,
        Ok(_) => return generic_auth(),
        Err(_) => return internal(),
    };
    let Ok(stored_key) = serde_json::to_string(&key) else {
        return internal();
    };
    let bound_counter = record.rotation_counter.saturating_add(1);
    let token = match session::mint_token(
        &ctx.cfg.session_secret,
        &record,
        bound_counter,
        ctx.now,
        true,
    ) {
        Ok(token) => token,
        Err(error) => return session_error_response(error),
    };
    match ctx
        .store
        .dbsc_register(
            &record.id,
            &record.user_id,
            record.rotation_counter,
            &stored_key,
            ctx.now,
        )
        .await
    {
        Ok(true) => {}
        Ok(false) => return generic_auth(),
        Err(_) => return internal(),
    }
    ctx.audit(&record.user_id, "session.dbsc_register", true)
        .await;
    let mut response = json_response(
        200,
        serde_json::json!({
            "session_identifier": record.id,
            "refresh_url": REFRESH_PATH,
            "scope": {"origin": ctx.cfg.origin, "include_site": false},
            "credentials": [{
                "type": "cookie",
                "name": session::COOKIE_NAME,
                "attributes": format!("Path={}; Secure; HttpOnly; SameSite=Lax", session::COOKIE_PATH),
            }],
        }),
    );
    response.set_cookie = Some(bound_cookie(&token, &record, ctx.now));
    response
}

async fn refresh<S, M, D, N>(
    ctx: &Ctx<'_, S, M, D, N>,
    headers: &HashMap<String, String>,
) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let Some(session_id) = header(headers, "sec-secure-session-id") else {
        return invalid_request();
    };
    // A 4xx other than 403 makes the browser drop the session, which is right
    // for a session that is gone, revoked, expired or was never bound.
    let (record, stored_key) = match ctx.store.dbsc_session(session_id).await {
        Ok(Some((record, key))) if !record.revoked && ctx.now < record.expires_at => (record, key),
        Ok(_) => return generic_auth(),
        Err(_) => return internal(),
    };
    let Ok(stored_key) = serde_json::from_str::<Jwk>(&stored_key) else {
        return internal();
    };
    let keys = ctx.cfg.session_keys();
    let proof = header(headers, "secure-session-response").and_then(Proof::parse);
    let answered = proof.as_ref().filter(|proof| {
        proof.challenge().is_some_and(|challenge| {
            session::verify_dbsc_challenge(&keys, PURPOSE_REFRESH, challenge, ctx.now)
                == Some(record.id.as_str())
        })
    });
    let Some(proof) = answered else {
        return match session::dbsc_challenge(&keys, PURPOSE_REFRESH, &record.id, ctx.now) {
            Ok(challenge) => challenge_response(&challenge, &record.id),
            Err(error) => session_error_response(error),
        };
    };
    if !proof.signed_by(&stored_key) {
        return generic_auth();
    }
    match ctx.dbsc_setting().await {
        Ok(true) => {}
        Ok(false) => return unwind(ctx, &record).await,
        Err(_) => return unavailable(),
    }
    let token = match session::mint_token(
        &ctx.cfg.session_secret,
        &record,
        record.rotation_counter,
        ctx.now,
        true,
    ) {
        Ok(token) => token,
        Err(error) => return session_error_response(error),
    };
    // An empty body keeps the session; a JSON body would replace its instructions.
    let mut response = serialized_json_response(200, String::new());
    response.set_cookie = Some(bound_cookie(&token, &record, ctx.now));
    response
}

async fn unwind<S, M, D, N>(ctx: &Ctx<'_, S, M, D, N>, record: &SessionRecord) -> Response
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    let token = match session::mint_token(
        &ctx.cfg.session_secret,
        record,
        record.rotation_counter.saturating_add(1),
        ctx.now,
        false,
    ) {
        Ok(token) => token,
        Err(error) => return session_error_response(error),
    };
    match ctx
        .store
        .dbsc_unbind(&record.id, record.rotation_counter)
        .await
    {
        Ok(true) => {}
        Ok(false) => return generic_auth(),
        Err(_) => return internal(),
    }
    ctx.audit(&record.user_id, "session.dbsc_unbind", true)
        .await;
    let mut response = json_response(200, serde_json::json!({"continue": false}));
    response.set_cookie = Some(session::set_cookie_header(
        &token,
        record.expires_at.saturating_sub(ctx.now),
    ));
    response
}

fn challenge_response(challenge: &str, session_id: &str) -> Response {
    let error = crate::api_error::ApiError::forbidden("device proof required");
    let mut response = json_response(error.status, serde_json::json!(error));
    response.extra_headers.push((
        "secure-session-challenge".into(),
        format!("\"{challenge}\";id=\"{session_id}\""),
    ));
    response
}

impl<S, M, D, N> Ctx<'_, S, M, D, N>
where
    S: Store + SingleUseStore,
    M: Mailer,
    D: Dialer,
    N: AsyncDns,
{
    pub(super) async fn dbsc_setting(&self) -> Result<bool, StoreError> {
        const KEY: crate::admin::SettingKey = crate::admin::SettingKey::DbscEnabled;
        let rows = self.store.app_settings().await?;
        Ok(rows
            .iter()
            .find(|(name, _)| name == KEY.as_str())
            .and_then(|(_, value)| KEY.parse_stored(value))
            .unwrap_or(KEY.default_value())
            == 1)
    }

    pub(super) async fn dbsc_enabled(&self) -> bool {
        self.dbsc_setting().await.unwrap_or(false)
    }

    pub(super) async fn offer_dbsc(&self, response: &mut Response, session_id: &str) {
        if !self.dbsc_enabled().await {
            return;
        }
        if let Ok(challenge) = session::dbsc_challenge(
            &self.cfg.session_keys(),
            PURPOSE_START,
            session_id,
            self.now,
        ) {
            response.extra_headers.push((
                "secure-session-registration".into(),
                format!("(ES256);path=\"{START_PATH}\";challenge=\"{challenge}\""),
            ));
        }
    }
}
