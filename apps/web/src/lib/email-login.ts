import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '#lib/api/client.js';
import { askedPath, noteReturnHint } from '#lib/return-path.js';

/** Emails a sign-in link bound to the asked-for page. Says whether opening it leads back there. */
export async function emailSignInLink(email: string, signal: AbortSignal): Promise<boolean> {
	const next = askedPath();
	await new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }).requestMagicLink(email, signal, next);
	if (signal.aborted) return false;
	noteReturnHint(next);
	return next !== null;
}
