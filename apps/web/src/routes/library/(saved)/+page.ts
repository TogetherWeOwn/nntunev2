import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const ssr = false;

export const load: PageLoad = ({ url }) => {
	if (['track', 't'].some((name) => url.searchParams.has(name))) {
		redirect(307, `/library/tracks${url.search}${url.hash}`);
	}
	const unresolvedAlbum = url.searchParams.has('album');
	if (!unresolvedAlbum && url.searchParams.has('view')) redirect(307, '/library');
	return { unresolvedAlbum };
};
