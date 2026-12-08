import { isPublicPath, matchesBoundary } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

// Member pages that never read the player context skip its chunk. Every other
// member route gets it, so a route added later cannot cold-load into a missing
// context: the cost of forgetting is a larger bundle, not a 500.
const WITHOUT_PLAYER = ['/home', '/account', '/admin', '/settings', '/requests', '/library/liked', '/library/recent'];

export const load: LayoutLoad = async ({ route }) => {
	// These routes need the context on first render, including SSR.
	const id = route.id;
	const needsPlayer = id !== null && !isPublicPath(id) && !WITHOUT_PLAYER.some((base) => matchesBoundary(id, base));
	return {
		shellPlayer: needsPlayer ? (await import('#lib/player/AppPlayer.svelte')).default : null
	};
};
