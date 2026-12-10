import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError, protectedPlayerFlag } from '../api/client.js';
import { noteProtectedPlayer } from '../player/protected/capability.js';
import { validSessionBinding as validBinding, type AccountSession } from '../auth-fence.js';

export { validBinding };

/** `protectedPlayer` is true only when the API says this account may use the protected player. */
export type VerifiedSession = { binding: string; protectedPlayer: boolean };

export async function readSession(signal: AbortSignal, owner: AccountSession): Promise<VerifiedSession | null> {
	try {
		const result = await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, signal, session: { owner } })
			.get<{ session_binding?: unknown; protected_player?: unknown }>('/v1/me/likes/session');
		if (!validBinding(result?.session_binding)) throw new Error('Missing verified session binding');
		const protectedPlayer = protectedPlayerFlag(result);
		noteProtectedPlayer(result.session_binding, protectedPlayer);
		return { binding: result.session_binding, protectedPlayer };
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
