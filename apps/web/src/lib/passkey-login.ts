import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '#lib/api/client.js';
import { askedPath } from '#lib/return-path.js';
import { stashSignedInEmail } from '#lib/signed-in-email.js';
import { serializePublicKeyCredential, toRequestOptions } from '#lib/webauthn.js';

export async function signInWithPasskey(email: string, signal: AbortSignal): Promise<void> {
	const next = askedPath();
	const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL });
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
	const { invalidateLibraryCache } = await import('#lib/library/cache.js');
	if (signal.aborted) return;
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
	await invalidateLibraryCache('signin');
	if (!signal.aborted) window.location.href = next ?? '/library';
}
