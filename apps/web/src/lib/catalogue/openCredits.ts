import { mount, unmount } from 'svelte';

let showing = false;

/** Opens the Credits dialog for a recording on `document.body`, like Share: the shell rail is hidden on phones. */
export async function openCredits(recordingMbid: string) {
	if (showing) return;
	showing = true;
	const loaded = await import('./CreditsDialog.svelte').catch(() => null);
	if (!loaded) return void (showing = false);
	const { default: CreditsDialog } = loaded;
	const dialog = mount(CreditsDialog, {
		target: document.body,
		props: {
			mbid: recordingMbid,
			onclose: () => {
				showing = false;
				void unmount(dialog);
			}
		}
	});
}
