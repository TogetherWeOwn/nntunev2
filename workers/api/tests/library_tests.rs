//! Acceptance tests for the native genre/playlist slice.
//!
//! Written first (TDD RED): these fail until `nntune_api::library`
//! implements the module. Every test asserts real behavior against
//! in-memory rows; no network or database is contacted. The HTTP +
//! Hyperdrive Worker entry reuses these pure rules plus the parameterized
//! statements; it must map [`LibraryError::http_status`] to the response
//! status so unauthenticated `/api/genres` + `/api/playlists` return 401.

use nntune_api::library::{self, LibraryError};

// --- Fixtures ---------------------------------------------------------------

fn genre_rows() -> Vec<library::GenreRow> {
    vec![
        library::GenreRow {
            internal_id: 1,
            public_id: "g-alice-private-opaque-01".into(),
            owner_user_id: "user-alice".into(),
            name: "Alice Private".into(),
            is_public: false,
        },
        library::GenreRow {
            internal_id: 2,
            public_id: "g-alice-public-opaque-02".into(),
            owner_user_id: "user-alice".into(),
            name: "Alice Public".into(),
            is_public: true,
        },
        library::GenreRow {
            internal_id: 3,
            public_id: "g-bob-private-opaque-03".into(),
            owner_user_id: "user-bob".into(),
            name: "Bob Private".into(),
            is_public: false,
        },
        library::GenreRow {
            internal_id: 4,
            public_id: "g-bob-public-opaque-04".into(),
            owner_user_id: "user-bob".into(),
            name: "Bob Public".into(),
            is_public: true,
        },
    ]
}

fn playlist_rows() -> Vec<library::PlaylistRow> {
    vec![
        library::PlaylistRow {
            internal_id: 11,
            public_id: "p-alice-private-opaque-11".into(),
            owner_user_id: "user-alice".into(),
            name: "Alice Mix".into(),
            items: vec!["track-opaque-a".into()],
            is_public: false,
        },
        library::PlaylistRow {
            internal_id: 12,
            public_id: "p-alice-public-opaque-12".into(),
            owner_user_id: "user-alice".into(),
            name: "Alice Party".into(),
            items: vec![],
            is_public: true,
        },
        library::PlaylistRow {
            internal_id: 13,
            public_id: "p-bob-private-opaque-13".into(),
            owner_user_id: "user-bob".into(),
            name: "Bob Mix".into(),
            items: vec!["track-opaque-b".into()],
            is_public: false,
        },
        library::PlaylistRow {
            internal_id: 14,
            public_id: "p-bob-public-opaque-14".into(),
            owner_user_id: "user-bob".into(),
            name: "Bob Party".into(),
            items: vec![],
            is_public: true,
        },
    ]
}

// --- Unauthenticated callers get 401 ----------------------------------------

#[test]
fn unauthenticated_list_returns_401() {
    assert_eq!(
        library::list_genres(None, &genre_rows()),
        Err(LibraryError::Unauthorized)
    );
    assert_eq!(
        library::list_playlists(None, &playlist_rows()),
        Err(LibraryError::Unauthorized)
    );
    assert_eq!(LibraryError::Unauthorized.http_status(), 401);
}

#[test]
fn unauthenticated_read_returns_401_not_404() {
    // Auth runs before existence checks: no oracle for anonymous callers.
    assert_eq!(
        library::get_genre(None, &genre_rows(), "g-bob-public-opaque-04"),
        Err(LibraryError::Unauthorized)
    );
    assert_eq!(
        library::get_playlist(None, &playlist_rows(), "p-bob-public-opaque-14"),
        Err(LibraryError::Unauthorized)
    );
}

#[test]
fn read_other_private_returns_404_without_existence_oracle() {
    assert_eq!(
        library::get_genre(Some("user-alice"), &genre_rows(), "g-bob-private-opaque-03"),
        Err(LibraryError::NotFound)
    );
    assert_eq!(
        library::get_playlist(
            Some("user-alice"),
            &playlist_rows(),
            "p-bob-private-opaque-13"
        ),
        Err(LibraryError::NotFound)
    );
    assert_eq!(LibraryError::NotFound.http_status(), 404);
}

#[test]
fn unknown_ids_return_404_for_authenticated_callers() {
    assert_eq!(
        library::get_genre(Some("user-alice"), &genre_rows(), "g-missing"),
        Err(LibraryError::NotFound)
    );
    assert_eq!(
        library::authorize_genre_update(
            Some("user-alice"),
            &genre_rows(),
            "g-missing",
            "Renamed",
            false
        ),
        Err(LibraryError::NotFound)
    );
    assert_eq!(
        library::authorize_playlist_delete(Some("user-alice"), &playlist_rows(), "p-missing"),
        Err(LibraryError::NotFound)
    );
}
