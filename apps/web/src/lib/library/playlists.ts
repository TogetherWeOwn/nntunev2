import { MAX_PLAYLIST_TRACKS, saved, type SavedItem } from './saved.svelte.js';

export type Playlist = SavedItem & { kind: 'playlist'; trackIds: string[] };

export const MAX_PLAYLIST_NAME = 100;
const clean = (name: string) => name.trim().slice(0, MAX_PLAYLIST_NAME);

/** Playlists are device-local saved items; track metadata is resolved when one is shown. */
export function playlistById(id: string): Playlist | undefined {
	const item = saved.items.find((entry) => entry.kind === 'playlist' && entry.id === id);
	return item && { ...item, kind: 'playlist', trackIds: item.trackIds ?? [] };
}

function update(id: string, change: (playlist: Playlist) => Partial<SavedItem>) {
	const playlist = playlistById(id);
	if (playlist) saved.upsert({ ...playlist, ...change(playlist) });
}

export function createPlaylist(name: string): string {
	const id = crypto.randomUUID();
	saved.upsert({ kind: 'playlist', id, title: clean(name) || 'New playlist', subtitle: 'Playlist', artPath: null, trackIds: [] });
	return id;
}

export function renamePlaylist(id: string, name: string) {
	const title = clean(name);
	if (title) update(id, () => ({ title }));
}

export const deletePlaylist = (id: string) => saved.remove('playlist', id);

/** A track appears once per playlist; ids already in it are skipped. */
export const addToPlaylist = (id: string, trackIds: readonly string[]) =>
	update(id, ({ trackIds: have }) => ({ trackIds: [...new Set([...have, ...trackIds])].slice(0, MAX_PLAYLIST_TRACKS) }));

export const removeFromPlaylist = (id: string, trackId: string) =>
	update(id, ({ trackIds }) => ({ trackIds: trackIds.filter((entry) => entry !== trackId) }));
