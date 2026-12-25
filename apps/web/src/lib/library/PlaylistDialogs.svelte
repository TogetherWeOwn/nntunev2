<script lang="ts">
	import { onDestroy } from 'svelte';
	import EditPlaylistDialog from './EditPlaylistDialog.svelte';
	import './dialog.css';
	import { listener } from '../listener/index.svelte.js';
	import { MAX_PLAYLIST_NAME, playlistsFor } from './member-playlists.svelte.js';
	import { playlistDialogs } from './playlist-dialogs.svelte.js';

	const request = $derived(playlistDialogs.request);
	const ask = (node: HTMLDialogElement) => {
		node.showModal();
		return () => { if (node.open) node.close(); };
	};

	// The close event is queued, so a new request can replace this dialog before it arrives.
	const closed = (event?: Event) => {
		if (event && !(event.currentTarget as HTMLDialogElement).isConnected) return;
		playlistDialogs.close();
	};
	// Leaving Library removes an open dialog, so `closed` ignores its event.
	onDestroy(playlistDialogs.close);

	$effect(() => {
		void listener.revision;
		if (request && !request.owner.isCurrent()) playlistDialogs.close();
	});
</script>

{#if request?.kind === 'edit'}
	{#key request}<EditPlaylistDialog id={request.id} owner={request.owner} onclose={closed} />{/key}
{:else if request?.kind === 'folder'}
	{@const { owner, submit } = request}
	{#key request}
		{@render folderName(request.title, request.label, request.initial, (name) => {
			if (!owner.ensureCurrent()) return;
			submit(name, owner);
		})}
	{/key}
{:else if request?.kind === 'delete'}
	{@const target = playlistsFor(request.owner).get(request.id)}
	{@const { id, owner, then } = request}
	{#key request}
		{@render confirm(`Delete “${target?.name ?? 'this playlist'}”?`, 'The playlist is removed from your account. The songs stay in the catalogue.', () => {
			if (!owner.ensureCurrent()) return;
			void playlistsFor(owner).remove(id);
			then?.();
		})}
	{/key}
{:else if request?.kind === 'delete-folder'}
	{@const folder = playlistsFor(request.owner).folders.find((row) => row.id === request.id)}
	{@const { id, owner } = request}
	{#key request}
		{@render confirm(`Delete “${folder?.name ?? 'this folder'}”?`, 'Its playlists move to Your Library.', () => {
			if (!owner.ensureCurrent()) return;
			void playlistsFor(owner).deleteFolder(id);
		})}
	{/key}
{/if}

{#snippet folderName(title: string, label: string, initial: string, submit: (name: string) => void)}
	<dialog class="nt-playlist-dialog" aria-labelledby="folder-title" {@attach ask} onclose={closed}>
		<form method="dialog" onsubmit={(event) => {
			const name = new FormData(event.currentTarget).get('name');
			if (typeof name === 'string' && name.trim()) submit(name);
		}}>
			<h1 id="folder-title">{title}</h1>
			<label>{label}
				<input type="text" name="name" value={initial} maxlength={MAX_PLAYLIST_NAME} required autocomplete="off" />
			</label>
			<div class="buttons">
				<button type="button" class="ghost" onclick={(event) => event.currentTarget.closest('dialog')?.close()}>Cancel</button>
				<button type="submit">Save</button>
			</div>
		</form>
	</dialog>
{/snippet}

{#snippet confirm(title: string, message: string, run: () => void)}
	<dialog class="nt-playlist-dialog" aria-labelledby="confirm-title" {@attach ask} onclose={closed}>
		<form method="dialog">
			<h1 id="confirm-title">{title}</h1>
			<p>{message}</p>
			<div class="buttons">
				<button type="submit" class="ghost">Cancel</button>
				<button type="submit" class="danger" onclick={run}>Delete</button>
			</div>
		</form>
	</dialog>
{/snippet}
