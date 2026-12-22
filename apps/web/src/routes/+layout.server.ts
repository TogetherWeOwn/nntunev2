import type { LayoutServerLoad } from './$types';

export const prerender = 'auto';

export const load: LayoutServerLoad = ({ route }) => {
	// Route changes must reach the server hook, including when both pages
	// are already in the client bundle.
	void route.id;
};
