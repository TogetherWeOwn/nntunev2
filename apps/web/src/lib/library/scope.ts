import { captureAuthFence } from '../auth-fence.js';
import { browserStorage, establishVerifiedLibraryScope, libraryContextKey, LIBRARY_SAVED_KEY } from './cache.js';

let pending: Promise<string | undefined> | undefined;

export function ensureLibraryScope(): Promise<string | undefined> {
	const session = browserStorage('session');
	if (!session || libraryContextKey(session, LIBRARY_SAVED_KEY)) return Promise.resolve(undefined);
	return (pending ??= (async () => {
		try {
			const fence = await captureAuthFence();
			if (!fence) return;
			try {
				const { readSessionBinding } = await import('./session-verification.js');
				const binding = await readSessionBinding(fence.signal, fence);
				if (binding) await fence.run(() => establishVerifiedLibraryScope(session, binding));
			} catch {}
			return fence.generation;
		} finally {
			pending = undefined;
		}
	})());
}
