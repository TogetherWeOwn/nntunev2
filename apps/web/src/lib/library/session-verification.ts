import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, protectedPlayerFlag } from '../api/client.js';
import { noteProtectedPlayer } from '../player/protected/capability.js';
import { SESSION_BINDING_HEADER, validSessionBinding as validBinding, type AccountSession } from '../auth-fence.js';
import type { EarlierSignIn } from './cache.js';

export { validBinding };

export type VerifiedSession = { binding: string; protectedPlayer: boolean; earlier?: EarlierSignIn };

/** An API from before does not say. That is no answer, unless the name is one that no sign-in can have. */
const sameMember = (earlier: string, said: unknown) => typeof said === 'boolean' ? { sameMember: said } : validBinding(earlier) ? {} : { sameMember: false };

export async function readSession(signal: AbortSignal, owner: AccountSession, earlier?: string): Promise<VerifiedSession | null> {
	try {
		const result = await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal, session: { owner } })
			.get<{ session_binding?: unknown; protected_player?: unknown; same_member?: unknown }>(
				'/v1/me/likes/session', earlier ? { [SESSION_BINDING_HEADER]: earlier } : undefined);
		if (!validBinding(result?.session_binding)) throw new Error('Missing verified session binding');
		const protectedPlayer = protectedPlayerFlag(result);
		noteProtectedPlayer(result.session_binding, protectedPlayer);
		return { binding: result.session_binding, protectedPlayer, ...(earlier && { earlier: { signIn: earlier, ...sameMember(earlier, result.same_member) } }) };
	} catch (error) {
		if (error instanceof ApiError && (error.status === 401 || error.status === 403)) return null;
		throw error;
	}
}

export async function readSessionBinding(signal: AbortSignal, owner: AccountSession): Promise<string | null> {
	return (await readSession(signal, owner))?.binding ?? null;
}

export async function verifyLibrarySession(binding: string, signal: AbortSignal, owner: AccountSession): Promise<boolean> {
	return (await readSessionBinding(signal, owner)) === binding;
}
