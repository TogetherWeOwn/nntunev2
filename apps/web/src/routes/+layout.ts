import { isPublicPath, matchesBoundary } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

// Member pages that never read the player context skip its chunk. Every other
// member route gets it, so a route added later cannot cold-load into a missing
// context: the cost of forgetting is a larger bundle, not a 500.
const WITHOUT_PLAYER = ['/home', '/account', '/admin', '/requests'];

export const load: LayoutLoad = async ({ route, url }) => {
	// These routes need the context on first render, including SSR.
	const id = route.id;
	const member = !isPublicPath(id ?? url.pathname);
	const needsPlayer = id !== null && member && !WITHOUT_PLAYER.some((base) => matchesBoundary(id, base));
	// Member chrome (top bar, rail, account menu and search box) loads with the member shell, so public routes never carry it.
	const [shell, sidebar, search, player] = await Promise.all([
		member ? import('#lib/shell/MemberShell.svelte') : null,
		member ? import('#lib/shell/LibrarySidebar.svelte') : null,
		member ? import('#lib/search/TopBarSearch.svelte') : null,
		needsPlayer ? import('#lib/player/AppPlayer.svelte') : null
	]);
	return { shellMember: shell?.default ?? null, shellSidebar: sidebar?.default ?? null, shellSearch: search?.default ?? null, shellPlayer: player?.default ?? null };
};
