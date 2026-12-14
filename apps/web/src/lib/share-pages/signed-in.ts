import { goto } from '$app/navigation';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '#lib/api/client.js';
import { observeAccountSession } from '#lib/auth-fence.js';
import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
import { forwardTarget } from './forward.js';
import type { ShareKind } from '#lib/share/target.js';

/** A shared song we don't have: `hidden` when the member chose not to see such songs. */
export type MissingShare = { release: string | null; hidden: boolean };

export async function forwardSignedIn(kind: ShareKind, id: string, t: string | null, signal: AbortSignal, onMissing: (missing: MissingShare) => void) {
	const account = observeAccountSession(() => {});
	try {
		const owner = await account.capture();
		if (!owner || signal.aborted) return account.dispose;
		const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
		await client.readSessionBinding(signal);
		const to = await forwardTarget(client, kind, id, t, signal);
		if (signal.aborted) return account.dispose;
		if (typeof to === 'string') await goto(to, { replaceState: true });
		else {
			const hidden = await catalogueVisibility.playableOnly();
			if (!signal.aborted) onMissing({ release: to?.release ?? null, hidden });
		}
	} catch {}
	return account.dispose;
}
