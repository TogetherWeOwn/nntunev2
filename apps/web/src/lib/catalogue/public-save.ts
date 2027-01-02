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
	const same = current?.ensureCurrent();
	const nextOwner = await listener.forPress();
	if (!nextOwner?.isCurrent()) return false;
	if (same && current === nextOwner) {
		saved.sync();
		if (saved.has(target.kind, target.id) === wasSaved) saved.toggle(target);
		return true;
	}
	if (wasSaved) return false;
	let fresh: SavedTarget | null;
	try {
		fresh = await revalidate(nextOwner);
	} catch {
		return false;
	}
	if (!fresh || !nextOwner.isCurrent()) return false;
	const { confirmSignIn } = await import('../library/scope.js');
	const binding = await confirmSignIn();
	if (!binding || !nextOwner.isCurrent()) return false;
	saved.sync();
	// Finish importing this listener’s local library before adding a new item to it.
	await saved.settled();
	if (!nextOwner.isCurrent() || saved.signIn !== binding) return false;
	if (!saved.has(fresh.kind, fresh.id)) saved.upsert(fresh);
	return true;
}
