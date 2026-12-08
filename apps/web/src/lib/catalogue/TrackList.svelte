<script lang="ts">
	import Icon from '../design/Icon.svelte';
	import { formatTrackDuration } from '../trackRequests.js';
	import type { CatalogueTrack } from './client.js';
	import { playId } from './play.js';
	import RequestButton from './RequestButton.svelte';

	let { tracks, playingId = null, onplay, label, album = false, onremove }: {
		tracks: readonly CatalogueTrack[]; playingId?: string | null; onplay: (index: number) => void; label: string;
		/** Album table: a sticky column header, subheaders for discs and for other editions' songs, and rows numbered by track number. */
		album?: boolean;
		/** Playlist rows: the action cell holds Remove instead of Request, and tracks that cannot play are dimmed. */
		onremove?: (track: CatalogueTrack) => void;
	} = $props();
	const multiDisc = $derived(album && new Set(tracks.filter((track) => !track.other_edition).map((track) => track.medium_no)).size > 1);
</script>

{#if album}
	<div class="head" aria-hidden="true"><span class="index">#</span><span>Title</span><span></span><span class="duration"><Icon name="clock" size={16} /></span></div>
{/if}
<ol class="tracks" aria-label={label}>
	{#each tracks as track, index (track.mbid)}
		{@const playing = track.available && playId(track) === playingId}
		{@const number = (album && !track.other_edition && track.track_no) || index + 1}
		{#if album && track.other_edition}
			{#if !tracks[index - 1]?.other_edition}<li class="disc"><Icon name="disc-3" size={16} />From other editions</li>{/if}
		{:else if multiDisc && track.medium_no !== tracks[index - 1]?.medium_no}
			<li class="disc"><Icon name="disc-3" size={16} />Disc {track.medium_no ?? 1}</li>
		{/if}
		<li class="row" class:playing class:dim={onremove && !track.available} aria-current={playing ? 'true' : undefined}>
			<span class="index">
				{#if track.available}
					<button type="button" class="start" aria-label={`${number}. Play ${track.title}`} onclick={() => onplay(index)}>
						{#if playing}<span class="bars" aria-hidden="true"><i></i><i></i><i></i></span>{:else}<span class="number">{number}</span>{/if}
						<span class="glyph"><Icon name="play" size={16} /></span>
					</button>
				{:else}
					<span class="number">{number}</span>
				{/if}
			</span>
			<span class="text">
				<span class="title">{track.title}{#if playing}<span class="nt-visually-hidden">, now playing</span>{/if}</span>
				{#if track.artist}<span class="artist">{track.artist}</span>{/if}
			</span>
			<span class="action">
				{#if onremove}
					<button type="button" class="remove" aria-label={`Remove ${track.title} from playlist`} onclick={() => onremove(track)}><Icon name="x" size={16} /></button>
				{:else if !track.available}<RequestButton kind="recording" mbid={track.mbid} title={track.title} />{/if}
			</span>
			<span class="duration">{formatTrackDuration(track.duration_ms)}</span>
		</li>
	{/each}
</ol>

<style>
	.tracks { display: grid; margin: 0; padding: 0; list-style: none; }
	.row { display: grid; grid-template-columns: 2.5rem 1fr auto 3.5rem; align-items: center; gap: var(--nt-space-px-12); min-block-size: 3.5rem; padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-md); transition: background var(--nt-dur-fade) ease-out; }
	.head, .disc { display: grid; padding-inline: var(--nt-space-px-16); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.head { position: sticky; inset-block-start: 0; z-index: 1; grid-template-columns: 2.5rem 1fr auto 3.5rem; gap: var(--nt-space-px-12); align-items: center; min-block-size: 2.25rem; margin-block-end: var(--nt-space-px-8); border-block-end: 1px solid var(--nt-surface-tint-hover); background: color-mix(in srgb, var(--nt-bg) 55%, transparent); backdrop-filter: blur(12px); }
	.head .index { font-size: inherit; }
	.head .duration { display: grid; justify-items: end; }
	.disc { grid-auto-flow: column; justify-content: start; align-items: center; gap: var(--nt-space-px-8); min-block-size: 2.5rem; font-weight: var(--nt-weight-strong); }
	.row:hover, .row:focus-within { background: var(--nt-surface-tint); }
	.index { display: grid; place-items: center; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; }
	.row button.start { display: grid; place-items: center; inline-size: 100%; min-block-size: 2rem; padding: 0; border: 0; border-radius: var(--nt-radius-sm); background: transparent; color: inherit; cursor: pointer; }
	.start > * { grid-area: 1 / 1; }
	.glyph { display: none; color: var(--nt-fg); }
	.row:hover .glyph, .start:focus-visible .glyph { display: grid; }
	.row:hover .number, .row:hover .bars, .start:focus-visible .number, .start:focus-visible .bars { visibility: hidden; }
	.bars { display: flex; align-items: end; gap: 2px; block-size: 14px; }
	.bars i { inline-size: 3px; block-size: 100%; background: var(--nt-accent); animation: bar 900ms ease-in-out infinite alternate; }
	.bars i:nth-child(2) { animation-delay: -300ms; }
	.bars i:nth-child(3) { animation-delay: -600ms; }
	@keyframes bar { from { block-size: 30%; } to { block-size: 100%; } }
	.text { display: grid; min-inline-size: 0; }
	.title, .artist { min-block-size: 1lh; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.title { font-size: var(--nt-text-base); line-height: var(--nt-leading-base); }
	.playing .title { color: var(--nt-accent); }
	.dim :is(.index, .text) { opacity: 0.5; }
	.row button.remove { display: grid; place-items: center; inline-size: 2rem; block-size: 2rem; padding: 0; border: 0; border-radius: 50%; background: transparent; color: var(--nt-fg-muted); cursor: pointer; }
	.row button.remove:hover { background: var(--nt-surface-tint-hover); color: var(--nt-fg); }
	.artist { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); line-height: var(--nt-leading-sm); }
	.duration { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; text-align: end; }
	@media (max-width: 30rem) { .head, .row { grid-template-columns: 2rem 1fr auto 2.75rem; gap: var(--nt-space-px-8); padding-inline: var(--nt-space-px-8); } }
	@media (prefers-reduced-motion: reduce) { .bars i { animation: none; } }
</style>
