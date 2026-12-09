import { tasteExclusionActions } from './taste-exclusion-menu.js';
import { goto } from '$app/navigation';
import type { PlaylistSummary } from '../api/playlist-client.js';
import type { MenuAction } from '../interactions/context-menu.js';
import { pushToast } from '../shell/toasts.js';
import { memberPlaylists } from './member-playlists.svelte.js';
import { playlistDialogs } from './playlist-dialogs.svelte.js';

/** Past this many playlists the submenu gets a search box. */
const SEARCHABLE_FROM = 8;

export const playlistHref = (id: string) => `/playlist/${encodeURIComponent(id)}`;

/** Makes the next “My playlist #N” and opens it. */
export async function createPlaylistAndOpen(folder?: string) {
	const row = await memberPlaylists.create({ folder });
	if (row) await goto(playlistHref(row.id));
}

/** “Make this a playlist” on Liked Songs: one create call holding the songs in the order shown, then its page. */
export async function playlistFromLiked(ids: readonly string[]) {
	await memberPlaylists.load();
	const row = await memberPlaylists.create({ name: memberPlaylists.freeName('Liked Songs'), tracks: ids });
	if (row) await goto(playlistHref(row.id));
}

export const createFolder = () =>
	playlistDialogs.folder({ title: 'Create folder', label: 'Name', initial: 'New folder', submit: (name) => void memberPlaylists.createFolder(name) });

/** One entry for every track menu: pick a playlist, or start a new one with these tracks. */
export function addToPlaylistAction(ids: readonly string[]): MenuAction {
	void memberPlaylists.load();
	const create = async () => {
		const row = await memberPlaylists.create({ tracks: ids });
		if (row) pushToast(`Added to ${row.name}`, { action: { label: 'View', run: () => void goto(playlistHref(row.id)) } });
	};
	const { playlists } = memberPlaylists;
	// A one-choice submenu is inlined by the menu, so say what the single choice does.
	if (!playlists.length) return { label: 'Add to new playlist', run: () => void create() };
	return {
		label: 'Add to playlist',
		search: playlists.length > SEARCHABLE_FROM ? 'Find a playlist' : undefined,
		children: [
			{ label: 'New playlist', pinned: true, run: () => void create() },
			...playlists.map(({ id, name }) => ({
				label: name,
				checked: ids.length > 0 && ids.every((mbid) => memberPlaylists.holds(id, mbid)) ? true : undefined,
				run: () => void memberPlaylists.add(id, ids)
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
	// A one-choice submenu is inlined by the menu, so say what the single choice does.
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

/** The ⋯ menu of a playlist: on its page, in the sidebar and in Your Library. `leave` runs after a confirmed delete. */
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
