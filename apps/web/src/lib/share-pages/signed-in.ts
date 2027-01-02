import { goto } from '$app/navigation';
import { listener } from '#lib/listener/index.svelte.js';
import { forwardTarget } from './forward.js';
import type { ShareKind } from '#lib/share/target.js';

export async function forwardSignedIn(kind: ShareKind, id: string, t: string | null, signal: AbortSignal, onMissing: () => void) {
	try {
		const owner = await listener.acquire(signal);
		if (!owner || signal.aborted) return () => {};
		await owner.api.readSessionBinding(signal);
		const to = await forwardTarget(owner.api, kind, id, t, signal);
		if (signal.aborted || !owner.isCurrent()) return () => {};
		if (to) await goto(to, { replaceState: true });
		else onMissing();
	} catch {}
	return () => {};
}
