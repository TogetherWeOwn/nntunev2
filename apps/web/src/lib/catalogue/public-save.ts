import { untrack } from 'svelte';
import { saved, type SavedTarget } from '../library/saved.svelte.js';
import { listener, type ListenerOwner } from '../listener/index.svelte.js';

export async function togglePublicSave({
	owner,
	wasSaved,
	target,
	revalidate
}: {
	owner: ListenerOwner | null | undefined;
	wasSaved: boolean;
	target: SavedTarget;
	revalidate: (nextOwner: ListenerOwner) => Promise<SavedTarget | null>;
}): Promise<boolean> {
	const current = owner ?? untrack(() => listener.current);
	if (current?.isCurrent()) {
		saved.sync();
		if (saved.has(target.kind, target.id) === wasSaved) saved.toggle(target);
		return true;
	}
	current?.ensureCurrent();
	if (wasSaved) return false;
	const nextOwner = await listener.acquire();
	if (!nextOwner || !nextOwner.isCurrent()) return false;
	let fresh: SavedTarget | null;
	try {
		fresh = await revalidate(nextOwner);
	} catch {
		return false;
	}
	if (!fresh || !nextOwner.isCurrent()) return false;
	const { confirmSignIn } = await import('../library/scope.js');
	if (!await confirmSignIn() || !nextOwner.isCurrent()) return false;
	saved.sync();
	if (!saved.has(fresh.kind, fresh.id)) saved.upsert(fresh);
	return true;
}
