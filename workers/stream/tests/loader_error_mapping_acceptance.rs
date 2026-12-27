use nntune_stream::loader::{map_loader_error, LoaderDenial, MappedLoaderError};

const REQUEST: &str = "123e4567-e89b-42d3-a456-426614174000";
const FRESH: &str = "123e4567-e89b-42d3-a456-426614174999";

fn map(denial: LoaderDenial, request_id: &str, authorized: bool) -> MappedLoaderError {
    map_loader_error(denial, request_id, FRESH, authorized)
}

fn exact(id: &str, code: &str) -> String {
    format!("{{\"v\":3,\"request_id\":\"{id}\",\"error\":\"{code}\"}}")
}

#[test]
fn denial_code_and_status_table_is_exact() {
    for (denial, code, status) in [
        (
            LoaderDenial::AuthorizationDenied,
            "authorization_denied",
            403,
        ),
        (
            LoaderDenial::ProviderNotConfigured,
            "provider_not_configured",
            409,
        ),
        (
            LoaderDenial::ProviderUnavailable,
            "provider_unavailable",
            503,
        ),
        (LoaderDenial::NotFound, "not_found", 404),
    ] {
        assert_eq!(denial.code(), code);
        assert_eq!(denial.status(), status);
        assert_eq!(denial.to_string(), code);
    }
}

#[test]
fn provider_not_configured_maps_to_409_only_after_full_authorization() {
    let authorized = map(LoaderDenial::ProviderNotConfigured, REQUEST, true);
    assert_eq!(authorized.status(), 409);
    assert_eq!(authorized.body(), exact(REQUEST, "provider_not_configured"));
    let denied = map(LoaderDenial::ProviderNotConfigured, REQUEST, false);
    assert_eq!(denied.status(), 403);
    assert_eq!(denied.body(), exact(REQUEST, "authorization_denied"));
}

#[test]
fn authorization_gate_applies_to_unavailable_as_well() {
    let authorized = map(LoaderDenial::ProviderUnavailable, REQUEST, true);
    assert_eq!(authorized.status(), 503);
    assert_eq!(authorized.body(), exact(REQUEST, "provider_unavailable"));
    let denied = map(LoaderDenial::ProviderUnavailable, REQUEST, false);
    assert_eq!(denied.status(), 403);
    assert_eq!(denied.body(), exact(REQUEST, "authorization_denied"));
}

#[test]
fn not_found_preserves_404_and_request_id_without_authorization() {
    let request_id = "123e4567-e89b-42d3-9456-426614174000";
    let mapped = map(LoaderDenial::NotFound, request_id, false);
    assert_eq!(mapped.status(), 404);
    assert_eq!(mapped.body(), exact(request_id, "not_found"));
}

#[test]
fn invalid_request_ids_yield_the_fresh_unrelated_uuid() {
    let upper = REQUEST.to_ascii_uppercase();
    let long = "a".repeat(500);
    for invalid in [
        String::new(),
        "not-a-uuid".to_string(),
        upper,
        "123e4567-e89b-12d3-a456-426614174000".to_string(),
        "00000000-0000-0000-0000-000000000000".to_string(),
        "123e4567e89b42d3a456426614174000".to_string(),
        "{123e4567-e89b-42d3-a456-426614174000}".to_string(),
        format!(" {REQUEST}"),
        long,
    ] {
        let mapped = map(LoaderDenial::ProviderUnavailable, &invalid, true);
        assert_eq!(mapped.status(), 503);
        assert_eq!(mapped.body(), exact(FRESH, "provider_unavailable"));
        assert_ne!(FRESH, invalid.as_str());
    }
}

#[test]
fn credential_bearing_ids_never_echo_and_compare_equal() {
    let first = "password=hunter2-a&request_id=x";
    let second = "password=hunter2-b&request_id=y";
    let one = map(LoaderDenial::ProviderUnavailable, first, true);
    let two = map(LoaderDenial::ProviderUnavailable, second, true);
    assert_eq!(one.body(), two.body());
    assert_eq!(one.body(), exact(FRESH, "provider_unavailable"));
    assert!(!one.body().contains("hunter2"));
    assert!(!one.body().contains("password"));
}
