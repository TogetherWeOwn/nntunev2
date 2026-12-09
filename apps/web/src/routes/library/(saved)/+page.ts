import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

/** Client-rendered on purpose (`ssr = false`): saved albums and artists live in this browser's storage, and playlists load from the account. */
export const ssr = false;

/** Share links still land on the song they name; the retired album view lands on the library. */
export const load: PageLoad = ({ url }) => {
	if (['track', 't'].some((name) => url.searchParams.has(name))) {
		redirect(307, `/library/tracks${url.search}${url.hash}`);
	}
	if (['album', 'view'].some((name) => url.searchParams.has(name))) redirect(307, '/library');
};
