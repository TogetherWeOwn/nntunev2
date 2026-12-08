import { isPublicPath, matchesBoundary } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

// Member pages that never read the player context skip its chunk. Every other
// member route gets it, so a route added later cannot cold-load into a missing
// context: the cost of forgetting is a larger bundle, not a 500.
const WITHOUT_PLAYER = ['/home', '/account', '/admin', '/settings', '/requests', '/library/liked', '/library/recent'];

export const load: LayoutLoad = async ({ route, url }) => {
	// These routes need the context on first render, including SSR.
	const id = route.id;
	const member = !isPublicPath(id ?? url.pathname);
	const needsPlayer = id !== null && member && !WITHOUT_PLAYER.some((base) => matchesBoundary(id, base));
	return {
		// Member chrome (rail and search box) loads with the member shell, so public routes never carry it.
		shellSidebar: member ? (await import('#lib/shell/LibrarySidebar.svelte')).default : null,
		shellSearch: member ? (await import('#lib/search/TopBarSearch.svelte')).default : null,
		shellPlayer: needsPlayer ? (await import('#lib/player/AppPlayer.svelte')).default : null
	};
};
