//! Run the real API dispatcher with an isolated environment and no DB bindings.

use wasm_bindgen::{prelude::*, JsCast};
use worker::web_sys;

#[path = "fulfilment_import_wasm.rs"]
mod fulfilment_import;
#[path = "programmatic_completion_wasm.rs"]
mod programmatic_completion;

#[wasm_bindgen]
pub async fn private_trial_dispatch_test(
    request: web_sys::Request,
    env: JsValue,
) -> Result<web_sys::Response, JsValue> {
    // No route under test here defers work, so the context is never called.
    let context = worker::Context::new(JsValue::UNDEFINED.unchecked_into());
    crate::worker_entry::dispatch(request.into(), env.unchecked_into(), &context)
        .await
        .map(Into::into)
        .map_err(|_| JsValue::from_str("private trial dispatch failed"))
}

#[wasm_bindgen]
pub async fn private_trial_store_test(env: JsValue, owned_billing: bool) -> bool {
    crate::worker_entry::private_trial_store_connected(env.unchecked_into(), owned_billing).await
}

#[wasm_bindgen]
pub fn private_trial_upload_storage_test(env: JsValue, bucket: &str) -> bool {
    crate::handlers::private_trial::worker::upload_storage(&env.unchecked_into()).is_ok_and(
        |(selected, [key, secret])| {
            selected == bucket
                && key.as_str() == "FixtureWriter"
                && secret.as_str() == "synthetic-writer-key"
        },
    )
}

#[wasm_bindgen]
pub fn programmatic_storage_configured_test(env: JsValue) -> bool {
    use crate::ingest_session_stage_policy::worker::StageRuntime;
    let env = env.unchecked_into();
    StageRuntime::from_env(&env).is_some_and(|runtime| runtime.sender(&env).is_some())
}
