//! Protected transport for a selected synthetic fixture.

pub const PATH: &str = "/v1/admin/private-trial/upload";
pub const FIXTURE_BYTES: usize = 177_175;
pub(crate) const STAGING_ORIGIN: &str = "https://staging.nntune.com";
#[cfg(target_arch = "wasm32")]
pub(crate) const PRODUCTION_SMOKE_BUCKET: &str = "nntune-prod-smoke";
#[cfg(target_arch = "wasm32")]
use crate::production_smoke::{production_smoke_deadline, PRODUCTION_ORIGIN};

mod caller;
#[cfg(target_arch = "wasm32")]
pub(crate) use caller::worker;
pub mod cleanup;
#[cfg(all(target_arch = "wasm32", feature = "staging-fixture-cleanup"))]
mod cleanup_runner;
#[cfg(any(target_arch = "wasm32", all(test, feature = "postgres-tests")))]
pub mod registered;
#[cfg(any(target_arch = "wasm32", all(test, feature = "postgres-tests")))]
pub mod registration;
#[cfg(any(target_arch = "wasm32", all(test, feature = "postgres-tests")))]
pub mod sealed_fixture;
pub use caller::*;
