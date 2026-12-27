import { mount, unmount } from 'svelte';
import type { ShareTarget } from './target.js';
import { pushToast } from '../shell/toasts.js';

let showing = false;
let dismissFailure = () => {};

async function loadFailed() {
	showing = false;
	let retried = false;
	dismissFailure = () => { retried = true; };
	// A queued message with no host would hide later actions like Undo.
	if (!await import('../shell/ToastHost.svelte').catch(() => null) || retried) return;
	dismissFailure = pushToast('We couldn’t open that. Try again, or reload the page.');
}

/** Mounts the dialog on `document.body`: the shell rail is `display: none` on phones and would hide a modal inside it. */
export async function openShare(target: ShareTarget, options: { currentSeconds?: number } = {}) {
	if (showing) return;
	showing = true;
	dismissFailure();
	// Once this has loaded the dialog, the import below gets the same module.
	if (!await import('./ShareDialog.svelte').catch(loadFailed)) return;
	const { default: ShareDialog } = await import('./ShareDialog.svelte');
	const dialog = mount(ShareDialog, {
		target: document.body,
		props: {
			target,
			origin: window.location.origin,
			currentSeconds: options.currentSeconds ?? 0,
			onclose: () => {
				showing = false;
				void unmount(dialog);
			}
		}
	});
}
