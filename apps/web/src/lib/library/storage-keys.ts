// Storage keys the root layout reads without loading the library cache module.
// `cache.ts` re-exports both.

export const LIBRARY_AUTH_TRANSITION_KEY = 'nntune.library.auth-transition.v1';
/**
 * Base key for device-local favorites. Values live in `localStorage` under
 * `${LIBRARY_FAVORITES_KEY}.${auth-context}` — the same session auth-context
 * scoping discipline as the snapshot keys — as a JSON array of track-id
 * strings. The bare base key is the legacy unscoped value, cleared (never
 * read) at the auth boundary.
 */
export const LIBRARY_FAVORITES_KEY = 'nntune.library.favorites.v1';
