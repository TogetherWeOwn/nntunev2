import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '#lib/api/client.js';
import { stashSignedInEmail } from '#lib/signed-in-email.js';
import { serializePublicKeyCredential, toRequestOptions } from '#lib/webauthn.js';

// The sign-in ceremony. /login loads it on the passkey click, so the first load skips it. It
// leaves the page when it succeeds; any failure rejects for the page to map to a message.
export async function signInWithPasskey(email: string, signal: AbortSignal): Promise<void> {
	const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
	// Email-first login: the API answers the same shape for known
	// and unknown addresses (never an oracle) with an empty
	// allow-list, and the browser offers any local credential.
	const options = await client.loginStart(email, signal);
	if (signal.aborted) return;
	const assertion = await navigator.credentials.get({
		signal,
		publicKey: toRequestOptions({
			challenge: options.challenge,
			rpId: options.rp_id,
			allowCredentials: []
		})
	});
	if (signal.aborted) return;
	if (!(assertion instanceof PublicKeyCredential)) {
		throw new Error('no public-key credential');
	}
	const serialized = serializePublicKeyCredential(assertion);
	const response = serialized.response as Record<string, unknown>;
	const authenticatorData = response.authenticatorData;
	const clientDataJSON = response.clientDataJSON;
	const signature = response.signature;
	const credentialId = serialized.id;
	if (
		typeof authenticatorData !== 'string' ||
		typeof clientDataJSON !== 'string' ||
		typeof signature !== 'string' ||
		typeof credentialId !== 'string'
	) {
		throw new Error('credential missing assertion fields');
	}
	// Load the purge before the request: a failed import must not follow a signed-in session.
	const { invalidateLibraryCache } = await import('#lib/library/cache.js');
	if (signal.aborted) return;
	// Exact finish shape (the API rejects unknown fields).
	await client.loginFinish(
		{
			challenge: options.challenge,
			credentialId,
			authenticatorData,
			clientDataJson: clientDataJSON,
			signature
		},
		signal
	);
	if (signal.aborted) return;
	stashSignedInEmail(email);
	await invalidateLibraryCache();
	if (!signal.aborted) window.location.href = '/library';
}
