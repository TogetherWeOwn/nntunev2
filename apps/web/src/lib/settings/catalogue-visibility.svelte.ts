import { needsReload } from '../api/client.js';
import { memberSettings } from './member-settings.svelte.js';

export const catalogueVisibility = {
	get showUnavailable() {
		return memberSettings.value.show_unavailable;
	},
	get version() {
		return memberSettings.catalogueVersion;
	},
	get loaded() {
		return memberSettings.loaded;
	},
	playableOnly: () => memberSettings.load().then(() => !memberSettings.value.show_unavailable),
	/** False if it failed, and `reload` if only a new load of the page helps. */
	async set(next: boolean): Promise<boolean | 'reload'> {
		if (next === memberSettings.value.show_unavailable) return true;
		return memberSettings.update({ show_unavailable: next }).then(() => true, (cause) => needsReload(cause) && 'reload');
	}
};
