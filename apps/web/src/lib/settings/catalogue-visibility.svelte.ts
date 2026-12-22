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
	async set(next: boolean) {
		if (next === memberSettings.value.show_unavailable) return true;
		return memberSettings.update({ show_unavailable: next }).then(() => true, () => false);
	}
};
