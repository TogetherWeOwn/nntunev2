import { isPublicPath, matchesBoundary } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

const WITHOUT_PLAYER = ['/account', '/admin', '/requests'];

export const load: LayoutLoad = async ({ route, url }) => {
	const id = route.id;
	const member = !isPublicPath(id ?? url.pathname);
	const needsPlayer = id !== null && member && !WITHOUT_PLAYER.some((base) => matchesBoundary(id, base));
	const [sidebar, search, player] = await Promise.all([
		member ? import('#lib/shell/LibrarySidebar.svelte') : null,
		member ? import('#lib/search/TopBarSearch.svelte') : null,
		needsPlayer ? import('#lib/player/AppPlayer.svelte') : null
	]);
	return { shellSidebar: sidebar?.default ?? null, shellSearch: search?.default ?? null, shellPlayer: player?.default ?? null };
};
