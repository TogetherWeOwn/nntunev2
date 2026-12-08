import type { SavedItem } from '#lib/library/saved.svelte.js';

export type Tile = { key: string; title: string; href: string; art: string | null; round?: boolean; liked?: true };

const likedTile: Tile = { key: 'liked', title: 'Liked songs', href: '/library/liked', art: null, liked: true };
const savedPath = { album: '/album/', artist: '/artist/', playlist: '/playlist/' } as const;

/** Liked songs first, then what the member saved most recently, then recent plays to fill the grid. */
export function quickTiles(saved: readonly SavedItem[], recent: readonly Tile[], max = 8): Tile[] {
	const kept = [...saved].sort((a, b) => b.savedAt - a.savedAt).map((item): Tile => ({
		key: `${item.kind}:${item.id}`,
		title: item.title,
		href: savedPath[item.kind] + encodeURIComponent(item.id),
		art: item.artPath,
		...(item.kind === 'artist' ? { round: true } : {})
	}));
	return [likedTile, ...kept, ...recent].slice(0, max);
}

export function greeting(hour: number): string {
	return hour < 12 ? 'Good morning' : hour < 18 ? 'Good afternoon' : 'Good evening';
}
