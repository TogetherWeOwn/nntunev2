//! Acceptance tests: env-specific cover-art bucket mapping and interim CAA behavior.
//!
//! Authoritative bucket inventory: `docs/ops.md` ("R2 buckets", "Environments
//! matrix"). There is no bucket named `nntunev2-art`; staging uses
//! `nntunev2-art-staging` and prod uses `nntunev2-art-prod`.
//!
//! `caa_url_for_art` returns an internal `r2://` object URI. Until a public
//! R2 custom domain or `r2.dev` URL is configured, the Worker preserves stored
//! `caa_url` values unchanged. The internal object URI is not client-facing,
//! and these tests do not claim a release response uses it or that a public
//! URL is environment-correct before activation.
//!
//! No production writes, no secrets, no staging dependency: pure unit and
//! source-text assertions only.

use nntune_mb::{art_bucket_for_env, caa_url_for_art, ART_BUCKET_PROD, ART_BUCKET_STAGING};
use std::path::PathBuf;

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

#[test]
fn unknown_and_empty_env_resolves_to_none() {
    for env in ["", "dev"] {
        assert_eq!(
            art_bucket_for_env(env),
            None,
            "unknown/empty env {env:?} must resolve to None, never staging or prod art"
        );
        assert_ne!(
            art_bucket_for_env(env),
            Some(ART_BUCKET_STAGING),
            "unknown/empty env {env:?} must never resolve the staging art bucket"
        );
        assert_ne!(
            art_bucket_for_env(env),
            Some(ART_BUCKET_PROD),
            "unknown/empty env {env:?} must never resolve the prod art bucket"
        );
    }
}
