import { goto } from '$app/navigation';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '#lib/api/client.js';
import { observeAccountSession } from '#lib/auth-fence.js';
import { forwardTarget } from './forward.js';
import type { ShareKind } from '#lib/share/target.js';

/** A signed-in member belongs on the real page; a song we cannot play stays here, offering a request. */
export async function forwardSignedIn(kind: ShareKind, id: string, t: string | null, signal: AbortSignal, onMissing: () => void) {
	const account = observeAccountSession(() => {});
	try {
		const owner = await account.capture();
		if (!owner || signal.aborted) return account.dispose;
		const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
		await client.readSessionBinding(signal);
		const to = await forwardTarget(client, kind, id, t, signal);
		if (signal.aborted) return account.dispose;
		if (to) await goto(to, { replaceState: true });
		else onMissing();
	} catch {
		// Signed out or unreachable: the landing already works for a visitor.
	}
	return account.dispose;
}
