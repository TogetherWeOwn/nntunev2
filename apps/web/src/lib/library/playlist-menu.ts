import { tasteExclusionActions } from './taste-exclusion-menu.js';
import { goto } from '$app/navigation';
import type { NewSong, PlaylistSummary } from '../api/playlist-client.js';
import type { MenuAction } from '../interactions/context-menu.js';
import { pushToast } from '../shell/toasts.js';
import { memberPlaylists } from './member-playlists.svelte.js';
import { playlistDialogs } from './playlist-dialogs.svelte.js';

const SEARCHABLE_FROM = 8;

export const playlistHref = (id: string) => `/playlist/${encodeURIComponent(id)}`;

/** Opens a playlist once it is made, unless the member has gone to another page meanwhile. */
export async function createPlaylistAndOpen(folder?: string) {
	const { pathname } = window.location;
	const row = await memberPlaylists.create({ folder });
	if (row && window.location.pathname === pathname) await goto(playlistHref(row.id));
}

export async function playlistFromLiked(songs: readonly NewSong[]) {
	const { pathname } = window.location;
	await memberPlaylists.load();
	const row = await memberPlaylists.create({ name: memberPlaylists.freeName('Liked Songs'), tracks: songs });
	if (row && window.location.pathname === pathname) await goto(playlistHref(row.id));
}

export const createFolder = () =>
	playlistDialogs.folder({ title: 'Create folder', label: 'Name', initial: 'New folder', submit: (name) => void memberPlaylists.createFolder(name) });

/** Adds songs as the page had them: each keeps the edition it played or showed. */
export function addToPlaylistAction(songs: readonly NewSong[]): MenuAction {
	void memberPlaylists.load();
	const create = async () => {
		const row = await memberPlaylists.create({ tracks: songs });
		if (row) pushToast(`Added to ${row.name}`, { action: { label: 'View', run: () => void goto(playlistHref(row.id)) } });
	};
	const { playlists } = memberPlaylists;
	if (!playlists.length) return { label: 'Add to new playlist', run: () => void create() };
	return {
		label: 'Add to playlist',
		search: playlists.length > SEARCHABLE_FROM ? 'Find a playlist' : undefined,
		children: [
			{ label: 'New playlist', pinned: true, run: () => void create() },
			...playlists.map(({ id, name }) => ({
				label: name,
				checked: songs.length > 0 && songs.every((song) => memberPlaylists.holds(id, song.track_mbid)) ? true : undefined,
				run: () => void memberPlaylists.add(id, songs)
			}))
		]
	};
}

function folderAction(playlist: PlaylistSummary): MenuAction {
	const move = (folder_id: string | null) => () => void memberPlaylists.update(playlist.id, { folder_id });
	const fresh: MenuAction = { label: 'New folder', run: () => playlistDialogs.folder({
		title: 'Create folder', label: 'Name', initial: 'New folder',
		submit: (name) => void memberPlaylists.createFolder(name).then((folder) => folder && memberPlaylists.update(playlist.id, { folder_id: folder.id }))
	}) };
	const others = memberPlaylists.folders.filter(({ id }) => id !== playlist.folder_id).map(({ id, name }) => ({ label: name, run: move(id) }));
	const label = playlist.folder_id ? 'Move to folder' : 'Add to folder';
	if (!others.length && !playlist.folder_id) return { ...fresh, label: 'Add to new folder' };
	return { label, children: [...(playlist.folder_id ? [{ label: 'Your Library', run: move(null) }] : []), ...others, fresh] };
}

async function copyLink(id: string) {
	try {
		await navigator.clipboard.writeText(new URL(playlistHref(id), location.href).href);
		pushToast('Link copied');
	} catch {
		pushToast('We couldn’t copy the link.');
	}
}

export function playlistActions(playlist: PlaylistSummary, leave?: () => void): MenuAction[] {
	const { id, is_public } = playlist;
	return [
		{ label: 'Edit details', run: () => playlistDialogs.edit(id) },
		{ label: 'Duplicate', run: () => void memberPlaylists.duplicate(id).then((copy) => copy &&
			pushToast(`Made ${copy.name}`, { action: { label: 'View', run: () => void goto(playlistHref(copy.id)) } })) },
		is_public
			? { label: 'Make private', hint: 'Public now. Any NNTune member with the link can open it.', run: () => void memberPlaylists.update(id, { is_public: false }) }
			: { label: 'Make public', hint: 'Private now. Only you can open it.', run: () => void memberPlaylists.update(id, { is_public: true }) },
		...(is_public ? [{ label: 'Copy link', run: () => void copyLink(id) }] : []),
		folderAction(playlist),
		...tasteExclusionActions('playlist', id),
		{ label: 'Delete', destructive: true, run: () => playlistDialogs.remove(id, leave) }
	];
}

export const folderActions = ({ id, name }: { id: string; name: string }): MenuAction[] => [
	{ label: 'Rename', run: () => playlistDialogs.folder({ title: 'Rename folder', label: 'Name', initial: name, submit: (next) => void memberPlaylists.renameFolder(id, next) }) },
	{ label: 'Delete', destructive: true, run: () => playlistDialogs.removeFolder(id) }
];
