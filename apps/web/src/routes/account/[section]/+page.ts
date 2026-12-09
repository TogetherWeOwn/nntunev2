import { error } from '@sveltejs/kit';
import type { PageLoad } from './$types';

const SECTIONS = ['profile', 'notifications', 'privacy'] as const;

export const load: PageLoad = ({ params }) => {
	const section = SECTIONS.find((name) => name === params.section);
	if (!section) error(404, 'Not found');
	return { section };
};
