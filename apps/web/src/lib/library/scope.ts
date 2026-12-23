import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { captureAuthFence, type AccountSession } from '../auth-fence.js';
import {
	browserStorage, changedPlaylists, earlierSignIn, establishVerifiedLibraryScope, hasAccessOfNobody, libraryContextKey, libraryScopeBinding, LIBRARY_SAVED_KEY,
	type HeldPlaylists, type SnapshotStorage
} from './cache.js';

type Answer = { generation: string; signIn?: string };
let pending: Promise<Answer | undefined> | undefined;

/** Looks for the playlists with an unanswered change among those of the one who is signed in. A change that another tab stores after this has asked is not decided. */
async function heldPlaylists(owner: AccountSession): Promise<HeldPlaylists | undefined> {
	const ids = changedPlaylists();
	if (!ids.length) return;
	try {
		// Not `PlaylistClient`: a second place that loads it puts `/login` over its first-load limit.
		const { ApiClient, isNonEmptyString } = await import('../api/client.js');
		const { playlists } = await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }).get<{ playlists: { id: unknown }[] }>('/v1/me/playlists');
		const known = playlists.map(({ id }) => id);
		if (known.every(isNonEmptyString)) return new Map(ids.map((id) => [id, known.includes(id)]));
	} catch {}
}

function ask(session: SnapshotStorage, look = false) {
	return (pending = (async () => {
		try {
			const fence = await captureAuthFence();
			if (!fence) return;
			let signIn: string | undefined;
			try {
				const { readSession } = await import('./session-verification.js');
				const asked: string[] = [];
				let earlier = earlierSignIn();
				do {
					if (earlier) asked.push(earlier);
					const named = await readSession(fence.signal, fence, earlier);
					if (!named) break;
					// A cookie never goes back to an earlier sign-in, so a list read after the name is not of anyone before.
					const held = look || hasAccessOfNobody() || (named.earlier && named.earlier.sameMember === undefined) ? await heldPlaylists(fence) : undefined;
					await fence.run(() => {
						establishVerifiedLibraryScope(session, named.binding, named.earlier, held);
						signIn = named.binding;
					});
					// There can be playlists of more than one, and another tab can have brought in one more.
					earlier = earlierSignIn(named.binding, asked);
				} while (earlier);
			} catch {}
			return { generation: fence.generation, signIn };
		} finally {
			pending = undefined;
		}
	})());
}

export async function ensureLibraryScope(): Promise<string | undefined> {
	const session = browserStorage('session');
	const signIn = libraryScopeBinding(session);
	if (!session || (libraryContextKey(session, LIBRARY_SAVED_KEY) && !(signIn && earlierSignIn(signIn)))) return;
	return (await (pending ?? ask(session)))?.generation;
}

/**
 * Asks who is signed in even if this tab knew, because the cookie of another sign-in can arrive without any other sign of it in the browser.
 * The storage then goes to that one. With `look`, a change to a playlist that is gone goes too. Undefined if the server did not say.
 */
export async function confirmSignIn(look = false): Promise<string | undefined> {
	const session = browserStorage('session');
	// One that is under way can have asked before the cookie came.
	while (pending) await pending;
	return session ? (await ask(session, look))?.signIn : undefined;
}
