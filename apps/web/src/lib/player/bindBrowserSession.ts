import { captureAuthFence, type AccountSession } from '../auth-fence.js';
import { readSessionBinding } from '../library/session-verification.js';

/** The device identity Connect lists comes from this bind, so the shell calls it too; a tab that only browses must still be a target. */
export async function bindBrowserSession(player: { needsBrowserSession: boolean; bindBrowserPlayback(owner: AccountSession, binding: string): void }): Promise<void> {
	if (!player.needsBrowserSession) return;
	const owner = await captureAuthFence();
	const binding = owner && await readSessionBinding(owner.signal, owner).catch(() => null);
	if (owner && binding) player.bindBrowserPlayback(owner, binding);
}
