import { captureAuthFence, type AccountSession } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';

export async function registerIdleDevice(player: { device: unknown; registerDevice(owner: AccountSession, binding: string): void }): Promise<void> {
	if (player.device) return;
	const owner = await captureAuthFence();
	const binding = owner && await readSessionBinding(owner.signal, owner).catch(() => null);
	if (owner && binding) player.registerDevice(owner, binding);
}
