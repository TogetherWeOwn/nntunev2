// A standalone mount has no router: `?import` opens playlist import, as it does on /library.
export const page = {
	get url() { return new URL(window.location.href); }
};
