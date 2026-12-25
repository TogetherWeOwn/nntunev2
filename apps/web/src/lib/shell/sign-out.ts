import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { notifyLocalAuthTransition } from '#lib/auth-transition.js';
import { clearSignedInEmail } from '#lib/signed-in-email.js';
import { clearToasts, pushToast, showRequestReference } from './toasts.js';

let signingOut = false;

export async function signOut(): Promise<void> {
	if (signingOut) return;
	signingOut = true;
	let cache!: typeof import('#lib/library/cache.js');
	try {
		const [{ ApiClient, ApiError }, loaded, { afterEdits }] = await Promise.all([
			import('#lib/api/client.js'),
			import('#lib/library/cache.js'),
			import('#lib/library/member-playlists.svelte.js')
		]);
		cache = loaded;
		const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
		try {
			if (!await afterEdits(() => client.logout().then(() => true))) {
				signingOut = false;
				return;
			}
		} catch (error) {
			if (error instanceof ApiError && error.status !== 401) showRequestReference(error.requestId);
			if (!(error instanceof ApiError) || error.status !== 401) throw error;
		}
	} catch {
		pushToast('Could not sign out. Please try again.');
		signingOut = false;
		return;
	}
	clearToasts();
	const purge = cache.invalidateLibraryCache();
	clearSignedInEmail();
	notifyLocalAuthTransition();
	await purge;
	signingOut = false;
	window.location.href = '/login';
}
