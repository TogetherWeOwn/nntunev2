import type { MenuAction } from '../interactions/context-menu.js';
import { addToPlaylist, createPlaylist } from './playlists.js';
import { saved } from './saved.svelte.js';

/** One entry for every track menu: pick a playlist, or start a new one with these tracks. */
export function addToPlaylistAction(ids: readonly string[]): MenuAction {
	saved.sync();
	const create = () => addToPlaylist(createPlaylist('New playlist'), ids);
	const playlists = saved.list('playlist');
	// A one-choice submenu is inlined by the menu, so say what the single choice does.
	if (!playlists.length) return { label: 'Add to new playlist', run: create };
	return {
		label: 'Add to playlist',
		children: [
			{ label: 'New playlist', run: create },
			...playlists.map(({ id, title }) => ({ label: title, run: () => addToPlaylist(id, ids) }))
		]
	};
}
