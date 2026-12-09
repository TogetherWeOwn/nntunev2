import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { notifyLocalAuthTransition } from '#lib/auth-transition.js';
import { clearSignedInEmail } from '#lib/signed-in-email.js';
import { clearToasts, pushToast, showRequestReference } from './toasts.js';

let signingOut = false;

// Sign-out from the account menu. Same boundary crossing as the security page (drop this tab's
// library snapshots and identity label, broadcast the transition, then leave for /login); the API
// client stays out of the layout chunk via a dynamic import. A refused sign-out keeps the session
// and reports through a toast, never through chrome text.
export async function signOut(): Promise<void> {
	if (signingOut) return;
	signingOut = true;
	let cache!: typeof import('#lib/library/cache.js');
	try {
		// Load the purge before the request: a failed import must not follow a successful sign-out.
		const [{ ApiClient, ApiError }, loaded] = await Promise.all([
			import('#lib/api/client.js'),
			import('#lib/library/cache.js')
		]);
		cache = loaded;
		const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
		try {
			await client.logout();
		} catch (error) {
			if (error instanceof ApiError && error.status !== 401) showRequestReference(error.requestId);
			if (!(error instanceof ApiError) || error.status !== 401) throw error;
			// A 401 means the session is already gone: cross the boundary
			// exactly like a successful sign-out.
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
