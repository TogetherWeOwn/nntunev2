import { captureAuthFence } from '../auth-fence.js';
import { browserStorage, establishVerifiedLibraryScope, libraryContextKey, LIBRARY_SAVED_KEY } from './cache.js';

let pending: Promise<string | undefined> | undefined;

/**
 * Give this tab a verified device scope without waiting for a library listing, so
 * saves made on any signed-in page can persist. Signed out, offline or fenced out
 * leaves the scope unset and callers keep their data in memory. Resolves to the auth
 * generation it ran under, if it got that far.
 */
export function ensureLibraryScope(): Promise<string | undefined> {
	const session = browserStorage('session');
	if (!session || libraryContextKey(session, LIBRARY_SAVED_KEY)) return Promise.resolve(undefined);
	return (pending ??= (async () => {
		try {
			const fence = await captureAuthFence();
			if (!fence) return;
			try {
				// Loaded on use: a static import here splits shared API code out of every library first load.
				const { readSessionBinding } = await import('./session-verification.js');
				const binding = await readSessionBinding(fence.signal, fence);
				if (binding) await fence.run(() => establishVerifiedLibraryScope(session, binding));
			} catch {
				// Unverified: the change stays in memory for this visit.
			}
			return fence.generation;
		} finally {
			pending = undefined;
		}
	})());
}
