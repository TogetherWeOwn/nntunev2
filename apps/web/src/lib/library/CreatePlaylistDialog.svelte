<script module lang="ts">
	let opened = $state(false);
	/** The one entry point for a new playlist; mount `CreatePlaylistDialog` once where it is called. */
	export const openCreatePlaylist = () => { opened = true; };
</script>

<script lang="ts">
	import { goto } from '$app/navigation';
	import { createPlaylist, MAX_PLAYLIST_NAME } from './playlists.js';

	let dialog = $state<HTMLDialogElement>();
	let name = $state('');

	$effect(() => {
		if (opened && dialog && !dialog.open) {
			name = '';
			dialog.showModal();
		}
	});

	function submit(event: SubmitEvent) {
		event.preventDefault();
		const id = createPlaylist(name);
		dialog?.close();
		void goto(`/playlist/${id}`);
	}
</script>

<dialog bind:this={dialog} aria-labelledby="create-playlist-title" onclose={() => (opened = false)}>
	<form onsubmit={submit}>
		<h2 id="create-playlist-title">New playlist</h2>
		<label>Name <input bind:value={name} maxlength={MAX_PLAYLIST_NAME} placeholder="New playlist" autocomplete="off" /></label>
		<div class="buttons">
			<button type="button" class="nt-button nt-button--ghost" onclick={() => dialog?.close()}>Cancel</button>
			<button type="submit" class="nt-button">Create</button>
		</div>
	</form>
</dialog>

<style>
	dialog { inline-size: min(24rem, calc(100vw - 2rem)); padding: var(--nt-space-px-24); border: 0; border-radius: var(--nt-radius-dialog); background: var(--nt-bg-raised); color: var(--nt-fg); box-shadow: 0 16px 24px rgb(0 0 0 / 0.3), 0 6px 8px rgb(0 0 0 / 0.2); }
	dialog::backdrop { background: var(--nt-scrim); }
	form, label { display: grid; gap: var(--nt-space-px-12); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); line-height: var(--nt-leading-base); }
	label { font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); }
	input { padding: var(--nt-space-px-12); border: 1px solid var(--nt-border); border-radius: var(--nt-radius-sm); background: var(--nt-surface-pane); color: var(--nt-fg); font: inherit; }
	.buttons { display: flex; justify-content: flex-end; gap: var(--nt-space-px-8); }
	.buttons button { min-block-size: var(--nt-control); padding-inline: var(--nt-space-px-24); border-radius: var(--nt-radius-pill); cursor: pointer; font: inherit; font-weight: var(--nt-weight-strong); }
</style>
