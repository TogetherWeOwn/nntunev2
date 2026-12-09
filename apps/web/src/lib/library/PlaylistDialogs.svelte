<script lang="ts">
	/** Loaded by the shell layout when a dialog is first asked for; every playlist dialog opens through `playlistDialogs`. A modal starts on its first control: the name field, or Cancel. */
	import EditPlaylistDialog from './EditPlaylistDialog.svelte';
	import './dialog.css';
	import { MAX_PLAYLIST_NAME, memberPlaylists } from './member-playlists.svelte.js';
	import { playlistDialogs } from './playlist-dialogs.svelte.js';

	const request = $derived(playlistDialogs.request);
	const ask = (node: HTMLDialogElement) => node.showModal();
</script>

{#if request?.kind === 'edit'}
	{#key request}<EditPlaylistDialog id={request.id} onclose={playlistDialogs.close} />{/key}
{:else if request?.kind === 'folder'}
	{#key request}
		{@render folderName(request.title, request.label, request.initial, request.submit)}
	{/key}
{:else if request?.kind === 'delete'}
	{@const target = memberPlaylists.get(request.id)}
	{@const { id, then } = request}
	{#key request}
		{@render confirm(`Delete “${target?.name ?? 'this playlist'}”?`, 'The playlist is removed from your account. The songs stay in the catalogue.', () => {
			void memberPlaylists.remove(id);
			then?.();
		})}
	{/key}
{:else if request?.kind === 'delete-folder'}
	{@const folder = memberPlaylists.folders.find((row) => row.id === request.id)}
	{@const id = request.id}
	{#key request}
		{@render confirm(`Delete “${folder?.name ?? 'this folder'}”?`, 'Its playlists move to Your Library.', () => void memberPlaylists.deleteFolder(id))}
	{/key}
{/if}

{#snippet folderName(title: string, label: string, initial: string, submit: (name: string) => void)}
	<dialog class="nt-playlist-dialog" aria-labelledby="folder-title" {@attach ask} onclose={playlistDialogs.close}>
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
	<dialog class="nt-playlist-dialog" aria-labelledby="confirm-title" {@attach ask} onclose={playlistDialogs.close}>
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
