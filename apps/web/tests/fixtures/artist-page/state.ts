// A standalone mount has no router: the artist comes from `?mbid=`, the Discography page from `&discography`.
export const page = {
	get params() { return { mbid: new URLSearchParams(window.location.search).get('mbid') ?? '' }; },
	get url() { return new URL(window.location.href); }
};

export const navigating = { complete: null };
