import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { notifyLocalAuthTransition } from '#lib/auth-transition.js';
import { signingOut } from './signing-out.svelte.js';
import { clearToasts, pushToast, showRequestReference } from './toasts.js';

export async function signOut(): Promise<void> {
	const token = signingOut.begin('local');
	if (!token) return;
	let pressedGen: string | null = null;
	try { pressedGen = window.localStorage.getItem('nntune.auth.generation.v1'); } catch {}
	let cache!: typeof import('#lib/library/cache.js');
	let clearSignedInEmail!: typeof import('#lib/signed-in-email.js').clearSignedInEmail;
	try {
		try {
			const [{ ApiClient, ApiError }, loaded, playlists, email] = await Promise.all([
				import('#lib/api/client.js'),
				import('#lib/library/cache.js'),
				import('#lib/library/member-playlists.svelte.js').catch(() => null),
				import('#lib/signed-in-email.js')
			]);
			if (pressedGen) {
				let currentGen: string | null = null;
				try { currentGen = window.localStorage.getItem('nntune.auth.generation.v1'); } catch {}
				if (currentGen !== pressedGen) return;
			}
			cache = loaded;
			clearSignedInEmail = email.clearSignedInEmail;
			const logout = (fetchFn?: typeof fetch) =>
				new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, fetchFn }).logout().then(() => true);
			try {
				if (!await (playlists ? playlists.afterEdits('/v1/session/logout', logout, pressedGen) : logout())) {
					return;
				}
			} catch (error) {
				if (error instanceof ApiError && error.status !== 401) showRequestReference(error.requestId);
				if (!(error instanceof ApiError) || error.status !== 401) throw error;
			}
		} catch {
			pushToast('Could not sign out. Please try again.', { alert: true });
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
