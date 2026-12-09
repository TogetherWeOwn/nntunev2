<script lang="ts">
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '../api/client.js';
	import { artistImagePath, readTrack } from '../catalogue/client.js';
	import Icon from '../design/Icon.svelte';
	import ContextMenu from '../interactions/ContextMenu.svelte';
	import { menuAt, type MenuRequest } from '../interactions/context-menu.js';
	import { addToPlaylistAction } from '../library/playlist-menu.js';
	import { recordingIds } from '../library/playlist-rows.js';
	import { displayArtist, displayTitle } from '../library/order.js';
	import { hiddenMenuActions, isQueueTrackBlocked } from '../settings/hidden.svelte.js';
	import { shellQueue } from '../shell/queue-panel.svelte.js';
	import { openCredits } from '../catalogue/openCredits.js';
	import Artwork from './Artwork.svelte';
	import CurrentTrackFavorite from './CurrentTrackFavorite.svelte';
	import { getAppPlayer } from './appPlayerContext.js';
	import { nextTrack, type QueueState } from './queue.js';

	const player = getAppPlayer();
	const { queue } = player;
	const titleId = $props.id();
	let root = $state<HTMLElement>();
	let menu = $state.raw<MenuRequest | null>(null);
	const track = $derived(player.selection.track);
	const trackId = $derived(track?.id);
	const queuedArtist = $derived(track?.artistMbid);
	const artist = $derived(track ? displayArtist(track) : null);
	// Shows what Next will play, so a hidden song is not previewed.
	const nextQueued = (state: QueueState) => { const after = nextTrack(state, isQueueTrackBlocked); return after === state ? undefined : after.tracks[after.currentIndex]; };
	const next = $derived(nextQueued($queue));

	// Library and restored queue rows carry no artist identity; the catalogue has it.
	let found = $state.raw<{ trackId: string; artistMbid: string | null }>();
	$effect(() => {
		const id = trackId;
		if (!id || queuedArtist) return;
		const request = new AbortController();
		readTrack(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }), id, request.signal).then(
			(row) => { if (!request.signal.aborted) found = { trackId: id, artistMbid: row?.artist_mbid ?? null }; },
			() => {}
		);
		return () => request.abort();
	});
	const artistMbid = $derived(queuedArtist ?? (found?.trackId === trackId ? found?.artistMbid : null));

	const songs = $derived(recordingIds([track ?? undefined]));
	const hideActions = $derived(track ? hiddenMenuActions({ recordingMbid: track.recordingMbid ?? track.id, title: displayTitle(track), artist: track.artistName ?? artist, artistMbid }) : []);

	function dismiss(toggle: string): void {
		shellQueue.nowPlaying = false;
		document.getElementById(toggle)?.focus();
	}

	function openQueue(): void {
		shellQueue.open = true;
		dismiss('nt-player-queue');
	}
</script>

<svelte:window onkeydown={(event) => {
	if (event.key === 'Escape' && !event.defaultPrevented && event.target instanceof Node && root?.contains(event.target)) dismiss('nt-player-now');
}} />

{#if track}
	<section class="now" aria-labelledby={titleId} bind:this={root}>
		<header>
			<h2 id={titleId}>Now playing</h2>
			<button type="button" class="close" aria-label="Close now playing view" title="Close now playing view"
				onclick={() => dismiss('nt-player-now')}><Icon name="x" size={18} /></button>
		</header>
		<span class="cover" aria-hidden="true"><Artwork src={track.artworkUrl} eager /></span>
		<div class="identity">
			<div class="text">
				<strong>{displayTitle(track)}</strong>
				{#if artist && artistMbid}<a href="/artist/{artistMbid}">{artist}</a>
				{:else if artist}<span>{artist}</span>{/if}
			</div>
			<span class="tools">
				{#if songs.length}
					<button type="button" class="close" aria-label="More options" aria-haspopup="menu"
						onclick={(event) => (menu = menuAt(event.currentTarget, 'More options', [addToPlaylistAction(songs), { label: 'Show credits', run: () => void openCredits(songs[0]!) }]))}><Icon name="more-horizontal" size={18} /></button>
				{/if}
				<CurrentTrackFavorite currentFavorite={player.currentFavorite} snapshot={$queue} compact />
			</span>
		</div>
		{#if hideActions.length}
			<div class="hide">{#each hideActions as action (action.label)}<button type="button" class="open" onclick={action.run}>{action.label}</button>{/each}</div>
		{/if}
		{#if artist && artistMbid}
			<section class="card" aria-label="About the artist">
				<h3>About the artist</h3>
				<span class="portrait" aria-hidden="true"><Artwork src={artistImagePath(artistMbid, 500)} /></span>
				<a href="/artist/{artistMbid}">{artist}</a>
			</section>
		{/if}
		<section class="card" aria-label="Next in queue">
			<div class="card-head">
				<h3>Next in queue</h3>
				<button type="button" class="open" onclick={openQueue}>Open queue</button>
			</div>
			{#if next}
				<div class="next">
					<span aria-hidden="true"><Artwork src={next.artworkUrl} /></span>
					<div class="text">
						<strong>{displayTitle(next)}</strong>
						{#if displayArtist(next)}<span>{displayArtist(next)}</span>{/if}
					</div>
				</div>
			{:else}
				<p>Nothing queued next.</p>
			{/if}
		</section>
	</section>
{/if}
{#if menu}<ContextMenu request={menu} onclose={() => (menu = null)} />{/if}

<style>
	.now { display: grid; gap: var(--nt-space-3); line-height: var(--nt-leading-sm); overflow-wrap: anywhere; }
	header, .identity, .card-head { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-2); }
	h2, h3 { margin: 0; font-size: var(--nt-text-base); }
	button { border: 0; background: none; color: var(--nt-fg-muted); font: inherit; cursor: pointer; }
	button:hover { color: var(--nt-fg); }
	.close { display: inline-grid; place-items: center; min-inline-size: 2.25rem; min-block-size: 2.25rem; border-radius: 50%; }
	.close:hover { background: var(--nt-shell-hover); }
	.cover :global(img), .portrait :global(img) { display: block; inline-size: 100%; aspect-ratio: 1; object-fit: cover; background: var(--nt-shell-elevated); }
	.cover { inline-size: min(100%, 26dvh); margin-inline: auto; }
	.cover :global(img) { border-radius: var(--nt-radius-sm); box-shadow: 0 8px 24px rgb(0 0 0 / 0.5); }
	.tools { display: flex; flex: none; align-items: center; }
	.text { display: grid; min-inline-size: 0; }
	.identity strong { font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-display); }
	.text :is(a, span) { color: var(--nt-fg-muted); text-decoration: none; }
	.card a { color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.text a:hover, .card a:hover { color: var(--nt-fg); text-decoration: underline; }
	.card { display: grid; gap: var(--nt-space-2); padding: var(--nt-space-3); border-radius: var(--nt-radius-pane); background: var(--nt-shell-elevated); }
	.portrait :global(img) { aspect-ratio: 2 / 1; border-radius: var(--nt-radius-sm); }
	.open { padding: var(--nt-space-1) 0; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); }
	.hide { display: flex; flex-wrap: wrap; gap: var(--nt-space-1) var(--nt-space-3); }
	.next { display: grid; grid-template-columns: 3rem minmax(0, 1fr); align-items: center; gap: var(--nt-space-2); }
	.next :global(img) { display: block; inline-size: 100%; aspect-ratio: 1; object-fit: cover; border-radius: var(--nt-radius-sm); }
	.card p { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
</style>
