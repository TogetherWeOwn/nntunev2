import { isPublicPath, matchesBoundary } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

// Member pages that never read the player context skip its chunk. Home is not one: a tab is a
// Connect device only while the player is mounted, and Home is where the installed app opens. Every
// other member route gets it, so a route added later cannot cold-load into a missing context.
const WITHOUT_PLAYER = ['/account', '/admin', '/requests'];

export const load: LayoutLoad = async ({ route, url }) => {
	// These routes need the context on first render, including SSR.
	const id = route.id;
	const member = !isPublicPath(id ?? url.pathname);
	const needsPlayer = id !== null && member && !WITHOUT_PLAYER.some((base) => matchesBoundary(id, base));
	// Member chrome (rail and search box) loads with the member shell, so public routes never carry it.
	const [sidebar, search, player] = await Promise.all([
		member ? import('#lib/shell/LibrarySidebar.svelte') : null,
		member ? import('#lib/search/TopBarSearch.svelte') : null,
		needsPlayer ? import('#lib/player/AppPlayer.svelte') : null
	]);
	return { shellSidebar: sidebar?.default ?? null, shellSearch: search?.default ?? null, shellPlayer: player?.default ?? null };
};
