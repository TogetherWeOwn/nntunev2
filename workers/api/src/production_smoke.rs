//! Deadline validation shared by the full API and browser playback Workers.

pub(crate) const PRODUCTION_ORIGIN: &str = "https://nntune.com";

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

fn smoke_deadline(origin: &str, environment: &str, deadline: &str, now: u64) -> Option<u64> {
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
        ("https://staging.nntune.com", "production", "200"),
        ("https://staging.example.test", "production", "200"),
        (PRODUCTION_ORIGIN, "staging", "200"),
        (PRODUCTION_ORIGIN, "production", "100"),
        (PRODUCTION_ORIGIN, "production", "1901"),
        (PRODUCTION_ORIGIN, "production", ""),
    ] {
        assert_eq!(smoke_deadline(origin, environment, deadline, 100), None);
    }
}
