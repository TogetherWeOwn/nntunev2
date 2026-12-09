import { describe, expect, it } from 'vitest';
import type { SavedItem } from '../library/saved.svelte.js';
import { arrangeSaved, LIBRARY_SIDEBAR_KEY, likedSubtitle, readLibraryPrefs, savedSubtitle, writeLibraryPrefs } from './library-sidebar.js';

const item = (kind: SavedItem['kind'], id: string, title: string, subtitle: string, savedAt: number): SavedItem =>
	({ kind, id, title, subtitle, artPath: null, savedAt });
const items = [
	item('album', 'a', 'Zebra', 'Mira', 3),
	item('artist', 'b', 'Aurora', '', 1),
	item('playlist', 'c', 'Mix', 'Ana', 2)
];

describe('library sidebar', () => {
	it('sorts by recency, title or creator and filters one kind', () => {
		expect(arrangeSaved(items, null, 'recents').map((i) => i.id)).toEqual(['a', 'c', 'b']);
		expect(arrangeSaved(items, null, 'alphabetical').map((i) => i.id)).toEqual(['b', 'c', 'a']);
		expect(arrangeSaved(items, null, 'creator').map((i) => i.id)).toEqual(['c', 'b', 'a']);
		expect(arrangeSaved(items, 'album', 'recents').map((i) => i.id)).toEqual(['a']);
	});

	it('keeps Recents (last opened) apart from Recently added (last saved) and filters by text', () => {
		const opened = { 'artist:b': 50, 'playlist:c': 40 };
		expect(arrangeSaved(items, null, 'recents', opened).map((i) => i.id)).toEqual(['b', 'c', 'a']);
		expect(arrangeSaved(items, null, 'added', opened).map((i) => i.id)).toEqual(['a', 'c', 'b']);
		expect(arrangeSaved(items, null, 'added', opened, ' ANA ').map((i) => i.id)).toEqual(['c']);
	});

	it('puts pinned items first under every sort', () => {
		const pinned = [...items, { ...item('album', 'd', 'Mid', 'Zed', 0), pinnedAt: 5 }, { ...item('artist', 'e', 'Zulu', '', 0), pinnedAt: 9 }];
		for (const sort of ['recents', 'added', 'alphabetical', 'creator'] as const) {
			expect(arrangeSaved(pinned, null, sort).slice(0, 2).map((i) => i.id)).toEqual(['e', 'd']);
		}
	});

	it('writes subtitles from the kind and creator', () => {
		expect(savedSubtitle(items[0]!)).toBe('Album, Mira');
		expect(savedSubtitle(items[1]!)).toBe('Artist');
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
