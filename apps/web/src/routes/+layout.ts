import { isPublicPath } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ route, url }) => {
	// These routes need the context on first render, including SSR.
	const id = route.id;
	const needsPlayer = (id === '/library' || id === '/now-playing' || id === '/search') && !isPublicPath(id);
	return {
		// The member rail loads with the member shell, so public routes never carry it.
		shellSidebar: isPublicPath(id ?? url.pathname) ? null : (await import('#lib/shell/LibrarySidebar.svelte')).default,
		shellPlayer: needsPlayer ? (await import('#lib/player/AppPlayer.svelte')).default : null
	};
};
