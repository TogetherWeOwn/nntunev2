import { isPublicPath } from '#lib/shell/public-routes.js';
import type { LayoutLoad } from './$types';

// Route split (docs/web-code-splitting-plan.md): the app player wraps every
// signed-in route but no public or not-found page, so it loads here, behind a
// dynamic import, instead of as a static import that every route paid for.
// Universal loads finish before SSR and hydration, so markup is unchanged.
export const load: LayoutLoad = async ({ route }) => ({
	shellPlayer:
		route.id === null || isPublicPath(route.id)
			? null
			: (await import('#lib/player/AppPlayer.svelte')).default
});
