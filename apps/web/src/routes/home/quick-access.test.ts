import { describe, expect, it } from 'vitest';
import type { PlaylistSummary } from '#lib/api/playlist-client.js';
import type { SavedItem } from '#lib/library/saved.svelte.js';
import { greeting, quickTiles, type Tile } from './quick-access.js';

const item = (kind: SavedItem['kind'], id: string, savedAt: number): SavedItem => ({ kind, id, title: id, subtitle: '', artPath: null, savedAt });
const playlist = (id: string, updated_at: number): PlaylistSummary =>
	({ id, name: id, description: '', is_public: false, folder_id: null, track_count: 0, cover_url: null, updated_at });
const recent: Tile = { key: 'track:t', title: 't', href: '/library', art: null };

describe('quick access', () => {
	it('lists liked songs, then newest saved items, then recent plays, up to eight', () => {
		const tiles = quickTiles([item('album', 'a', 1), item('artist', 'b', 3000)], [playlist('c', 2)], [recent]);
		expect(tiles.map(({ href }) => href)).toEqual(['/library/liked', '/artist/b', '/playlist/c', '/album/a', '/library']);
		expect(tiles[1]?.round).toBe(true);
		expect(quickTiles([], [], Array(10).fill(recent))).toHaveLength(8);
	});

	it('greets by the hour', () => {
		expect([5, 12, 18].map(greeting)).toEqual(['Good morning', 'Good afternoon', 'Good evening']);
	});
});
