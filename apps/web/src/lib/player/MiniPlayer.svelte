<script lang="ts">
	import Artwork from './Artwork.svelte';
	import PlayerSeek from './PlayerSeek.svelte';
	import PlayerTransport from './PlayerTransport.svelte';
	import { untrack } from 'svelte';
	import { setAppPlayer, type AppPlayer } from './appPlayerContext.js';
	import { displayArtist, displayTitle } from '../library/order.js';

	let { player, onback }: { player: AppPlayer; onback: () => void } = $props();
	const { media } = setAppPlayer(untrack(() => player));
	const seekState = media.absoluteSeek;
	const track = $derived(player.selection.track);
</script>

<main class="mini" aria-label="Mini player">
	{#if track}
		<div class="identity">
			<span class="art" aria-hidden="true"><Artwork src={track.artworkUrl} eager /></span>
			<span class="text">
				<strong>{displayTitle(track)}</strong>
				{#if displayArtist(track)}<small>{displayArtist(track)}</small>{/if}
			</span>
		</div>
		<PlayerTransport compact large />
		{#key $seekState.attachment}<PlayerSeek state={$seekState} seek={media.seek} compact />{/key}
	{:else}
		<p class="empty">Nothing is playing.</p>
	{/if}
	<button class="back" type="button" onclick={onback}>Back to app</button>
</main>

<style>
	.mini {
		display: grid;
		gap: var(--nt-space-2);
		min-block-size: 100dvh;
		box-sizing: border-box;
		padding: var(--nt-space-3);
		align-content: center;
		background: var(--nt-shell-page);
	}
	.identity { display: flex; align-items: center; gap: var(--nt-space-3); min-inline-size: 0; }
	.art { flex: none; inline-size: 3.5rem; }
	.art :global(img) { display: block; inline-size: 100%; aspect-ratio: 1; object-fit: cover; border-radius: var(--nt-radius-sm); }
	.text { display: grid; min-inline-size: 0; }
	.text :is(strong, small) { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.text strong { font-weight: var(--nt-weight-strong); }
	.text small { color: var(--nt-fg-muted); font-size: var(--nt-text-xs); }
	.mini :global(.nt-player-transport) { justify-content: center; }
	.empty { margin: 0; color: var(--nt-fg-muted); text-align: center; }
	.back {
		justify-self: center;
		min-block-size: 2.75rem;
		padding-inline: var(--nt-space-4);
		border: 1px solid var(--nt-border);
		border-radius: var(--nt-radius-pill);
		background: transparent;
		color: var(--nt-fg);
		font: var(--nt-weight-strong) var(--nt-text-sm) / 1 var(--nt-font);
		cursor: pointer;
	}
	.back:hover { background: var(--nt-surface-hover); }
	.back:focus-visible { outline: var(--nt-focus-ring-width) solid var(--nt-focus-ring); outline-offset: var(--nt-focus-ring-offset); }
</style>
