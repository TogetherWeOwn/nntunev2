import { listener, type ListenerOwner } from '../listener/index.svelte.js';
import { browserStorage, establishVerifiedLibraryScope, libraryContextKey, LIBRARY_SAVED_KEY } from './cache.js';

let pending: Promise<string | undefined> | undefined;

export async function ensureLibraryScopeFor(owner: ListenerOwner): Promise<string | undefined> {
	const session = browserStorage('session');
	if (!session || libraryContextKey(session, LIBRARY_SAVED_KEY) || !owner.isCurrent()) return undefined;
	try {
		const { readSessionBinding } = await import('./session-verification.js');
		const binding = await readSessionBinding(owner.signal, owner.session);
		if (binding && owner.isCurrent()) await owner.session.run(() => establishVerifiedLibraryScope(session, binding));
	} catch {}
	return owner.session.generation;
}

export function ensureLibraryScope(): Promise<string | undefined> {
	const session = browserStorage('session');
	if (!session || libraryContextKey(session, LIBRARY_SAVED_KEY)) return Promise.resolve(undefined);
	return (pending ??= (async () => {
		try {
			const owner = await listener.acquire();
			if (!owner) return;
			return await ensureLibraryScopeFor(owner);
		} finally {
			pending = undefined;
		}
	})());
}
