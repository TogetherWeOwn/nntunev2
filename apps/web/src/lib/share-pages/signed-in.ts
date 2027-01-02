import { goto } from '$app/navigation';
import { listener } from '#lib/listener/index.svelte.js';
import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
import { forwardTarget, type MissingSong } from './forward.js';
import type { ShareKind } from '#lib/share/target.js';

export type MissingShare = MissingSong & { hidden: boolean };

export async function forwardSignedIn(kind: ShareKind, id: string, t: string | null, signal: AbortSignal, onMissing: (missing: MissingShare) => void) {
	try {
		const owner = await listener.acquire(signal);
		if (!owner || signal.aborted) return () => {};
		await owner.api.readSessionBinding(signal);
		const to = await forwardTarget(owner.api, kind, id, t, signal);
		if (signal.aborted || !owner.isCurrent()) return () => {};
		if (typeof to === 'string') await goto(to, { replaceState: true });
		else {
			const hidden = await catalogueVisibility.playableOnly();
			if (!signal.aborted && owner.isCurrent()) onMissing({ ...to, hidden });
		}
	} catch {}
	return () => {};
}
