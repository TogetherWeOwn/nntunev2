import { untrack } from 'svelte';
import { actingListener } from '../auth-fence.js';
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
	const presser = actingListener();
	const current = owner ?? untrack(() => listener.current);
	if (current?.isCurrent()) {
		saved.sync();
		if (saved.has(target.kind, target.id) === wasSaved) saved.toggle(target);
		return true;
	}
	current?.ensureCurrent();
	if (wasSaved) return false;
	const nextOwner = await listener.acquire();
	if (!nextOwner || !nextOwner.isCurrent() || (presser && !presser.isCurrent())) return false;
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
