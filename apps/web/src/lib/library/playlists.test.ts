import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { LIBRARY_AUTH_CONTEXT_KEY, type SnapshotStorage } from './cache.js';
import { addToPlaylist, createPlaylist, deletePlaylist, playlistById, removeFromPlaylist, renamePlaylist } from './playlists.js';
import { saved } from './saved.svelte.js';

const memoryStorage = (): SnapshotStorage => {
	const map = new Map<string, string>();
	return { getItem: (key) => map.get(key) ?? null, setItem: (key, value) => void map.set(key, value), removeItem: (key) => void map.delete(key) };
};

beforeEach(() => {
	const session = memoryStorage();
	vi.stubGlobal('window', { sessionStorage: session, localStorage: memoryStorage() });
	session.setItem(LIBRARY_AUTH_CONTEXT_KEY, 'account-a');
	saved.reload();
});
afterEach(() => vi.unstubAllGlobals());

describe('playlists', () => {
	it('creates an empty named playlist and lists it as a saved playlist', () => {
		const id = createPlaylist('  Late drive  ');
		expect(playlistById(id)).toMatchObject({ kind: 'playlist', title: 'Late drive', subtitle: 'Playlist', artPath: null, trackIds: [] });
		expect(saved.list('playlist').map((item) => item.id)).toEqual([id]);
		expect(playlistById('missing')).toBeUndefined();
	});

	it('adds without duplicates, keeps order, and removes one track', () => {
		const id = createPlaylist('Mix');
		addToPlaylist(id, ['a', 'b']);
		addToPlaylist(id, ['b', 'c']);
		expect(playlistById(id)?.trackIds).toEqual(['a', 'b', 'c']);
		removeFromPlaylist(id, 'b');
		expect(playlistById(id)?.trackIds).toEqual(['a', 'c']);
	});

	it('renames, ignores a blank name, and deletes', () => {
		const id = createPlaylist('Mix');
		renamePlaylist(id, 'Morning');
		renamePlaylist(id, '   ');
		expect(playlistById(id)?.title).toBe('Morning');
		deletePlaylist(id);
		expect(playlistById(id)).toBeUndefined();
	});

	it('ignores edits to a playlist that does not exist', () => {
		addToPlaylist('gone', ['a']);
		renamePlaylist('gone', 'x');
		expect(saved.items).toEqual([]);
	});
});
