//! Expiring staging runner bearer shared by the staging identity probes.

use subtle::ConstantTimeEq;
use worker::js_sys::{Function, JsString, Reflect};
use worker::wasm_bindgen::{JsCast, JsValue};
use worker::{web_sys::Request, Env};
use zeroize::Zeroizing;

fn request_header(request: &Request, name: &str) -> Option<JsString> {
    let headers = request.headers();
    let get: Function = Reflect::get(headers.as_ref(), &JsValue::from_str("get"))
        .and_then(JsCast::dyn_into)
        .ok()?;
    get.call1(headers.as_ref(), &JsValue::from_str(name))
        .ok()?
        .dyn_into()
        .ok()
}

// Store the bearer and its UTC window atomically, independently of QA auth.
const MAX_RUNNER_AGE_SECONDS: u64 = 30 * 24 * 60 * 60;
const RUNNER_BEARER_LEN: usize = 43; // Unpadded base64url of 32 random bytes.

pub(crate) fn authorized_runner(request: &Request, env: &Env, now: u64, key: &str) -> Option<()> {
    (env.var("QA_CODE_SEAM").ok()?.to_string() == "1").then_some(())?;
    let binding = Zeroizing::new(env.secret(key).ok()?.to_string());
    // v1:<issued>:<expires>:<bearer>, with at most two 20-digit u64s.
    let mut fields = (binding.len() <= 45 + RUNNER_BEARER_LEN)
        .then_some(binding.strip_prefix("v1:")?)?
        .splitn(3, ':');
    let timestamp = |raw: &str| {
        (raw.len() <= 20 && raw.bytes().all(|byte| byte.is_ascii_digit()))
            .then(|| raw.parse::<u64>().ok())
            .flatten()
    };
    let issued = timestamp(fields.next()?)?;
    let expires = timestamp(fields.next()?)?;
    let token = fields.next()?;
    if !(issued..expires).contains(&now)
        || expires - issued > MAX_RUNNER_AGE_SECONDS
        || token.len() != RUNNER_BEARER_LEN
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return None;
    }
    // Cap the normalized JS header before copying into Rust. Compare only
    // the fixed-length bearer bytes in constant time.
    let value = request_header(request, "authorization")?;
    if value.length() as usize != "Bearer ".len() + RUNNER_BEARER_LEN {
        return None;
    }
    let value = Zeroizing::new(String::from(value));
    let candidate = value.strip_prefix("Bearer ")?;
    bool::from(candidate.as_bytes().ct_eq(token.as_bytes())).then_some(())
}
