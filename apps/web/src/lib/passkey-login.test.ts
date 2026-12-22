import { afterEach, expect, it, vi } from 'vitest';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
vi.mock('#lib/library/cache.js', () => {
	throw new Error('chunk failed to load');
});

import { signInWithPasskey } from './passkey-login.js';

afterEach(() => vi.unstubAllGlobals());

it('does not finish the sign-in when the library purge cannot load', async () => {
	const bytes = new Uint8Array([1, 2, 3]).buffer;
	class Credential {
		id = 'credential-id';
		rawId = bytes;
		type = 'public-key';
		authenticatorAttachment = 'platform';
		response = { clientDataJSON: bytes, authenticatorData: bytes, signature: bytes, userHandle: null };
		getClientExtensionResults = () => ({});
	}
	vi.stubGlobal('PublicKeyCredential', Credential);
	vi.stubGlobal('navigator', { credentials: { get: async () => new Credential() } });
	const fetchFn = vi.fn<typeof fetch>(async () =>
		Response.json({ challenge: 'AQID', rp_id: 'example.test', allow_credentials: [] }));
	vi.stubGlobal('fetch', fetchFn);

	await expect(signInWithPasskey('ada@example.com', new AbortController().signal)).rejects.toMatchObject({ cause: { message: 'chunk failed to load' } });
	expect(fetchFn.mock.calls.map(([url]) => String(url))).toEqual(['https://api.example.test/v1/auth/passkey/login/start']);
});
