// A standalone mount has no router: the artist comes from `?mbid=`.
export const page = {
	get params() { return { mbid: new URLSearchParams(window.location.search).get('mbid') ?? '' }; }
};
