<script lang="ts">
	import { navigating } from '$app/state';
	import Icon from '../design/Icon.svelte';
	import { displayArtist, displayTitle } from '../library/order.js';
	import { shellQueue } from '../shell/queue-panel.svelte.js';
	import Artwork from './Artwork.svelte';
	import PlayerQueue from './PlayerQueue.svelte';
	import { getAppPlayer } from './appPlayerContext.js';
	import { claimPlay } from '../latest.js';
	import { queueTrackMenuActions } from '../settings/hidden.svelte.js';

	let { page = false }: { page?: boolean } = $props();
	const player = getAppPlayer();
	const { queue } = player;
	const titleId = $props.id();
	let root = $state<HTMLElement>();
	let tab = $state<'queue' | 'recent'>('queue');
	const played = $derived($queue.tracks.slice(0, Math.max(0, $queue.currentIndex)).map((track, index) => ({ track, index })).reverse());

	function playNow(index: number): void {
		claimPlay();
		player.playQueued(index);
	}

	function focusQueueOpener(): void {
		const target = document.getElementById('nt-player-queue') ?? document.querySelector<HTMLElement>('main');
		if (target?.localName === 'main' && !target.hasAttribute('tabindex')) target.tabIndex = -1;
		target?.focus();
	}

	async function close(): Promise<void> {
		const navigation = navigating.willUnload ? null : navigating.complete;
		shellQueue.open = false;
		focusQueueOpener();
		if (!navigation) return;

		// SvelteKit resets focus when the pending route commits. Only restore it
		// if the listener hasn't moved focus to another control in the meantime.
		const restore = new AbortController();
		document.addEventListener('focusin', (event) => {
			if (event.target !== document.body) restore.abort();
		}, { signal: restore.signal });
		try {
			await navigation;
			if (!restore.signal.aborted && !shellQueue.open && document.activeElement === document.body) {
				focusQueueOpener();
			}
		} catch {
			// A superseded navigation never committed its focus reset.
		} finally {
			restore.abort();
		}
	}
</script>

<svelte:window onkeydown={(event) => {
	if (!page && event.key === 'Escape' && !event.defaultPrevented && event.target instanceof Node && root?.contains(event.target)) void close();
}} />

<section class="queue-panel" class:page aria-labelledby={titleId} bind:this={root}>
	<header>
		{#if page}<h1 id={titleId}>Queue</h1>{:else}<h2 id={titleId}>Queue</h2>{/if}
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
			onplaynow={playNow} onmove={player.moveQueuedTrack} onremove={player.removeQueuedTrack}
			onclear={player.clearQueuedTracks} rowActions={queueTrackMenuActions} />
	</div>
	{#if tab === 'recent'}
		<ul class="recent" aria-label="Recently played">
			{#each played as { track, index } (index)}
				<li>
					<button type="button" aria-label="Play {displayTitle(track)}{track.artist ? ' — ' + track.artist : ''}" onclick={() => playNow(index)}>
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
	.queue-panel { padding-inline: var(--nt-space-px-8); }
	.queue-panel.page { padding-block-start: var(--nt-space-px-24); }
	header { display: flex; align-items: center; justify-content: space-between; padding-inline: var(--nt-space-px-8); }
	header :is(h1, h2) { margin: 0; font-size: var(--nt-text-2xl); line-height: var(--nt-leading-base); }
	.page header :is(h1, h2) { font-size: clamp(2rem, 1rem + 3vw, 3rem); font-weight: var(--nt-weight-display); letter-spacing: -0.04em; line-height: var(--nt-leading-display); }
	header button { display: inline-grid; place-items: center; min-inline-size: 2.25rem; min-block-size: 2.25rem; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; }
	header button:is(:hover, :focus-visible) { color: var(--nt-fg); background: var(--nt-shell-hover); }
	.tabs { display: flex; gap: var(--nt-space-px-8); padding: var(--nt-space-px-16) var(--nt-space-px-8) var(--nt-space-px-8); }
	.tabs button { min-block-size: 2rem; padding-inline: var(--nt-space-px-12); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font: inherit; cursor: pointer; }
	.tabs button:hover { background: var(--nt-surface-tint-hover); }
	.tabs button[aria-pressed='true'] { background: var(--nt-accent); color: var(--nt-accent-fg); }
	.recent { margin: 0; padding: 0; list-style: none; }
	.recent button { display: grid; grid-template-columns: 2.5rem minmax(0, 1fr); align-items: center; gap: var(--nt-space-px-12); inline-size: 100%; min-block-size: 3.5rem; padding: var(--nt-space-px-8) var(--nt-space-px-16); border: 0; border-radius: var(--nt-radius-sm); background: none; color: inherit; font: inherit; text-align: start; cursor: pointer; }
	.recent button:hover { background: var(--nt-shell-hover); }
	.art :global(img) { display: block; inline-size: 100%; aspect-ratio: 1; object-fit: cover; border-radius: var(--nt-radius-sm); }
	.text { display: grid; min-inline-size: 0; }
	.text :is(strong, small) { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.text small, .empty { color: var(--nt-fg-muted); }
	.empty { padding: var(--nt-space-4) var(--nt-space-2); text-align: center; }
</style>
