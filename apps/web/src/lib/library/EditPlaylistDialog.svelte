<script lang="ts">
	import { onMount } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import { listener, type ListenerOwner } from '../listener/index.svelte.js';
	import Artwork from '../player/Artwork.svelte';
	import CoverCropper from './CoverCropper.svelte';
	import './dialog.css';
	import { MAX_PLAYLIST_DESCRIPTION, MAX_PLAYLIST_NAME, memberPlaylists } from './member-playlists.svelte.js';

	let { id, owner, onclose }: { id: string; owner: ListenerOwner; onclose: (event?: Event) => void } = $props();

	const MAX_PHOTO_BYTES = 20_000_000;
	// svelte-ignore state_referenced_locally
	const playlist = memberPlaylists.get(id);
	// svelte-ignore state_referenced_locally
	const unsaved = memberPlaylists.unsavedDetails(id);
	const chosen = (blob: Blob) => ({ blob, url: URL.createObjectURL(blob) });
	let dialog = $state<HTMLDialogElement>();
	let picker = $state<HTMLInputElement>();
	let name = $state(unsaved.name ?? playlist?.name ?? '');
	let description = $state(unsaved.description ?? playlist?.description ?? '');
	let picked = $state<File>();
	let problem = $state('');
	let cover = $state.raw<{ blob: Blob; url: string } | 'remove' | undefined>(unsaved.cover === null ? 'remove' : unsaved.cover && chosen(unsaved.cover));
	const shown = $derived(cover === 'remove' ? null : cover?.url ?? playlist?.cover_url ?? null);

	onMount(() => {
		if (!owner.isCurrent()) {
			onclose();
			return;
		}
		dialog?.showModal();
		return () => { if (dialog?.open) dialog.close(); };
	});
	$effect(() => {
		void listener.revision;
		if (!owner.isCurrent() && dialog?.open) dialog.close();
	});
	$effect(() => () => { if (cover && cover !== 'remove') URL.revokeObjectURL(cover.url); });

	function choose(event: Event & { currentTarget: HTMLInputElement }) {
		const file = event.currentTarget.files?.[0];
		event.currentTarget.value = '';
		if (!file) return;
		problem = '';
		if (!file.type.startsWith('image/') || file.size > MAX_PHOTO_BYTES) problem = 'Choose a photo that is an image under 20 MB.';
		else picked = file;
	}

	function use(blob: Blob) {
		if (cover && cover !== 'remove') URL.revokeObjectURL(cover.url);
		cover = chosen(blob);
		picked = undefined;
	}

	function save(event: SubmitEvent) {
		event.preventDefault();
		const activeOwner = owner;
		dialog?.close();
		if (!activeOwner.ensureCurrent()) return;
		// The page can already show text that was not saved, so that counts as changed too. It is asked for now because an earlier save can have failed since this opened.
		const typed = { name: name.trim(), description: description.trim() }, failed = memberPlaylists.unsavedDetails(id);
		memberPlaylists.saveDetails(id, {
			...((typed.name !== playlist?.name || 'name' in failed) && { name: typed.name }),
			...((typed.description !== playlist?.description || 'description' in failed) && { description: typed.description }),
			...(cover && { cover: cover === 'remove' ? null : cover.blob })
		}, unsaved);
	}
</script>

<dialog bind:this={dialog} class="nt-playlist-dialog" aria-labelledby="edit-playlist-title" closedby="any" {onclose}>
	{#if picked}
		<h1 id="edit-playlist-title">Crop photo</h1>
		<CoverCropper file={picked} onuse={use} oncancel={() => (picked = undefined)} />
	{:else}
		<form onsubmit={save}>
			<h1 id="edit-playlist-title">Edit details</h1>
			<div class="top">
				<div class="cover">
					<button type="button" class="tile" aria-label="Choose a photo" onclick={() => picker?.click()}>
						{#if shown}<Artwork src={shown} alt="" class="image" />{:else}<Icon name="list-music" size={48} />{/if}
						<span class="hover">Choose photo</span>
					</button>
					{#if shown}<button type="button" class="remove" onclick={() => (cover = 'remove')}>Remove photo</button>{/if}
				</div>
				<div class="fields">
					<label>Name
						<input type="text" bind:value={name} maxlength={MAX_PLAYLIST_NAME} required autocomplete="off" {@attach (field) => field.focus()} />
					</label>
					<label>Description
						<textarea bind:value={description} maxlength={MAX_PLAYLIST_DESCRIPTION} placeholder="Add an optional description"></textarea>
					</label>
				</div>
			</div>
			<input bind:this={picker} type="file" accept="image/*" hidden onchange={choose} />
			{#if problem}<p class="problem" role="alert">{problem}</p>{/if}
			<div class="buttons">
				<button type="button" class="ghost" onclick={() => { memberPlaylists.discardDetails(id, unsaved); dialog?.close(); }}>Cancel</button>
				<button type="submit" disabled={!name.trim()}>Save</button>
			</div>
		</form>
	{/if}
</dialog>

<style>
	dialog { inline-size: min(34rem, calc(100vw - 2rem)); }
	.top { display: grid; gap: var(--nt-space-px-16); justify-items: center; }
	.cover { display: grid; justify-items: center; gap: var(--nt-space-px-8); }
	.tile { position: relative; display: grid; place-items: center; inline-size: min(12rem, 100%); aspect-ratio: 1; padding: 0; overflow: hidden; border: 0; border-radius: var(--nt-radius-sm); background: var(--nt-shell-elevated); color: var(--nt-fg-muted); cursor: pointer; box-shadow: 0 4px 60px rgb(0 0 0 / 0.5); }
	.tile :global(.image) { inline-size: 100%; block-size: 100%; object-fit: cover; }
	.hover { position: absolute; inset: 0; display: grid; place-content: center; justify-items: center; gap: var(--nt-space-px-8); background: rgb(0 0 0 / 0.65); color: #fff; font-size: var(--nt-text-sm); opacity: 0; }
	.tile:is(:hover, :focus-visible) .hover { opacity: 1; }
	@media (pointer: coarse) { .hover { inset: auto 0 0; padding: var(--nt-space-px-6); grid-auto-flow: column; place-content: center; } .hover { opacity: 1; } }
	.remove { padding: 0; border: 0; background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); text-decoration: underline; cursor: pointer; }
	.remove:hover { color: var(--nt-fg); }
	.fields { display: grid; gap: var(--nt-space-px-16); inline-size: 100%; }
	.problem { color: var(--nt-bad-text); font-size: var(--nt-text-sm); }
	@media (width >= 38rem) {
		.top { grid-template-columns: 12rem minmax(0, 1fr); align-items: start; }
	}
</style>
