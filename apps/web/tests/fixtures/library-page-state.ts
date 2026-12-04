// Standalone Library mounts have a URL and no SvelteKit history state.
export const page = {
	get url() { return new URL(window.location.href); },
	state: {}
};
