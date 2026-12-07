//! Test-only native REST surface contract; fixtures and identifiers are synthetic.
//! Builder must not edit this acceptance file. Expected failures are assertion-RED,
//! not missing APIs: use the existing router and authorization entry points.

use nntune_api::native_rest::{scope_for_operation, RouteDecision, Scope};

#[test]
fn playlist_item_writes_accept_exactly_one_nonempty_segment() {
    // Catch prefix-based matching that admits descendants before auth/store spend.
    for method in ["PUT", "PATCH", "DELETE"] {
        assert_eq!(
            scope_for_operation(method, "/v1/playlists/playlist-synthetic"),
            RouteDecision::Bearer(Scope::PlaylistsWrite),
            "{method} must retain the existing single-item route"
        );
        for path in [
            "/v1/playlists",
            "/v1/playlists/",
            "/v1/playlists//",
            "/v1/playlists/playlist-synthetic/",
            "/v1/playlists/playlist-synthetic/tracks",
            "/v1/playlists/playlist-synthetic/tracks/track-synthetic",
            "/v1/playlists-suffix/playlist-synthetic",
        ] {
            assert_eq!(
                scope_for_operation(method, path),
                RouteDecision::Deny,
                "{method} {path} must be denied before bearer lookup or budget spend"
            );
        }
    }
}
