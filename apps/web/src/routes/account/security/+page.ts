import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient, ApiError } from '#lib/api/client.js';
import { captureAuthFence } from '#lib/auth-fence.js';
import { clearSignedInEmail } from '#lib/signed-in-email.js';
import { invalidateLibraryCache } from '#lib/library/cache.js';

export const ssr = false;

export const load = (async ({ fetch }) => {
	const owner = await captureAuthFence();
	// Browsers without Web Locks never get a fence and keep the status-only probe;
	// with Web Locks, a refused capture may mean an auth transition is in flight.
	if (!owner && typeof window !== 'undefined' && globalThis.navigator?.locks) return { sessionCheckFailed: true };
	const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, fetchFn: fetch, session: owner && { owner } });
	const probe = () => client.get<unknown>('/v1/me/subscription').then(() => true, (error: unknown) => error);
	const result = owner ? await (await owner.run(() => ({ result: probe() })))?.result : await probe();
	if (result instanceof ApiError && result.status === 401) {
		const clear = async () => {
			clearSignedInEmail();
			await invalidateLibraryCache(401);
			return true;
		};
		const signedOut = owner ? await owner.run(clear) : await clear();
		if (signedOut) throw redirect(307, '/login');
	}
	return { sessionCheckFailed: result !== true || (owner !== undefined && !owner.isCurrent()) };
}) satisfies PageLoad;
