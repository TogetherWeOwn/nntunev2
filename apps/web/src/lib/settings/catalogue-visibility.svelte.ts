import { memberSettings } from './member-settings.svelte.js';

/** The member's "Show songs we don't have yet" choice. Pages wait on `playableOnly()` before their
 * first catalogue read and re-read when `version` changes. */
export const catalogueVisibility = {
	get showUnavailable() {
		return memberSettings.value.show_unavailable;
	},
	/** Changes whenever the choice does, so a page can depend on it. */
	get version() {
		return memberSettings.catalogueVersion;
	},
	/** True once the saved choice was read for the current account. */
	get loaded() {
		return memberSettings.loaded;
	},
	/** Resolves once the saved choice is known: true when catalogue reads should send `playable=1`. */
	playableOnly: () => memberSettings.load().then(() => !memberSettings.value.show_unavailable),
	/** Applies the choice at once, saves it, and puts it back if saving fails. */
	async set(next: boolean) {
		if (next === memberSettings.value.show_unavailable) return true;
		return memberSettings.update({ show_unavailable: next }).then(() => true, () => false);
	}
};
