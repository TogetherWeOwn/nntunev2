<script lang="ts">
	import Icon from '../design/Icon.svelte';
	import ContextMenu from '../interactions/ContextMenu.svelte';
	import { contextMenu, menuAt, type MenuRequest } from '../interactions/context-menu.js';
	import { addToPlaylistAction } from '../library/playlist-menu.js';
	import { rowSelection, savedSongs } from '../library/playlist-rows.js';
	import { formatTrackDuration } from '../trackRequests.js';
	import type { CatalogueTrack } from './client.js';
	import { playId } from './play.js';
	import RequestButton from './RequestButton.svelte';

	let { tracks, playingId = null, onplay, label }: {
		tracks: readonly CatalogueTrack[]; playingId?: string | null; onplay: (index: number) => void; label: string;
	} = $props();
	let menu = $state.raw<MenuRequest | null>(null);

	function openMenu(track: CatalogueTrack, invoker: HTMLElement, point?: { x: number; y: number }) {
		if (!track.available) return;
		const anchor = invoker.matches('li') ? invoker.querySelector<HTMLElement>('.more') ?? invoker : invoker;
		menu = { ...menuAt(anchor, `Actions for ${track.title}`, [addToPlaylistAction(savedSongs([track]))]), ...point };
	}
</script>

<ol class="tracks" aria-label={label}>
	{#each tracks as track, index (track.mbid)}
		{@const playing = track.available && playId(track) === playingId}
		{@const number = index + 1}
		{@const song = rowSelection(track)}
		<li class="row" class:playing aria-current={playing ? 'true' : undefined} use:contextMenu={(invoker, point) => openMenu(track, invoker, point)}>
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
				{#if !track.available}<RequestButton kind="recording" mbid={track.mbid} release={song.releaseMbid} place={song.place} title={track.title} />
				{:else}<button type="button" class="more" aria-haspopup="menu" aria-label={`More options for ${track.title}`} onclick={(event) => openMenu(track, event.currentTarget)}><Icon name="more-horizontal" size={18} /></button>{/if}
			</span>
			<span class="duration">{formatTrackDuration(track.duration_ms)}</span>
		</li>
	{/each}
</ol>
{#if menu}<ContextMenu request={menu} onclose={() => (menu = null)} />{/if}

<style>
	.tracks { display: grid; margin: 0; padding: 0; list-style: none; }
	.row { display: grid; grid-template-columns: 2.5rem 1fr auto 3.5rem; align-items: center; gap: var(--nt-space-px-12); min-block-size: 3.5rem; padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-md); transition: background var(--nt-dur-fade) ease-out; }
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
	.row button.more { display: grid; place-items: center; inline-size: 2rem; block-size: 2rem; padding: 0; border: 0; border-radius: 50%; background: transparent; color: var(--nt-fg-muted); cursor: pointer; opacity: 0; }
	.row:hover .more, .row:focus-within .more, .more:focus-visible { opacity: 1; }
	.row button.more:hover { color: var(--nt-fg); }
	@media (pointer: coarse) { .row button.more { opacity: 1; } }
	.artist { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); line-height: var(--nt-leading-sm); }
	.duration { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-variant-numeric: tabular-nums; text-align: end; }
	@media (max-width: 30rem) { .row { grid-template-columns: 2rem 1fr auto 2.75rem; gap: var(--nt-space-px-8); padding-inline: var(--nt-space-px-8); } }
	@media (prefers-reduced-motion: reduce) { .bars i { animation: none; } }
</style>
