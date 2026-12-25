import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '#lib/api/client.js';
import { askedPath, keepReturnPath } from '#lib/return-path.js';

/** Emails a sign-in link. Says whether opening it in this browser leads back to the page that was asked for. */
export async function emailSignInLink(email: string, signal: AbortSignal): Promise<boolean> {
	await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }).requestMagicLink(email, signal);
	return !signal.aborted && keepReturnPath(askedPath());
}
