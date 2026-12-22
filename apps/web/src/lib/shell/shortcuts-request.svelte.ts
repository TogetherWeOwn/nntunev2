// The account menu asks for the shortcuts dialog; the Settings page, which owns it, answers once.
// A flag instead of a URL hash because Kit ignores a click on a link to the hash it is already on.
let pending = $state(false);

export const shortcutsRequest = {
	get pending() {
		return pending;
	},
	ask() {
		pending = true;
	},
	take() {
		pending = false;
	}
};
