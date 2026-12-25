import { tasteExclusionActions } from './taste-exclusion-menu.js';
import { goto } from '$app/navigation';
import type { NewSong, PlaylistSummary } from '../api/playlist-client.js';
import { heldAccountSession } from '../auth-fence.js';
import type { MenuAction } from '../interactions/context-menu.js';
import { pushToast } from '../shell/toasts.js';
import { memberPlaylists } from './member-playlists.svelte.js';
import { playlistDialogs } from './playlist-dialogs.svelte.js';

const SEARCHABLE_FROM = 8;

export const playlistHref = (id: string) => `/playlist/${encodeURIComponent(id)}`;

const open = ({ id }: PlaylistSummary) => void goto(playlistHref(id));

/** Opens a playlist once it is made, unless the member has gone to another page since the click. */
function openWhenMade() {
	const { pathname } = location;
	return (row: PlaylistSummary) => { if (location.pathname === pathname) open(row); };
}

/** Set while a click on the playlist page is still loading; resolves once the last such click has ended. */
export const leaving: { page?: Promise<void> } = {};

/** Opens the library from the page of a deleted playlist, unless the member is on the way elsewhere or another account signs in. */
async function leavePlaylist(id: string) {
	const session = heldAccountSession();
	await leaving.page;
	if (!session?.isCurrent() || location.pathname !== playlistHref(id)) return;
	// SvelteKit cannot cancel a navigation, so one that stays on this page takes its place.
	const stay = () => void goto(location.href, { shallow: true, replace: true });
	session.signal.addEventListener('abort', stay, { once: true });
	await goto('/library');
	session.signal.removeEventListener('abort', stay);
}

/** A stale View must not take the next account to this playlist. */
function view(row: PlaylistSummary) {
	const session = heldAccountSession();
	return { action: { label: 'View', run: () => { if (session?.isCurrent()) open(row); } } };
}

export const createPlaylistAndOpen = (folder?: string) => memberPlaylists.create({ folder }, openWhenMade());

export async function playlistFromLiked(songs: readonly NewSong[]) {
	const session = heldAccountSession(), whenMade = openWhenMade();
	if (session?.isCurrent()) await memberPlaylists.load();
	if (!session?.isCurrent()) return;
	await memberPlaylists.create({ name: memberPlaylists.freeName('Liked Songs'), tracks: songs }, whenMade);
}

export const createFolder = () =>
	playlistDialogs.folder({ title: 'Create folder', label: 'Name', initial: 'New folder', submit: (name) => void memberPlaylists.createFolder(name) });

/** Adds songs as the page had them: each keeps the edition it played or showed. */
export function addToPlaylistAction(songs: readonly NewSong[]): MenuAction {
	void memberPlaylists.load();
	const create = () => memberPlaylists.create({ tracks: songs }, (row) => pushToast(`Added to ${row.name}`, view(row)));
	const { playlists } = memberPlaylists;
	if (!playlists.length) return { label: 'Add to new playlist', run: create };
	return {
		label: 'Add to playlist',
		search: playlists.length > SEARCHABLE_FROM ? 'Find a playlist' : undefined,
		children: [
			{ label: 'New playlist', pinned: true, run: create },
			...playlists.map(({ id, name }) => ({
				label: name,
				checked: songs.length > 0 && songs.every((song) => memberPlaylists.holds(id, song.track_mbid)) ? true : undefined,
				run: () => memberPlaylists.add(id, songs)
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

export function playlistActions(playlist: PlaylistSummary): MenuAction[] {
	const { id, is_public, pending } = playlist;
	const make = (is_public: boolean, hint?: string): MenuAction =>
		({ label: is_public ? 'Make public' : 'Make private', hint, run: () => void memberPlaylists.update(id, { is_public }) });
	const access = pending ? [make(false), make(true)] : is_public
		? [make(false, 'Public now. Any NNTune member with the link can open it.'), { label: 'Copy link', atOnce: true, run: () => void copyLink(id) }]
		: [make(true, 'Private now. Only you can open it.')];
	return [
		{ label: 'Edit details', run: () => playlistDialogs.edit(id) },
		{ label: 'Duplicate', run: () => void memberPlaylists.duplicate(id, (copy) => pushToast(`Made ${copy.name}`, view(copy))) },
		...access,
		folderAction(playlist),
		...tasteExclusionActions('playlist', id),
		{ label: 'Delete', destructive: true, run: () => playlistDialogs.remove(id, () => leavePlaylist(id)) }
	];
}

export const folderActions = ({ id, name }: { id: string; name: string }): MenuAction[] => [
	{ label: 'Rename', run: () => playlistDialogs.folder({ title: 'Rename folder', label: 'Name', initial: name, submit: (next) => void memberPlaylists.renameFolder(id, next) }) },
	{ label: 'Delete', destructive: true, run: () => playlistDialogs.removeFolder(id) }
];
