//! Protected transport for a selected synthetic fixture.

pub const PATH: &str = "/v1/admin/private-trial/upload";
pub const FIXTURE_BYTES: usize = 177_175;
pub(crate) const STAGING_ORIGIN: &str = "https://staging.nntune.com";
pub(crate) const PRODUCTION_ORIGIN: &str = "https://nntune.com";
#[cfg(target_arch = "wasm32")]
pub(crate) const PRODUCTION_SMOKE_BUCKET: &str = "nntune-prod-smoke";

#[cfg(target_arch = "wasm32")]
pub(crate) fn production_smoke_deadline(env: &::worker::Env) -> Option<u64> {
    smoke_deadline(
        &env.var("RP_ORIGIN").ok()?.to_string(),
        &env.var("ENVIRONMENT").ok()?.to_string(),
        env.secret("PRIVATE_PRODUCTION_SMOKE_EXPIRES_AT")
            .ok()?
            .to_string()
            .as_str(),
        crate::worker_entry::now_millis() / 1_000,
    )
}

#[cfg(any(test, target_arch = "wasm32"))]
pub(crate) fn smoke_deadline(
    origin: &str,
    environment: &str,
    deadline: &str,
    now: u64,
) -> Option<u64> {
    let deadline = deadline.parse::<u64>().ok()?;
    (origin == PRODUCTION_ORIGIN
        && environment == "production"
        && deadline > now
        && deadline - now <= 1_800)
        .then_some(deadline)
}

#[cfg(test)]
#[test]
fn production_smoke_requires_the_exact_origin_and_a_short_unexpired_window() {
    assert_eq!(
        smoke_deadline(PRODUCTION_ORIGIN, "production", "1900", 100),
        Some(1900)
    );
    for (origin, environment, deadline) in [
        (STAGING_ORIGIN, "production", "200"),
        (PRODUCTION_ORIGIN, "staging", "200"),
        (PRODUCTION_ORIGIN, "production", "100"),
        (PRODUCTION_ORIGIN, "production", "1901"),
        (PRODUCTION_ORIGIN, "production", ""),
    ] {
        assert_eq!(smoke_deadline(origin, environment, deadline, 100), None);
    }
}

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
