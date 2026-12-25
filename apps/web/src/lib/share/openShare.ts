import { mount, unmount } from 'svelte';
import type { ShareTarget } from './target.js';

let showing = false;

/** Mounts the dialog on `document.body`: the shell rail is `display: none` on phones and would hide a modal inside it. */
export async function openShare(target: ShareTarget, options: { currentSeconds?: number } = {}) {
	if (showing) return;
	showing = true;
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
