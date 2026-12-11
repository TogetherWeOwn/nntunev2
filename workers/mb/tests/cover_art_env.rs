use nntune_mb::{art_bucket_for_env, ART_BUCKET_PROD, ART_BUCKET_STAGING};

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
