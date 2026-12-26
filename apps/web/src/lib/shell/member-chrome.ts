export async function loadMemberChrome() {
	const [sidebar, search] = await Promise.all([
		import('./LibrarySidebar.svelte'),
		import('../search/TopBarSearch.svelte')
	]);
	return { shellSidebar: sidebar.default, shellSearch: search.default };
}
