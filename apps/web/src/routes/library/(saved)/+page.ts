import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const ssr = false;

export const load: PageLoad = ({ url }) => {
	const unresolvedAlbum = url.searchParams.has('album');
	if (['track', 't'].some((name) => url.searchParams.has(name)) ||
		(!unresolvedAlbum && url.searchParams.get('view') === 'tracks')) {
		redirect(307, `/library/tracks${url.search}${url.hash}`);
	}
	return { unresolvedAlbum };
};
