import { captureAuthFence, type AccountSession } from '../auth-fence.js';
import {
	browserStorage, establishVerifiedLibraryScope, hasUnsent, libraryContextKey, libraryScopeBinding, LIBRARY_SAVED_KEY, type SnapshotStorage
} from './cache.js';
import { readSessionBinding } from './session-verification.js';
import { hasOthers, lockAll } from './unsent.js';

export { forget, lockOwn, openOwn, signInMark } from './unsent.js';

type Answer = { generation: string; signIn?: string | null };
let pending: Promise<Answer | undefined> | undefined;

/** Must be done before the storage goes to `binding`: playlists of anyone else that never reached the server are locked. Throws if that fails. */
export async function lockUnsent(session: SnapshotStorage, owner: AccountSession, binding: string): Promise<void> {
	if (hasUnsent()) await lockAll(session, owner, binding);
}

function ask(session: SnapshotStorage) {
	return (pending = (async () => {
		try {
			const fence = await captureAuthFence();
			if (!fence) return;
			let signIn: string | null | undefined;
			try {
				const binding = await readSessionBinding(fence.signal, fence);
				if (binding) {
					await lockUnsent(session, fence, binding);
					await fence.run(() => {
						establishVerifiedLibraryScope(session, binding);
						signIn = binding;
					});
				} else signIn = null;
			} catch {}
			return { generation: fence.generation, signIn };
		} finally {
			pending = undefined;
		}
	})());
}

export async function ensureLibraryScope(): Promise<string | undefined> {
	const session = browserStorage('session');
	if (!session) return;
	if (libraryContextKey(session, LIBRARY_SAVED_KEY)) {
		const signIn = libraryScopeBinding(session);
		if (!signIn || !hasUnsent() || !(await hasOthers(session, signIn))) return;
	}
	return (await (pending ?? ask(session)))?.generation;
}

/**
 * Asks who is signed in even if this tab knew, because the cookie of another sign-in can arrive without any other sign of it in the browser.
 * The storage then goes to that one. Null if nobody is, undefined if the server did not say.
 */
export async function confirmSignIn(): Promise<string | null | undefined> {
	const session = browserStorage('session');
	// One that is under way can have asked before the cookie came.
	while (pending) await pending;
	return session ? (await ask(session))?.signIn : undefined;
}
