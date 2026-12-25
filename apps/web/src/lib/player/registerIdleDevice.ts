import { holdOwner } from '../api/client.js';
import { captureAuthFence, heldAccountSession, type AccountSession } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';

export async function registerIdleDevice(player: { device: unknown; registerDevice(owner: AccountSession, binding: string): void }): Promise<void> {
	if (player.device) return;
	const held = heldAccountSession();
	if (held && !held.isCurrent()) return;
	const owner = held ?? await captureAuthFence();
	const binding = owner && await readSessionBinding(owner.signal, owner).catch(() => null);
	// The answer can be about someone who signed in since.
	if (owner && binding) await holdOwner(owner, () => player.registerDevice(owner, binding), 0);
}
