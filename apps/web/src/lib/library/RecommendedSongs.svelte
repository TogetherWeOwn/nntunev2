<script lang="ts">
	/** The “Recommended” block under a playlist: songs that fit it, each with an Add that moves it into the playlist. */
	import Icon from '../design/Icon.svelte';
	import type { CatalogueTrack } from '../catalogue/client.js';
	import Artwork from '../player/Artwork.svelte';
	import { formatTrackDuration } from '../trackRequests.js';

	let { tracks, onadd, onrefresh, onplay, refreshing = false }: {
		tracks: readonly CatalogueTrack[]; onadd: (track: CatalogueTrack) => void; onrefresh: () => void;
		onplay: (track: CatalogueTrack) => void; refreshing?: boolean;
	} = $props();
</script>

{#if tracks.length}
	<section class="recommended" aria-labelledby="recommended-title">
		<header>
			<div>
				<h2 id="recommended-title">Recommended</h2>
				<p>Based on what’s in this playlist</p>
			</div>
			<button type="button" class="refresh" aria-label="Refresh recommended songs" disabled={refreshing} onclick={onrefresh}>
				<Icon name="refresh-cw" size={18} /><span>Refresh</span>
			</button>
		</header>
		<ol aria-label="Recommended songs">
			{#each tracks as track (track.mbid)}
				<li>
					<button type="button" class="art" aria-label={`Play ${track.title}`} disabled={!track.available} onclick={() => onplay(track)}>
						<Artwork src={track.art_url} sizes="2.5rem" alt="" /><span class="glyph"><Icon name="play" size={16} /></span>
					</button>
					<span class="text">
						<span class="title">{track.title}</span>
						{#if track.artist}<span class="artist">{track.artist}</span>{/if}
					</span>
					<span class="album">{track.release ?? ''}</span>
					<span class="time">{formatTrackDuration(track.duration_ms)}</span>
					<button type="button" class="add" aria-label={`Add ${track.title} to this playlist`} onclick={() => onadd(track)}>Add</button>
				</li>
			{/each}
		</ol>
	</section>
{/if}

<style>
	.recommended { display: grid; gap: var(--nt-space-px-8); margin-block-start: var(--nt-space-px-32); container-type: inline-size; }
	header { display: flex; flex-wrap: wrap; align-items: end; justify-content: space-between; gap: var(--nt-space-px-16); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); line-height: var(--nt-leading-base); }
	header p { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.refresh { display: flex; flex-shrink: 0; white-space: nowrap; align-items: center; gap: var(--nt-space-px-8); min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-12); border: 0; border-radius: var(--nt-radius-pill); background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.refresh:hover:not(:disabled) { color: var(--nt-fg); }
	.refresh:disabled { opacity: 0.5; cursor: default; }
	ol { display: grid; margin: 0; padding: 0; list-style: none; }
	li { display: grid; grid-template-columns: 2.5rem minmax(0, 1fr) auto auto; align-items: center; gap: var(--nt-space-px-12); min-block-size: 3.5rem; padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-sm); }
	li:hover, li:focus-within { background: var(--nt-shell-hover); }
	.art { position: relative; display: grid; inline-size: 2.5rem; block-size: 2.5rem; min-block-size: 0; padding: 0; overflow: hidden; border: 0; border-radius: var(--nt-radius-sm); background: none; cursor: pointer; }
	.art :global(img) { inline-size: 100%; block-size: 100%; object-fit: cover; }
	.art:disabled { cursor: default; opacity: 0.55; }
	.glyph { position: absolute; inset: 0; display: none; place-items: center; background: rgb(0 0 0 / 0.55); color: #fff; }
	li:hover .art:not(:disabled) .glyph, .art:focus-visible .glyph { display: grid; }
	.text { display: grid; min-inline-size: 0; }
	.title, .artist, .album { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.artist, .album, .time { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.album { display: none; max-inline-size: 16rem; }
	.time { font-variant-numeric: tabular-nums; }
	.add { min-block-size: 2rem; padding: 0 var(--nt-space-px-16); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); background: none; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	.add:hover { border-color: var(--nt-fg); transform: scale(1.04); }
	@container (min-width: 40rem) { li { grid-template-columns: 2.5rem minmax(0, 1fr) minmax(0, 16rem) auto auto; } .album { display: block; } }
	@container (max-width: 30rem) { .time { display: none; } li { grid-template-columns: 2.5rem minmax(0, 1fr) auto; padding-inline: var(--nt-space-px-8); } }
	@media (prefers-reduced-motion: reduce) { .add:hover { transform: none; } }
</style>
