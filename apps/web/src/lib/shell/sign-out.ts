import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { notifyLocalAuthTransition } from '#lib/auth-transition.js';
import { clearSignedInEmail } from '#lib/signed-in-email.js';
import { signingOut } from './signing-out.svelte.js';
import { clearToasts, pushToast, showRequestReference } from './toasts.js';

export async function signOut(): Promise<void> {
	const token = signingOut.begin('local');
	if (!token) return;
	let cache!: typeof import('#lib/library/cache.js');
	try {
		try {
			const [{ ApiClient, ApiError }, loaded, playlists] = await Promise.all([
				import('#lib/api/client.js'),
				import('#lib/library/cache.js'),
				import('#lib/library/member-playlists.svelte.js').catch(() => null)
			]);
			cache = loaded;
			const logout = (fetchFn?: typeof fetch) =>
				new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, fetchFn }).logout().then(() => true);
			try {
				if (!await (playlists ? playlists.afterEdits('/v1/session/logout', logout) : logout())) {
					return;
				}
			} catch (error) {
				if (error instanceof ApiError && error.status !== 401) showRequestReference(error.requestId);
				if (!(error instanceof ApiError) || error.status !== 401) throw error;
			}
		} catch {
			pushToast('Could not sign out. Please try again.');
			return;
		}
		clearToasts();
		const purge = cache.invalidateLibraryCache();
		clearSignedInEmail();
		notifyLocalAuthTransition();
		await purge;
		window.location.href = '/login';
	} finally {
		signingOut.end(token);
	}
}
