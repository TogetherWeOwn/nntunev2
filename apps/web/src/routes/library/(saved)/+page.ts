import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

/** Client-rendered on purpose (`ssr = false`): saved items live in this browser's storage. */
export const ssr = false;

/** Links shared before the track workbench moved still open the track they name. */
export const load: PageLoad = ({ url }) => {
	if (['track', 't', 'album', 'view'].some((name) => url.searchParams.has(name))) {
		redirect(307, `/library/tracks${url.search}${url.hash}`);
	}
};
