<script lang="ts">
	import { onMount } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import type { CatalogueTrack } from './client.js';
	import { creditText } from './credit-text.js';
	import TrackCredits from './TrackCredits.svelte';

	let { mbid, onclose }: { mbid: string; onclose: () => void } = $props();
	let dialog = $state<HTMLDialogElement>();
	let track = $state.raw<CatalogueTrack>();

	onMount(() => dialog!.showModal());
</script>

<dialog bind:this={dialog} aria-label={track ? `Credits for ${track.title}` : 'Credits'} {onclose}
	onclick={(event) => { if (event.target === dialog) dialog?.close(); }}>
	<div class="body">
		<header>
			<div class="heading">
				<h1>{track?.title ?? 'Credits'}</h1>
				{#if track}<p>{creditText(track.artists, track.artist) ?? ''}</p>{/if}
			</div>
			<form method="dialog"><button type="submit" class="icon" aria-label="Close"><Icon name="x" size={20} /></button></form>
		</header>
		<TrackCredits {mbid} onloaded={(row) => (track = row)} />
	</div>
</dialog>

<style>
	dialog { inline-size: min(28rem, calc(100vw - 2rem)); max-block-size: min(90dvh, 40rem); padding: 0; border: 0; border-radius: var(--nt-radius-dialog); background: var(--nt-bg-raised); color: var(--nt-fg); box-shadow: var(--nt-shadow); overflow: auto; }
	dialog:modal { overscroll-behavior: contain; }
	dialog::backdrop { background: var(--nt-scrim); overscroll-behavior: contain; }
	.body { display: grid; gap: var(--nt-space-px-24); padding: var(--nt-space-px-24); }
	header { display: flex; align-items: start; gap: var(--nt-space-px-12); }
	.heading { flex: 1; min-inline-size: 0; }
	h1 { margin: 0; font-size: var(--nt-text-xl); line-height: var(--nt-leading-sm); overflow-wrap: anywhere; }
	.heading p { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); overflow-wrap: anywhere; }
	.icon { display: grid; place-items: center; inline-size: 2.25rem; block-size: 2.25rem; padding: 0; border: 0; border-radius: 50%; background: transparent; color: var(--nt-fg-muted); cursor: pointer; }
	.icon:hover { background: var(--nt-surface-tint); color: var(--nt-fg); }
</style>
