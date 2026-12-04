import { hasMountedAppPlayer } from '#lib/player/mountedAppPlayer.js';
import { isPublicPath } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

export const load: LayoutLoad = async ({ route }) => {
	const id = route.id;
	// Library and Now Playing consume the player context during rendering.
	// Other member routes only need it when a mounted player is carrying the
	// queue and audio across navigation.
	const needsPlayer = id !== null && !isPublicPath(id) &&
		(id === '/library' || id === '/now-playing' || hasMountedAppPlayer());
	return {
		shellPlayer: needsPlayer ? (await import('#lib/player/AppPlayer.svelte')).default : null
	};
};
