<script lang="ts">
	import Icon from '../design/Icon.svelte';
	import { displayArtist, displayTitle } from '../library/order.js';
	import { shellQueue } from '../shell/queue-panel.svelte.js';
	import Artwork from './Artwork.svelte';
	import PlayerQueue from './PlayerQueue.svelte';
	import { getAppPlayer } from './appPlayerContext.js';

	let { page = false }: { page?: boolean } = $props();
	const player = getAppPlayer();
	const { queue } = player;
	const titleId = $props.id();
	let root = $state<HTMLElement>();
	let tab = $state<'queue' | 'recent'>('queue');
	// The queue already knows what this session played, most recent first.
	const played = $derived($queue.tracks.slice(0, Math.max(0, $queue.currentIndex)).reverse());

	function close(): void {
		shellQueue.open = false;
		document.getElementById('nt-player-queue')?.focus();
	}
</script>

<svelte:window onkeydown={(event) => {
	if (!page && event.key === 'Escape' && !event.defaultPrevented && event.target instanceof Node && root?.contains(event.target)) close();
}} />

<section class="queue-panel" class:page aria-labelledby={titleId} bind:this={root}>
	<header>
		<h2 id={titleId}>Queue</h2>
		{#if !page}
			<button type="button" aria-label="Close queue panel" title="Close queue panel" onclick={close}><Icon name="x" size={18} /></button>
		{/if}
	</header>
	<div class="tabs" role="group" aria-label="Queue view">
		<button type="button" aria-pressed={tab === 'queue'} onclick={() => (tab = 'queue')}>Queue</button>
		<button type="button" aria-pressed={tab === 'recent'} onclick={() => (tab = 'recent')}>Recently played</button>
	</div>
	<div hidden={tab !== 'queue'}>
		<PlayerQueue panel state={$queue} confirmDestructive
			announcement={player.queueAnnouncement.text} announcementVersion={player.queueAnnouncement.version}
			onplaynow={player.playQueued} onmove={player.moveQueuedTrack} onremove={player.removeQueuedTrack}
			onclear={player.clearQueuedTracks} />
	</div>
	{#if tab === 'recent'}
		<ul class="recent" aria-label="Recently played">
			{#each played as track (track.id)}
				<li>
					<button type="button" aria-label="Play {displayTitle(track)}{track.artist ? ' — ' + track.artist : ''}" onclick={() => player.playQueued(track.id)}>
						<span class="art" aria-hidden="true"><Artwork src={track.artworkUrl} /></span>
						<span class="text"><strong>{displayTitle(track)}</strong><small>{displayArtist(track)}</small></span>
					</button>
				</li>
			{:else}
				<li class="empty"><p>Nothing played yet.</p></li>
			{/each}
		</ul>
	{/if}
</section>

<style>
	.queue-panel { padding-inline: var(--nt-space-2); }
	header { display: flex; align-items: center; justify-content: space-between; padding-inline: var(--nt-space-2); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); line-height: var(--nt-leading-base); }
	header button { display: inline-grid; place-items: center; min-inline-size: 2.25rem; min-block-size: 2.25rem; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; }
	header button:is(:hover, :focus-visible) { color: var(--nt-fg); background: var(--nt-surface-hover); }
	.tabs { display: flex; gap: var(--nt-space-2); padding: var(--nt-space-2); }
	.tabs button { min-block-size: 2rem; padding-inline: var(--nt-space-3); border: 0; border-radius: 999px; background: var(--nt-surface-hover); color: var(--nt-fg); font: inherit; cursor: pointer; }
	.tabs button[aria-pressed='true'] { background: var(--nt-accent); color: var(--nt-accent-fg); }
	.recent { margin: 0; padding: 0; list-style: none; }
	.recent button { display: grid; grid-template-columns: 3rem minmax(0, 1fr); align-items: center; gap: var(--nt-space-2); inline-size: 100%; min-block-size: 3.5rem; padding: var(--nt-space-1) var(--nt-space-2); border: 0; border-radius: var(--nt-radius); background: none; color: inherit; font: inherit; text-align: start; cursor: pointer; }
	.recent button:hover { background: var(--nt-surface-hover); }
	.art :global(img) { display: block; inline-size: 100%; aspect-ratio: 1; object-fit: cover; border-radius: var(--nt-radius-md); }
	.text { display: grid; min-inline-size: 0; }
	.text :is(strong, small) { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.text small, .empty { color: var(--nt-fg-muted); }
	.empty { padding: var(--nt-space-4) var(--nt-space-2); text-align: center; }
</style>
