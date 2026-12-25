import { describe, expect, it } from 'vitest';
import type { PlaylistSummary } from '../api/playlist-client.js';
import type { SavedItem } from '../library/saved.svelte.js';
import { arrangeSaved, groupLibrary, LIBRARY_SIDEBAR_KEY, likedSubtitle, playlistItem, readLibraryPrefs, savedSubtitle, writeLibraryPrefs } from './library-sidebar.js';

const item = (kind: SavedItem['kind'], id: string, title: string, subtitle: string, savedAt: number): SavedItem =>
	({ kind, id, title, subtitle, artPath: null, savedAt });
const playlist = (id: string, name: string, updated_at: number, folder_id: string | null = null): PlaylistSummary =>
	({ id, name, description: '', is_public: false, folder_id, track_count: 2, cover_url: null, updated_at });
const items = [
	item('album', 'a', 'Zebra', 'Mira', 3),
	item('artist', 'b', 'Aurora', '', 1),
	playlistItem(playlist('c', 'Mix', 2)),
	playlistItem(playlist('d', 'Gym', 4, 'f'))
];
const ids = (list: { id: string }[]) => list.map((row) => row.id);

describe('library sidebar', () => {
	it('sorts by recency, title or creator and filters one kind', () => {
		expect(ids(arrangeSaved(items, null, 'recents'))).toEqual(['d', 'c', 'a', 'b']);
		expect(ids(arrangeSaved(items, null, 'alphabetical'))).toEqual(['b', 'd', 'c', 'a']);
		expect(ids(arrangeSaved(items, null, 'creator'))).toEqual(['d', 'c', 'b', 'a']);
		expect(ids(arrangeSaved(items, 'album', 'recents'))).toEqual(['a']);
	});

	it('lists each folder with its own playlists and leaves the rest at the top level', () => {
		const grouped = groupLibrary([{ id: 'f', name: 'Workouts' }, { id: 'g', name: 'Empty' }], items, null, 'recents');
		expect(grouped.folders.map(({ folder, items: inside }) => [folder.id, ids(inside)])).toEqual([['f', ['d']], ['g', []]]);
		expect(ids(grouped.items)).toEqual(['c', 'a', 'b']);
		expect(groupLibrary([{ id: 'f', name: 'Workouts' }], items, 'album', 'recents').folders).toEqual([]);
		expect(ids(groupLibrary([{ id: 'f', name: 'Workouts' }], items, null, 'recents', {}, 'gym').items)).toEqual(['d']);
	});

	it('keeps Recents (last opened) apart from Recently added (last saved) and filters by text', () => {
		const opened = { 'artist:b': 50, 'playlist:c': 40 };
		expect(ids(arrangeSaved(items, null, 'recents', opened))).toEqual(['b', 'c', 'd', 'a']);
		expect(ids(arrangeSaved(items, null, 'added', opened))).toEqual(['d', 'c', 'a', 'b']);
		expect(ids(arrangeSaved(items, null, 'added', opened, ' MIRA '))).toEqual(['a']);
	});

	it('puts pinned items first under every sort', () => {
		const pinned = [...items, { ...item('album', 'd', 'Mid', 'Zed', 0), pinnedAt: 5 }, { ...item('artist', 'e', 'Zulu', '', 0), pinnedAt: 9 }];
		for (const sort of ['recents', 'added', 'alphabetical', 'creator'] as const) {
			expect(arrangeSaved(pinned, null, sort).slice(0, 2).map((i) => i.id)).toEqual(['e', 'd']);
		}
	});

	it('writes subtitles from the kind and creator', () => {
		expect(savedSubtitle(item('album', 'a', 'Zebra', 'Mira', 3))).toBe('Album, Mira');
		expect(savedSubtitle(item('artist', 'b', 'Aurora', '', 1))).toBe('Artist');
		expect(savedSubtitle(playlistItem(playlist('c', 'Mix', 2)))).toBe('Playlist, 2 songs');
		const unsure = playlistItem({ ...playlist('c', 'Mix', 2), pending: 'Visibility unknown' });
		expect(savedSubtitle(unsure)).toBe('Playlist, Visibility unknown');
		expect(arrangeSaved([unsure], null, 'recents', {}, '2 songs')).toEqual([unsure]);
		expect(likedSubtitle(1)).toBe('Playlist, 1 song');
		expect(likedSubtitle(0)).toBe('Playlist, 0 songs');
		expect(likedSubtitle()).toBe('Playlist');
	});

	it('keeps sort and view per device and ignores junk', () => {
		const map = new Map<string, string>();
		const storage = { getItem: (key: string) => map.get(key) ?? null, setItem: (key: string, value: string) => void map.set(key, value) };
		writeLibraryPrefs(storage, { sort: 'added', view: 'grid' });
		expect(readLibraryPrefs(storage)).toEqual({ sort: 'added', view: 'grid' });
		map.set(LIBRARY_SIDEBAR_KEY, '{"sort":"nope","view":3}');
		expect(readLibraryPrefs(storage)).toEqual({ sort: 'recents', view: 'list' });
		map.set(LIBRARY_SIDEBAR_KEY, 'not json');
		expect(readLibraryPrefs(storage).sort).toBe('recents');
	});
});
