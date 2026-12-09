import { captureAuthFence, heldAccountSession, type AccountSession } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';

export async function registerIdleDevice(player: { device: unknown; registerDevice(owner: AccountSession, binding: string): void }): Promise<void> {
	if (player.device) return;
	// A page mid-transition owns its session; capturing again would retire it and cost it its restore.
	const held = heldAccountSession();
	if (held && !held.isCurrent()) return;
	const owner = held ?? await captureAuthFence();
	const binding = owner && await readSessionBinding(owner.signal, owner).catch(() => null);
	if (owner && binding) player.registerDevice(owner, binding);
}
