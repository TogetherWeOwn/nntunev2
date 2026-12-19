// A client-rendered route (`ssr = false`) reaches the browser as a shell with no <title>; its page sets one only
// after hydration. Screen readers announce the page when it finishes loading, before that, so they said "Finished
// loading." and nothing else. The server writes the route's own loading title into that shell instead. Each title
// names the kind of page only, never a member's playlist, song or search, so the shell exposes nothing private.
const TITLES: Record<string, string> = {
	'/account/billing': 'Billing — NNTune v2',
	'/account/security': 'Account security — NNTune v2',
	'/album/[mbid]': 'Album — NNTune',
	'/artist/[mbid]': 'Artist — NNTune',
	'/artist/[mbid]/[section]': 'Artist — NNTune',
	'/artist/[mbid]/discography': 'Discography — NNTune',
	'/browse': 'Browse — NNTune',
	'/browse/charts': 'Top charts — Browse — NNTune',
	'/browse/charts/albums': 'Top albums — Browse — NNTune',
	'/browse/charts/songs': 'Top songs — Browse — NNTune',
	'/browse/genre/[slug]': 'Browse — NNTune',
	'/browse/new-and-trending': 'New and trending — Browse — NNTune',
	'/daylist': 'Daylist — NNTune',
	'/home': 'Home — NNTune',
	'/library/(saved)': 'Your Library — NNTune',
	'/library/liked': 'Liked Songs — NNTune',
	'/library/recent': 'Recently played — NNTune',
	'/library/tracks': 'New on NNTune — NNTune',
	'/new-releases': 'New releases — NNTune',
	'/playlist/[id]': 'Playlist — NNTune',
	'/queue': 'Queue — NNTune',
	'/requests': 'Requests — NNTune',
	'/search': 'Search — NNTune',
	'/track/[mbid]': 'Song — NNTune'
};

export const firstLoadTitleRoutes = Object.keys(TITLES);

/** Adds the route's loading title to a document head that has none. A rendered title is left as it is. */
export function withFirstLoadTitle(html: string, routeId: string | null): string {
	const title = routeId === null ? undefined : TITLES[routeId];
	const end = html.indexOf('</head>');
	if (!title || end < 0 || html.lastIndexOf('<title', end) >= 0) return html;
	return `${html.slice(0, end)}<title>${title}</title>${html.slice(end)}`;
}
