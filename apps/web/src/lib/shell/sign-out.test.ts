import { afterEach, expect, it, vi } from 'vitest';
import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
import { loadSnapshot, saveSnapshot } from '#lib/library/cache.js';
import { readSignedInEmail, stashSignedInEmail } from '#lib/signed-in-email.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: '' }));

import { signOut } from './sign-out.js';
import { signingOut } from './signing-out.svelte.js';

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

it('ignores a local sign-out call while Sign out everywhere already owns the shared sign-out lock', async () => {
	const fetchMock = vi.fn<typeof fetch>(async () => new Response(null, { status: 204 }));
	vi.stubGlobal('fetch', fetchMock);
	const token = signingOut.begin('everywhere');
	expect(token).not.toBeNull();
	expect(signingOut.now).toBe(true);
	expect(signingOut.scope).toBe('everywhere');
	expect(signingOut.begin('local')).toBeNull();

	await signOut();

	expect(fetchMock).not.toHaveBeenCalled();
	expect(signingOut.scope).toBe('everywhere');
	signingOut.end(Symbol('other'));
	expect(signingOut.scope).toBe('everywhere');
	signingOut.end(token!);
	expect(signingOut.now).toBe(false);
	expect(signingOut.scope).toBeNull();
});

it('captures AUTH_GENERATION_KEY before dynamic imports so an account switch during import aborts without calling logout', async () => {
	const local = memoryStorage();
	local.setItem('nntune.auth.generation.v1', 'first');
	const session = memoryStorage();
	const location = { href: '/library' };
	vi.stubGlobal('window', { sessionStorage: session, localStorage: local, location });
	vi.stubGlobal('sessionStorage', session);
	const fetchMock = vi.fn<typeof fetch>(async () => new Response(null, { status: 204 }));
	vi.stubGlobal('fetch', fetchMock);
	vi.resetModules();
	vi.doMock('#lib/library/member-playlists.svelte.js', () => {
		local.setItem('nntune.auth.generation.v1', 'second');
		return { afterEdits: vi.fn(async () => true) };
	});
	try {
		const { signOut: freshSignOut } = await import('./sign-out.js');
		await freshSignOut();
		expect(fetchMock).not.toHaveBeenCalled();
		expect(location.href).toBe('/library');
	} finally {
		vi.doUnmock('#lib/library/member-playlists.svelte.js');
	}
});
