import { afterEach, expect, it, vi } from 'vitest';
import { signInWithPasskey } from './passkey-login.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: '' }));
vi.mock('#lib/library/cache.js', () => ({ invalidateLibraryCache: async () => {} }));

afterEach(() => vi.unstubAllGlobals());

it.each([
	['?next=%2Ftrack%2Fa%3Ft%3D9', '/track/a?t=9'],
	['?next=%2F%2Fother.example', '/library'],
	['', '/library']
])('returns to the page that started the passkey request for %s', async (search, expected) => {
	const location = { search, href: '/login' };
	vi.stubGlobal('window', { location });
	const bytes = new Uint8Array([1]).buffer;
	class Credential {
		id = 'fixture';
		rawId = bytes;
		type = 'public-key';
		response = { clientDataJSON: bytes, authenticatorData: bytes, signature: bytes, userHandle: null };
		getClientExtensionResults = () => ({});
	}
	vi.stubGlobal('PublicKeyCredential', Credential);
	vi.stubGlobal('navigator', { credentials: { get: async () => {
		location.search = '?next=%2Fplaylist%2Flater';
		return new Credential();
	} } });
	vi.stubGlobal('fetch', vi.fn<typeof fetch>()
		.mockResolvedValueOnce(Response.json({ challenge: 'AQID', rp_id: 'localhost', allow_credentials: [] }))
		.mockResolvedValueOnce(Response.json({ ok: true })));
	await signInWithPasskey('ada@example.com', new AbortController().signal);
	expect(location.href).toBe(expected);
});
