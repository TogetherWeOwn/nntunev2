import { error } from '@sveltejs/kit';
import type { PageLoad } from './$types';

/** Show-all pages read the session-gated library API, so they render in the browser only (`ssr = false`). */
export const ssr = false;

const SHELVES = {
	library: 'Discover your library',
	albums: 'Albums in your library',
	artists: 'Artists in your library'
} as const;

export const load: PageLoad = ({ params }) => {
	const shelf = Object.keys(SHELVES).find((id) => id === params.shelf) as keyof typeof SHELVES | undefined;
	if (!shelf) error(404, 'Not found');
	return { shelf, title: SHELVES[shelf] };
};
