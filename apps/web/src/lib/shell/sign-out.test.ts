import { afterEach, expect, it, vi } from 'vitest';
import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
import { loadSnapshot, saveSnapshot } from '#lib/library/cache.js';
import { readSignedInEmail, stashSignedInEmail } from '#lib/signed-in-email.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: '' }));

import { signOut } from './sign-out.js';

function memoryStorage() {
	const map = new Map<string, string>();
	return {
		getItem: (key: string) => map.get(key) ?? null,
		setItem: (key: string, value: string) => void map.set(key, value),
		removeItem: (key: string) => void map.delete(key)
	};
}

afterEach(() => vi.unstubAllGlobals());

it('leaves nothing of the member in the tab before going to /login', async () => {
	const session = memoryStorage();
	const location = { href: '/library' };
	vi.stubGlobal('window', { sessionStorage: session, localStorage: memoryStorage(), location });
	vi.stubGlobal('sessionStorage', session);
	vi.stubGlobal('fetch', vi.fn<typeof fetch>(async () => new Response(null, { status: 204 })));
	saveSnapshot(session, [{ id: 'track-a', title: 'Low Tide' }]);
	stashSignedInEmail('ada@example.com');
	const notified = vi.fn();
	const unsubscribe = subscribeLocalAuthTransition(notified);

	await signOut();
	unsubscribe();

	expect(loadSnapshot(session)).toBeNull();
	expect(readSignedInEmail()).toBeNull();
	expect(notified).toHaveBeenCalledOnce();
	expect(location.href).toBe('/login');
});
