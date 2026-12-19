export const ssr = false;

// Keep the playlist view’s preload list out of the app entry shared with signed-out pages.
export async function load() {
	const { default: PlaylistView } = await import('#lib/library/PlaylistView.svelte');
	return { PlaylistView };
}
