import type { AccountSession } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';
import { listener } from '../listener/index.svelte.js';

export async function registerIdleDevice(player: { device: unknown; registerDevice(owner: AccountSession, binding: string): void }): Promise<void> {
	if (player.device) return;
	const held = listener.current;
	if (held && !held.isCurrent()) return;
	const owner = held ?? await listener.acquire();
	const binding = owner && await readSessionBinding(owner.signal, owner.session).catch(() => null);
	if (owner && binding && owner.isCurrent()) player.registerDevice(owner.session, binding);
}
