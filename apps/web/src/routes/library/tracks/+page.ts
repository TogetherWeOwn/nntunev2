import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

export const ssr = false;

export const load: PageLoad = ({ url }) => {
	if (url.searchParams.has('album') || url.searchParams.get('view') === 'albums') redirect(307, '/library');
};
