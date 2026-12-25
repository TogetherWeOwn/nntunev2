import { untrack } from 'svelte';
import { tasteExclusionActions } from './taste-exclusion-menu.js';
import { goto } from '$app/navigation';
import type { PlaylistSummary } from '../api/playlist-client.js';
import type { MenuAction } from '../interactions/context-menu.js';
import { listener, type ListenerOwner } from '../listener/index.svelte.js';
import { pushToast } from '../shell/toasts.js';
import { memberPlaylists, playlistsFor } from './member-playlists.svelte.js';
import { playlistDialogs } from './playlist-dialogs.svelte.js';

const SEARCHABLE_FROM = 8;

export const playlistHref = (id: string) => `/playlist/${encodeURIComponent(id)}`;

const originOf = (owner?: ListenerOwner | null) => owner ?? untrack(() => listener.current);

/** Opens a playlist once it is made, unless the member has gone to another page meanwhile. */
export async function createPlaylistAndOpen(folder?: string, owner?: ListenerOwner | null) {
	const { pathname } = window.location;
	let scope: ListenerOwner | undefined;
	if (owner) {
		if (!owner.ensureCurrent()) return;
		scope = owner;
	} else if (folder) {
		const current = untrack(() => listener.current);
		if (!current || !current.ensureCurrent()) return;
		scope = current;
	} else {
		const current = untrack(() => listener.current);
		if (current && !current.isCurrent()) current.ensureCurrent();
		const live = untrack(() => listener.current);
		scope = live?.isCurrent() ? live : await listener.acquire();
		if (!scope || !scope.isCurrent()) return;
		const store = playlistsFor(scope);
		if (store.status !== 'ready') await store.load();
		if (!scope.isCurrent() || store.status !== 'ready') return;
	}
	const row = await playlistsFor(scope).create({ folder });
	if (row && scope.isCurrent() && window.location.pathname === pathname) await goto(playlistHref(row.id));
}

export async function playlistFromLiked(ids: readonly string[], owner?: ListenerOwner | null) {
	const scope = originOf(owner);
	if (!scope || !scope.ensureCurrent()) return;
	const { pathname } = window.location;
	const store = playlistsFor(scope);
	await store.load();
	if (!scope.isCurrent()) return;
	const row = await store.create({ name: store.freeName('Liked Songs'), tracks: ids });
	if (row && scope.isCurrent() && window.location.pathname === pathname) await goto(playlistHref(row.id));
}

export async function createFolder(owner?: ListenerOwner | null) {
	let scope: ListenerOwner | undefined;
	if (owner) {
		if (!owner.ensureCurrent()) return;
		scope = owner;
	} else if (owner === null) {
		const current = untrack(() => listener.current);
		if (current && !current.isCurrent()) current.ensureCurrent();
		const live = untrack(() => listener.current);
		scope = live?.isCurrent() ? live : await listener.acquire();
		if (!scope || !scope.isCurrent()) return;
	} else {
		const current = untrack(() => listener.current);
		if (!current || !current.ensureCurrent()) return;
		scope = current;
	}
	playlistDialogs.folder({
		title: 'Create folder',
		label: 'Name',
		initial: 'New folder',
		owner: scope,
		submit: (name, active) => void playlistsFor(active).createFolder(name)
	});
}

export function addToPlaylistAction(ids: readonly string[], owner?: ListenerOwner | null): MenuAction {
	const scope = originOf(owner);
	const store = scope ? playlistsFor(scope) : memberPlaylists;
	void store.load();
	const create = async () => {
		if (!scope || !scope.ensureCurrent()) return;
		const row = await playlistsFor(scope).create({ tracks: ids });
		if (row && scope.isCurrent()) pushToast(`Added to ${row.name}`, { action: { label: 'View', run: () => void goto(playlistHref(row.id)) } });
	};
	const { playlists } = store;
	if (!playlists.length) return { label: 'Add to new playlist', run: () => void create() };
	return {
		label: 'Add to playlist',
		search: playlists.length > SEARCHABLE_FROM ? 'Find a playlist' : undefined,
		children: [
			{ label: 'New playlist', pinned: true, run: () => void create() },
			...playlists.map(({ id, name }) => ({
				label: name,
				checked: ids.length > 0 && ids.every((mbid) => store.holds(id, mbid)) ? true : undefined,
				run: () => {
					if (!scope || !scope.ensureCurrent()) return;
					void playlistsFor(scope).add(id, ids);
				}
			}))
		]
	};
}

function folderAction(playlist: PlaylistSummary, scope: ListenerOwner | null): MenuAction {
	const store = scope ? playlistsFor(scope) : memberPlaylists;
	const move = (folder_id: string | null) => () => {
		if (!scope || !scope.ensureCurrent()) return;
		void playlistsFor(scope).update(playlist.id, { folder_id });
	};
	const fresh: MenuAction = { label: 'New folder', run: () => playlistDialogs.folder({
		title: 'Create folder', label: 'Name', initial: 'New folder', owner: scope,
		submit: (name, active) => void playlistsFor(active).createFolder(name).then((folder) => folder && active.isCurrent() && playlistsFor(active).update(playlist.id, { folder_id: folder.id }))
	}) };
	const others = store.folders.filter(({ id }) => id !== playlist.folder_id).map(({ id, name }) => ({ label: name, run: move(id) }));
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

export function playlistActions(playlist: PlaylistSummary, leave?: () => void, owner?: ListenerOwner | null): MenuAction[] {
	const scope = originOf(owner);
	const { id, is_public } = playlist;
	return [
		{ label: 'Edit details', run: () => playlistDialogs.edit(id, scope) },
		{ label: 'Duplicate', run: () => {
			if (!scope || !scope.ensureCurrent()) return;
			void playlistsFor(scope).duplicate(id).then((copy) => copy && scope.isCurrent() &&
				pushToast(`Made ${copy.name}`, { action: { label: 'View', run: () => void goto(playlistHref(copy.id)) } }));
		} },
		is_public
			? { label: 'Make private', hint: 'Public now. Any NNTune member with the link can open it.', run: () => { if (scope?.ensureCurrent()) void playlistsFor(scope).update(id, { is_public: false }); } }
			: { label: 'Make public', hint: 'Private now. Only you can open it.', run: () => { if (scope?.ensureCurrent()) void playlistsFor(scope).update(id, { is_public: true }); } },
		...(is_public ? [{ label: 'Copy link', run: () => void copyLink(id) }] : []),
		folderAction(playlist, scope),
		...tasteExclusionActions('playlist', id, scope),
		{ label: 'Delete', destructive: true, run: () => playlistDialogs.remove(id, leave, scope) }
	];
}

export const folderActions = ({ id, name }: { id: string; name: string }, owner?: ListenerOwner | null): MenuAction[] => {
	const scope = originOf(owner);
	return [
		{ label: 'Rename', run: () => playlistDialogs.folder({ title: 'Rename folder', label: 'Name', initial: name, owner: scope, submit: (next, active) => void playlistsFor(active).renameFolder(id, next) }) },
		{ label: 'Delete', destructive: true, run: () => playlistDialogs.removeFolder(id, scope) }
	];
};
