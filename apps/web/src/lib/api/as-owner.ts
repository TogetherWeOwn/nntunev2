import { PUBLIC_API_BASE_URL } from '$app/env/public';
import type { AccountSession } from '../auth-fence.js';
import { ApiClient } from './client.js';

/** Sends one request as `owner`. The lock keeps another account from signing in until it has left. */
export async function asOwner<T>(owner: AccountSession, send: (api: ApiClient) => Promise<T>): Promise<T> {
	const sent = await owner.run(() => ({ reply: send(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } })) }));
	if (!sent) throw new Error('Account changed');
	return sent.reply;
}
