import { goto } from '$app/navigation';
import { PUBLIC_API_BASE_URL } from '$app/env/public';
import { ApiClient } from '#lib/api/client.js';
import { observeAccountSession } from '#lib/auth-fence.js';
import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
import { forwardTarget, type MissingSong } from './forward.js';
import type { ShareKind } from '#lib/share/target.js';

/** `hidden` when the member chose not to see songs we don't have. */
export type MissingShare = MissingSong & { hidden: boolean };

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
			if (!signal.aborted) onMissing({ ...to, hidden });
		}
	} catch {}
	return account.dispose;
}
