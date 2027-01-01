import { mount, unmount } from 'svelte';
import type { AccountSession } from '../auth-fence.js';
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

/**
 * Mounts the dialog on `document.body`: the shell rail is `display: none` on phones and would hide a modal inside it.
 * With `asker`, the dialog closes instead of sharing once that listener has gone.
 */
export async function openShare(target: ShareTarget, { currentSeconds = 0, asker }: { currentSeconds?: number; asker?: AccountSession } = {}) {
	if (showing) return;
	showing = true;
	dismissFailure();
	// Once this has loaded the dialog, the import below gets the same module.
	if (!await import('./ShareDialog.svelte').catch(loadFailed)) return;
	const { default: ShareDialog } = await import('./ShareDialog.svelte');
	if (asker && !asker.isCurrent()) return void (showing = false);
	const open = new AbortController();
	const onclose = () => {
		if (open.signal.aborted) return;
		open.abort();
		showing = false;
		void unmount(dialog);
	};
	const dialog = mount(ShareDialog, { target: document.body, props: { target, origin: window.location.origin, currentSeconds, onclose, asker } });
	if (!asker) return;
	asker.signal.addEventListener('abort', onclose, { signal: open.signal });
	document.addEventListener('click', (event) => {
		if (asker.isCurrent()) return;
		event.preventDefault();
		event.stopImmediatePropagation();
		onclose();
	}, { capture: true, signal: open.signal });
}
