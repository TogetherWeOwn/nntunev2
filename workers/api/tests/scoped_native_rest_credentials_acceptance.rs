use nntune_api::native_rest::{
    authorize, credential_hmac, extract_bearer_key, issue_credential, revoke_all_for_user,
    revoke_credential, scope_for_operation, CredentialError, IssuedCredential, Pepper,
    RouteDecision, Scope, ALL_SCOPES, CREDENTIAL_PREFIX, MAX_CREDENTIAL_TTL_SECS,
    SCOPE_INGEST_SUBMIT, SCOPE_LIBRARY_READ, SCOPE_PLAYLISTS_WRITE, SCOPE_PLAYS_WRITE,
    SCOPE_STREAM_READ,
};
use nntune_api::session;

const NOW: u64 = 1_700_000_000;
const USER: &str = "user-acceptance";
const OTHER_USER: &str = "user-other";
const PEPPER_V1: &[u8] = b"synthetic-pepper-v1-32-bytes!!!!!!";
const PEPPER_V2: &[u8] = b"synthetic-pepper-v2-32-bytes!!!!!!";

fn pepper_v1() -> Pepper<'static> {
    Pepper {
        version: 1,
        bytes: PEPPER_V1,
    }
}

fn peppers_current_v1() -> [Pepper<'static>; 1] {
    [pepper_v1()]
}

fn issued(scopes: &[Scope], ttl: u64, now: u64) -> IssuedCredential {
    issue_credential(USER, scopes, ttl, now, &pepper_v1()).expect("issue")
}

fn ok_authorize(record: &nntune_api::native_rest::NativeRestRecord, secret: &str, scope: Scope) {
    authorize(record, secret, scope, NOW, USER, &peppers_current_v1())
        .expect("fresh in-scope credential must authorize");
}

#[test]
fn scope_vocabulary_parses_and_round_trips() {
    assert_eq!(
        ALL_SCOPES,
        [
            "library:read",
            "playlists:write",
            "plays:write",
            "stream:read",
            "ingest:submit",
            "requests:write"
        ],
        "ADR 0010 vocabulary, in order"
    );
    assert_eq!(SCOPE_LIBRARY_READ, "library:read");
    assert_eq!(SCOPE_PLAYLISTS_WRITE, "playlists:write");
    assert_eq!(SCOPE_PLAYS_WRITE, "plays:write");
    assert_eq!(SCOPE_STREAM_READ, "stream:read");
    assert_eq!(SCOPE_INGEST_SUBMIT, "ingest:submit");

    for (text, scope) in [
        ("library:read", Scope::LibraryRead),
        ("playlists:write", Scope::PlaylistsWrite),
        ("plays:write", Scope::PlaysWrite),
        ("stream:read", Scope::StreamRead),
        ("ingest:submit", Scope::IngestSubmit),
        ("requests:write", Scope::RequestsWrite),
    ] {
        assert_eq!(Scope::parse(text), Some(scope), "must parse {text}");
        assert_eq!(scope.as_str(), text, "must render back to {text}");
    }

    for bad in [
        "",
        "Library:Read",
        "LIBRARY:READ",
        "library:read ",
        " library:read",
        "library:read\n",
        "library:write",
        "admin",
        "*",
    ] {
        assert_eq!(Scope::parse(bad), None, "{bad:?} must not parse as a scope");
    }
}

#[test]
fn credential_hmac_is_deterministic_and_pepper_bound() {
    let secret = "ntk_synthetic-display-secret-for-hmac-pin";
    let mac_a = credential_hmac(secret, PEPPER_V1);
    assert_eq!(mac_a.len(), 64, "hex HMAC-SHA256 is 64 chars");
    assert_eq!(
        credential_hmac(secret, PEPPER_V1),
        mac_a,
        "same (secret, pepper) verifies deterministically"
    );
    assert_ne!(
        credential_hmac(secret, PEPPER_V2),
        mac_a,
        "wrong pepper must mismatch (rotation safety)"
    );
    assert_ne!(
        credential_hmac("ntk_different-secret", PEPPER_V1),
        mac_a,
        "wrong secret must mismatch"
    );
}

#[test]
fn ttl_never_exceeds_365_day_cap() {
    assert_eq!(
        MAX_CREDENTIAL_TTL_SECS, 31_536_000,
        "ADR 0010: 365-day maximum, no never-expiring keys"
    );
    for ttl in [MAX_CREDENTIAL_TTL_SECS + 1, u64::MAX] {
        let cred = issued(&[Scope::LibraryRead], ttl, NOW);
        assert_eq!(
            cred.record.expires_at,
            NOW.saturating_add(MAX_CREDENTIAL_TTL_SECS),
            "ttl={ttl} must clamp to the 365-day cap"
        );
    }
    let cred = issued(&[Scope::LibraryRead], 60, NOW);
    assert_eq!(cred.record.expires_at, NOW + 60);
    let zero = issued(&[Scope::LibraryRead], 0, NOW);
    assert_eq!(zero.record.expires_at, NOW);
}

#[test]
fn bearer_header_extraction() {
    assert_eq!(
        extract_bearer_key(Some("Bearer abc123")),
        Ok("abc123"),
        "canonical Bearer header must yield the token"
    );
    // Scheme is case-insensitive (RFC 7235) but the shape is strict.
    assert_eq!(
        extract_bearer_key(Some("bearer abc123")),
        Ok("abc123"),
        "lowercase scheme must be accepted"
    );

    for bad in [
        None,
        Some(""),
        Some("Bearer"),
        Some("Bearer "),
        Some("Bearer  abc"),
        Some("Bearer a bc"),
        Some("Bearer abc "),
        Some("Basic abc123"),
        Some("Token abc123"),
        Some("abc123"),
    ] {
        assert_eq!(
            extract_bearer_key(bad),
            Err(CredentialError::Unauthenticated),
            "header {bad:?} must be rejected as unauthenticated"
        );
    }
}

#[test]
fn lifecycle_mint_use_revoke_deny() {
    let cred = issued(&[Scope::LibraryRead], 3600, NOW);

    ok_authorize(&cred.record, &cred.display_once, Scope::LibraryRead);

    let mut record = cred.record.clone();
    revoke_credential(&mut record, NOW + 10);
    assert_eq!(record.revoked_at, Some(NOW + 10));
    assert_eq!(
        authorize(
            &record,
            &cred.display_once,
            Scope::LibraryRead,
            NOW + 11,
            USER,
            &peppers_current_v1()
        ),
        Err(CredentialError::Unauthenticated),
        "revoked credential must fail closed"
    );

    revoke_credential(&mut record, NOW + 20);
    assert_eq!(record.revoked_at, Some(NOW + 10), "revoke is sticky");
    assert_eq!(
        authorize(
            &record,
            &cred.display_once,
            Scope::LibraryRead,
            NOW + 21,
            USER,
            &peppers_current_v1()
        ),
        Err(CredentialError::Unauthenticated),
        "double-revoked credential stays denied"
    );
}

#[test]
fn unknown_expired_and_foreign_credentials_fail_closed() {
    let cred = issued(&[Scope::LibraryRead], 3600, NOW);

    assert_eq!(
        authorize(
            &cred.record,
            "ntk_no-such-credential-000000000000000000000",
            Scope::LibraryRead,
            NOW,
            USER,
            &peppers_current_v1()
        ),
        Err(CredentialError::Unauthenticated),
        "unknown secret must fail closed"
    );

    let mut tampered = cred.record.clone();
    tampered.key_hmac = "0".repeat(64);
    assert_eq!(
        authorize(
            &tampered,
            &cred.display_once,
            Scope::LibraryRead,
            NOW,
            USER,
            &peppers_current_v1()
        ),
        Err(CredentialError::Unauthenticated),
        "tampered HMAC must fail closed"
    );

    assert!(
        authorize(
            &cred.record,
            &cred.display_once,
            Scope::LibraryRead,
            NOW + 3600,
            USER,
            &peppers_current_v1()
        )
        .is_ok(),
        "credential valid at exactly expires_at"
    );
    assert_eq!(
        authorize(
            &cred.record,
            &cred.display_once,
            Scope::LibraryRead,
            NOW + 3601,
            USER,
            &peppers_current_v1()
        ),
        Err(CredentialError::Unauthenticated),
        "expired credential must fail closed"
    );

    assert_eq!(
        authorize(
            &cred.record,
            &cred.display_once,
            Scope::LibraryRead,
            NOW,
            OTHER_USER,
            &peppers_current_v1()
        ),
        Err(CredentialError::Unauthenticated),
        "foreign owner must fail closed without revealing validity"
    );

    assert_eq!(
        authorize(
            &cred.record,
            &cred.display_once,
            Scope::LibraryRead,
            NOW,
            USER,
            &[Pepper {
                version: 9,
                bytes: b"synthetic-pepper-v9",
            }]
        ),
        Err(CredentialError::Unauthenticated),
        "unlisted pepper version must fail closed"
    );
    assert_eq!(
        authorize(
            &cred.record,
            &cred.display_once,
            Scope::LibraryRead,
            NOW,
            USER,
            &[]
        ),
        Err(CredentialError::Unauthenticated),
        "empty pepper set must fail closed"
    );

    let old_pepper = Pepper {
        version: 1,
        bytes: PEPPER_V1,
    };
    let both = [
        Pepper {
            version: 2,
            bytes: PEPPER_V2,
        },
        old_pepper,
    ];
    assert!(
        authorize(
            &cred.record,
            &cred.display_once,
            Scope::LibraryRead,
            NOW,
            USER,
            &both
        )
        .is_ok(),
        "previous-version credential authorizes during transition"
    );
}

#[test]
fn recovery_revoke_all() {
    let mut mine_a = issued(&[Scope::LibraryRead], 3600, NOW).record;
    let mut mine_b = issued(&[Scope::StreamRead], 3600, NOW).record;
    let mut theirs = issued(&[Scope::LibraryRead], 3600, NOW).record;
    mine_a.user_id = USER.to_string();
    mine_b.user_id = USER.to_string();
    theirs.user_id = OTHER_USER.to_string();
    revoke_credential(&mut mine_b, NOW + 5);
    let mut rows = vec![mine_a, mine_b, theirs];

    let revoked = revoke_all_for_user(&mut rows, USER);
    assert_eq!(revoked, 1, "only the unrevoked user row transitions");
    assert!(rows[0].revoked_at.is_some(), "user row revoked");
    assert_eq!(
        rows[1].revoked_at,
        Some(NOW + 5),
        "already-revoked row untouched"
    );
    assert_eq!(rows[2].revoked_at, None, "another user's row untouched");

    assert_eq!(revoke_all_for_user(&mut rows, USER), 0);

    assert_eq!(revoke_all_for_user(&mut rows, ""), 0);
    assert_eq!(rows[2].revoked_at, None);
}

#[test]
fn revoke_all_with_empty_user_id_never_matches_blank_owner_rows() {
    let mut blank = issued(&[Scope::LibraryRead], 3600, NOW).record;
    blank.user_id = String::new();
    let mut rows = vec![blank];
    assert_eq!(revoke_all_for_user(&mut rows, ""), 0);
    assert_eq!(
        rows[0].revoked_at, None,
        "an empty user id must never revoke anything"
    );
}

fn canonical_route(scope: Scope) -> (&'static str, &'static str) {
    match scope {
        Scope::LibraryRead => ("GET", "/v1/search"),
        Scope::PlaylistsWrite => ("POST", "/v1/playlists"),
        Scope::PlaysWrite => ("POST", "/v1/plays"),
        Scope::StreamRead => ("GET", "/v1/stream"),
        Scope::IngestSubmit => ("POST", "/v1/ingest"),
        Scope::RequestsWrite => ("POST", "/v1/track-requests"),
    }
}

#[test]
fn scope_matrix_scope_a_cannot_reach_scope_b() {
    let scopes = [
        Scope::LibraryRead,
        Scope::PlaylistsWrite,
        Scope::PlaysWrite,
        Scope::StreamRead,
        Scope::IngestSubmit,
        Scope::RequestsWrite,
    ];
    for held in scopes {
        let cred = issued(&[held], 3600, NOW);
        for target in scopes {
            let (method, path) = canonical_route(target);
            assert_eq!(
                scope_for_operation(method, path),
                RouteDecision::Bearer(target),
                "canonical route for {} must require itself",
                target.as_str()
            );
            let got = authorize(
                &cred.record,
                &cred.display_once,
                target,
                NOW,
                USER,
                &peppers_current_v1(),
            );
            if held == target {
                assert_eq!(got, Ok(()), "own scope {held:?} must authorize");
            } else {
                assert_eq!(
                    got,
                    Err(CredentialError::Forbidden),
                    "scope {} on a {} route must be forbidden by name",
                    held.as_str(),
                    target.as_str()
                );
                assert_eq!(CredentialError::Forbidden.code(), "forbidden");
                assert_eq!(CredentialError::Forbidden.http_status(), 403);
            }
        }
    }

    let multi = issued(&[Scope::LibraryRead, Scope::StreamRead], 3600, NOW);
    for scope in [Scope::LibraryRead, Scope::StreamRead] {
        ok_authorize(&multi.record, &multi.display_once, scope);
    }
    assert_eq!(
        authorize(
            &multi.record,
            &multi.display_once,
            Scope::IngestSubmit,
            NOW,
            USER,
            &peppers_current_v1()
        ),
        Err(CredentialError::Forbidden),
        "unheld scope on a multi-scope credential is forbidden"
    );

    let bare = issued(&[], 3600, NOW);
    for scope in scopes {
        assert_eq!(
            authorize(
                &bare.record,
                &bare.display_once,
                scope,
                NOW,
                USER,
                &peppers_current_v1()
            ),
            Err(CredentialError::Forbidden),
            "scopeless credential must be forbidden everywhere"
        );
    }
}

#[test]
fn route_map_is_exhaustive_and_default_deny() {
    use RouteDecision::{Bearer, Deny, SessionOnly};
    let cases: &[(&str, &str, RouteDecision)] = &[
        ("GET", "/v1/library", Bearer(Scope::LibraryRead)),
        ("GET", "/v1/artists", Bearer(Scope::LibraryRead)),
        ("GET", "/v1/releases", Bearer(Scope::LibraryRead)),
        ("GET", "/v1/releases/rel_123", Bearer(Scope::LibraryRead)),
        ("GET", "/v1/tracks", Bearer(Scope::LibraryRead)),
        ("GET", "/v1/search", Bearer(Scope::LibraryRead)),
        ("HEAD", "/v1/search", Bearer(Scope::LibraryRead)),
        ("GET", "/v1/playlists", Bearer(Scope::LibraryRead)),
        ("GET", "/v1/playlists/pl_1", Bearer(Scope::LibraryRead)),
        ("GET", "/v1/library", Bearer(Scope::LibraryRead)),
        ("POST", "/v1/playlists", Bearer(Scope::PlaylistsWrite)),
        ("PUT", "/v1/playlists/pl_1", Bearer(Scope::PlaylistsWrite)),
        ("PATCH", "/v1/playlists/pl_1", Bearer(Scope::PlaylistsWrite)),
        (
            "DELETE",
            "/v1/playlists/pl_1",
            Bearer(Scope::PlaylistsWrite),
        ),
        ("POST", "/v1/plays", Bearer(Scope::PlaysWrite)),
        ("GET", "/v1/stream", Bearer(Scope::StreamRead)),
        ("GET", "/v1/stream/tr_1", Bearer(Scope::StreamRead)),
        ("POST", "/v1/ingest", Bearer(Scope::IngestSubmit)),
        ("POST", "/v1/ingest/jobs", Bearer(Scope::IngestSubmit)),
        ("GET", "/v1/me", SessionOnly),
        ("PUT", "/v1/me", SessionOnly),
        ("GET", "/v1/me/hidden", SessionOnly),
        ("GET", "/v1/me/settings", SessionOnly),
        ("PUT", "/v1/me/settings", SessionOnly),
        ("GET", "/v1/me/mixes", SessionOnly),
        ("GET", "/v1/me/taste-exclusions", SessionOnly),
        ("GET", "/v1/indexers", SessionOnly),
        ("POST", "/v1/indexers", SessionOnly),
        ("GET", "/v1/operations/op_1", SessionOnly),
        ("POST", "/v1/libraries/lib_1/members", SessionOnly),
        ("DELETE", "/v1/libraries/lib_1", SessionOnly),
        ("POST", "/v1/credentials", SessionOnly),
        ("GET", "/v1/credentials", SessionOnly),
        ("DELETE", "/v1/credentials/cred_1", SessionOnly),
        ("POST", "/v1/auth/passkey/login/start", SessionOnly),
        ("POST", "/v1/session/refresh", SessionOnly),
        ("POST", "/v1/session/revoke-all", SessionOnly),
        ("DELETE", "/v1/account", SessionOnly),
        ("POST", "/v1/billing/checkout", SessionOnly),
        ("GET", "/v1/admin/settings", SessionOnly),
        (
            "PUT",
            "/v1/admin/settings/invite_default_expiry_days",
            SessionOnly,
        ),
        ("PUT", "/v1/admin/users/u_1/role", SessionOnly),
        ("GET", "/v1/vault", Deny),
        ("PUT", "/v1/vault", Deny),
        ("DELETE", "/v1/vault", Deny),
        ("POST", "/v1/vault/test", Deny),
        ("POST", "/v1/vault/test-connection", Deny),
        ("POST", "/v1/operations/op_1", Deny),
        ("GET", "/v1/libraries/lib_1", Deny),
        ("POST", "/v1/search", Deny),
        ("DELETE", "/v1/tracks", Deny),
        ("PUT", "/v1/stream", Deny),
        ("DELETE", "/v1/plays", Deny),
        ("GET", "/v1/ingest", Deny),
        ("DELETE", "/v1/playlists", Deny),
        ("POST", "/v1/admin/settings", Deny),
        ("GET", "/v1/admin/settings/invite_default_expiry_days", Deny),
        ("PUT", "/v1/admin/settings/", Deny),
        ("PUT", "/v1/admin/settings/a/b", Deny),
        ("PUT", "/v1/admin/users/u_1", Deny),
        ("PUT", "/v1/admin/users/u_1/roles", Deny),
        ("PUT", "/v1/admin/users//role", Deny),
        ("GET", "/v1/admin/users/u_1/role", Deny),
        ("GET", "/v1/nope", Deny),
        ("GET", "/", Deny),
        ("", "", Deny),
        ("get", "/v1/search", Deny),
        ("post", "/v1/plays", Deny),
    ];
    for (method, path, want) in cases {
        assert_eq!(
            scope_for_operation(method, path),
            *want,
            "{method} {path} must resolve to {want:?}"
        );
    }
}

#[test]
fn session_material_never_authenticates_as_bearer() {
    let cred = issued(&[Scope::LibraryRead], 3600, NOW);

    let secret = b"synthetic-session-secret-at-least-32!".to_vec();
    let session_token = session::issue_session(&secret, USER, NOW, 3600).expect("session issues");
    assert_eq!(
        authorize(
            &cred.record,
            &session_token,
            Scope::LibraryRead,
            NOW,
            USER,
            &peppers_current_v1()
        ),
        Err(CredentialError::Unauthenticated),
        "a valid session token must not authenticate as a bearer credential"
    );

    assert_eq!(
        extract_bearer_key(Some("__Host-nntune-session=abc123")),
        Err(CredentialError::Unauthenticated),
        "cookie material is not a Bearer token"
    );
}

#[test]
fn diagnostics_name_names_never_secrets() {
    let cred = issued(&[Scope::LibraryRead], 3600, NOW);
    let secret = cred.display_once.clone();
    let sensitive = [
        secret.as_str(),
        secret.trim_start_matches(CREDENTIAL_PREFIX),
        cred.record.key_hmac.as_str(),
    ];

    for surface in [
        format!("{:?}", cred.record),
        format!(
            "{:?}",
            Pepper {
                version: 1,
                bytes: PEPPER_V1,
            }
        ),
        format!("{}", CredentialError::Unauthenticated),
        format!("{}", CredentialError::Forbidden),
        format!("{:?}", CredentialError::Unauthenticated),
        format!("{:?}", CredentialError::Forbidden),
        CredentialError::Unauthenticated.code().to_string(),
        CredentialError::Forbidden.code().to_string(),
    ] {
        for needle in sensitive {
            assert!(
                !surface.contains(needle),
                "diagnostic surface must never carry secret material: {surface:?}"
            );
        }
    }

    let debug = format!("{:?}", cred.record);
    assert!(
        debug.contains(&cred.record.id),
        "Debug names the credential id"
    );
    assert!(
        debug.contains(&cred.record.key_prefix),
        "Debug names the non-secret listing prefix"
    );

    assert_eq!(CredentialError::Unauthenticated.code(), "unauthorized");
    assert_eq!(CredentialError::Unauthenticated.http_status(), 401);
    assert_eq!(CredentialError::Forbidden.code(), "forbidden");
    assert_eq!(CredentialError::Forbidden.http_status(), 403);
    assert_eq!(
        CredentialError::Unauthenticated.to_string(),
        "invalid credential"
    );
    assert_eq!(CredentialError::Forbidden.to_string(), "insufficient scope");
}
