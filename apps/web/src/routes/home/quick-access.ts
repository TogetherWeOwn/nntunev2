import type { PlaylistSummary } from '#lib/api/playlist-client.js';
import type { SavedItem } from '#lib/library/saved.svelte.js';

export type Tile = { key: string; title: string; href: string; art: string | null; round?: boolean; liked?: true };

const likedTile: Tile = { key: 'liked', title: 'Liked songs', href: '/library/liked', art: null, liked: true };
const savedPath = { album: '/album/', artist: '/artist/' } as const;

/** Liked songs first, then the playlists and saved items the member touched most recently, then recent plays to fill the grid. */
export function quickTiles(saved: readonly SavedItem[], playlists: readonly PlaylistSummary[], recent: readonly Tile[], max = 8): Tile[] {
	const kept = [
		...saved.map((item) => ({ at: item.savedAt, tile: {
			key: `${item.kind}:${item.id}`, title: item.title, href: savedPath[item.kind] + encodeURIComponent(item.id), art: item.artPath,
			...(item.kind === 'artist' ? { round: true } : {})
		} satisfies Tile })),
		...playlists.map((playlist) => ({ at: playlist.updated_at * 1000, tile: {
			key: `playlist:${playlist.id}`, title: playlist.name, href: `/playlist/${encodeURIComponent(playlist.id)}`, art: playlist.cover_url
		} satisfies Tile }))
	].sort((a, b) => b.at - a.at).map(({ tile }) => tile);
	return [likedTile, ...kept, ...recent].slice(0, max);
}

export function greeting(hour: number): string {
	return hour < 12 ? 'Good morning' : hour < 18 ? 'Good afternoon' : 'Good evening';
}
