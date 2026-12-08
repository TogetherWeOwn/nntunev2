import { redirect } from '@sveltejs/kit';
import type { PageLoad } from './$types';

/**
 * Client-rendered on purpose (`ssr = false`): the page is session-gated and verifies its listing
 * in the browser before showing it.
 */
export const ssr = false;

/** The retired album workbench lives on as the saved library. */
export const load: PageLoad = ({ url }) => {
	if (url.searchParams.has('album') || url.searchParams.get('view') === 'albums') redirect(307, '/library');
};
