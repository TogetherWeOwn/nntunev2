import { isPublicPath } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ route }) => {
	// These routes need the context on first render, including SSR.
	const id = route.id;
	// `(saved)` is a route group: it serves /library, beside the track workbench at /library/tracks.
	const needsPlayer = (id === '/library/(saved)' || id === '/library/tracks' || id === '/now-playing' || id === '/search') && !isPublicPath(id);
	return {
		shellPlayer: needsPlayer ? (await import('#lib/player/AppPlayer.svelte')).default : null
	};
};
