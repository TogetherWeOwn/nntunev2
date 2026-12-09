<script lang="ts">
	/**
	 * The row under a collection header: round accent Play/Pause, shuffle, save, ⋯, and on the right
	 * a search-in-list icon that opens an inline filter and the sort / View as menu.
	 *
	 * onplay / onpause  Play starts the collection; while `playing` the same button pauses it
	 * canPlay           false dims Play and shuffle when nothing in the collection can play
	 * lead              replaces the Play button, e.g. a Request pill for a collection nobody can play
	 * onshuffle         shuffle button, hidden when omitted
	 * saved / onsave    heart or add-to-library button, hidden when `onsave` is omitted; `saveLabel` names it
	 * menu              the ⋯ menu's entries, hidden when empty
	 * query, sort, view bindable state of the filter and the sort menu; `sorts` lists the offered
	 *                   sorts (see `sortChoices`), and omitting it hides the filter and the menu
	 */
	import type { Snippet } from 'svelte';
	import Icon from '../design/Icon.svelte';
	import ContextMenu from '../interactions/ContextMenu.svelte';
	import { menuAt, type MenuAction, type MenuRequest } from '../interactions/context-menu.js';
	import { SORTS, type SortId } from './track-table.js';

	let {
		playing = false, canPlay = true, playLabel = 'Play', lead, onplay, onpause, onshuffle,
		saved = false, onsave, saveLabel = 'Save to Your Library', menu = [],
		query = $bindable(''), sort = $bindable<SortId>('custom'), view = $bindable<'list' | 'compact'>('list'), sorts
	}: {
		playing?: boolean; canPlay?: boolean; playLabel?: string; lead?: Snippet; onplay: () => void; onpause?: () => void; onshuffle?: () => void;
		saved?: boolean; onsave?: () => void; saveLabel?: string; menu?: MenuAction[];
		query?: string; sort?: SortId; view?: 'list' | 'compact'; sorts?: readonly SortId[];
	} = $props();

	let searching = $state(false);
	let sortOpen = $state(false);
	let moreMenu = $state.raw<MenuRequest | null>(null);
	let input = $state<HTMLInputElement>();

	function openSearch() {
		searching = true;
		queueMicrotask(() => input?.focus());
	}

	function closeSearch() {
		if (!query) searching = false;
	}
</script>

<svelte:window
	onclick={(event) => { if (sortOpen && !(event.target as Element).closest('.sort-root')) sortOpen = false; }}
	onkeydown={(event) => { if (event.key === 'Escape') sortOpen = false; }}
/>

<div class="actions">
	{#if lead}
		<div class="lead">{@render lead()}</div>
	{:else}
		<button type="button" class="play" disabled={!canPlay} aria-label={playing ? 'Pause' : playLabel}
			onclick={() => (playing ? onpause?.() : onplay())}>
			<Icon name={playing ? 'pause' : 'play'} size={24} />
		</button>
	{/if}
	{#if onshuffle}
		<button type="button" class="round" aria-label="Shuffle" disabled={!canPlay} onclick={onshuffle}><Icon name="shuffle" size={22} /></button>
	{/if}
	{#if onsave}
		<button type="button" class="round" class:on={saved} aria-label={saveLabel} aria-pressed={saved} onclick={onsave}>
			<Icon name={saved ? 'heart-filled' : 'heart'} size={22} />
		</button>
	{/if}
	{#if menu.length}
		<button type="button" class="round" aria-label="More options" aria-haspopup="menu"
			onclick={(event) => (moreMenu = menuAt(event.currentTarget, 'More options', menu))}>
			<Icon name="more-horizontal" size={22} />
		</button>
	{/if}

	{#if sorts}
		<div class="tools">
			{#if searching || query}
				<label class="find">
					<Icon name="search" size={16} />
					<input bind:this={input} bind:value={query} type="search" placeholder="Search in list" aria-label="Search in list"
						onblur={closeSearch} onkeydown={(event) => { if (event.key === 'Escape') { query = ''; searching = false; } }} />
				</label>
			{:else}
				<button type="button" class="round" aria-label="Search in list" onclick={openSearch}><Icon name="search" size={20} /></button>
			{/if}
			<div class="sort-root">
				<button type="button" class="sort" aria-haspopup="menu" aria-expanded={sortOpen} onclick={() => (sortOpen = !sortOpen)}>
					{view === 'compact' ? 'Compact' : SORTS[sort].label}<Icon name="chevron-down" size={14} />
				</button>
				{#if sortOpen}
					<div class="popover" role="menu" aria-label="Sort and view">
						<p class="heading">Sort by</p>
						{#each sorts as id (id)}
							<button type="button" role="menuitemradio" aria-checked={sort === id} onclick={() => { sort = id; sortOpen = false; }}>
								{SORTS[id].label}{#if sort === id}<Icon name="check" size={14} />{/if}
							</button>
						{/each}
						<p class="heading">View as</p>
						{#each [['list', 'List'], ['compact', 'Compact']] as const as [id, text] (id)}
							<button type="button" role="menuitemradio" aria-checked={view === id} onclick={() => { view = id; sortOpen = false; }}>
								{text}{#if view === id}<Icon name="check" size={14} />{/if}
							</button>
						{/each}
					</div>
				{/if}
			</div>
		</div>
	{/if}
</div>
{#if moreMenu}<ContextMenu request={moreMenu} onclose={() => (moreMenu = null)} />{/if}

<style>
	.actions { display: flex; align-items: center; gap: var(--nt-space-px-16); min-block-size: 3.5rem; }
	.actions button:is(.play, .round, .sort) { min-block-size: 0; padding: 0; border: 0; background: none; color: var(--nt-fg-muted); font: inherit; cursor: pointer; white-space: nowrap; }
	.actions button:is(.round, .sort):hover:not(:disabled) { color: var(--nt-fg); }
	.actions button.play { display: grid; place-items: center; flex: none; inline-size: var(--nt-control-lg); block-size: var(--nt-control-lg); border-radius: 50%; background: var(--nt-accent); color: var(--nt-accent-fg); }
	.actions button.play:hover:not(:disabled) { color: var(--nt-accent-fg); transform: scale(1.04); }
	.actions button:disabled { opacity: 0.5; cursor: default; }
	.actions button.round { display: grid; place-items: center; inline-size: var(--nt-control); block-size: var(--nt-control); border-radius: 50%; }
	.actions button.round.on { color: var(--nt-accent); }
	.lead :global(:is(button.ask, .state)) { min-block-size: var(--nt-control-lg); padding-inline: var(--nt-space-px-24); border-radius: var(--nt-radius-pill); font-size: var(--nt-text-base); }
	.lead :global(button.ask) { border: 0; background: var(--nt-accent); color: var(--nt-accent-fg); }
	.lead :global(.state) { display: inline-flex; align-items: center; border: 1px solid var(--nt-fg-muted); }
	.lead :global(.label) { position: static; inline-size: auto; block-size: auto; clip-path: none; }
	.tools { display: flex; align-items: center; gap: var(--nt-space-px-8); margin-inline-start: auto; }
	.find { display: flex; align-items: center; gap: var(--nt-space-px-8); padding-inline: var(--nt-space-px-12); border-radius: var(--nt-radius-sm); background: var(--nt-surface-tint-hover); color: var(--nt-fg-muted); }
	.find input { inline-size: min(14rem, 40vw); min-block-size: 2rem; padding: 0; border: 0; background: none; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); outline: none; }
	.find:focus-within { outline: 2px solid var(--nt-focus-ring); }
	.sort-root { position: relative; }
	.actions button.sort { display: flex; align-items: center; gap: var(--nt-space-px-4); padding-inline: var(--nt-space-px-8); min-block-size: var(--nt-control-sm); font-size: var(--nt-text-sm); }
	.popover { position: absolute; z-index: var(--nt-z-popover); inset-block-start: 100%; inset-inline-end: 0; display: grid; min-inline-size: 12rem; padding: var(--nt-space-px-4); border-radius: var(--nt-radius-pane); background: var(--nt-shell-elevated); box-shadow: var(--nt-shadow-overlay); }
	.heading { margin: 0; padding: var(--nt-space-px-8) var(--nt-space-px-12) var(--nt-space-px-4); color: var(--nt-fg-muted); font-size: var(--nt-text-xs); }
	.actions .popover button { min-block-size: 0; border: 0; background: none; font: inherit; cursor: pointer; display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-8); padding: var(--nt-space-px-8) var(--nt-space-px-12); border-radius: var(--nt-radius-sm); color: var(--nt-fg); font-size: var(--nt-text-sm); text-align: start; }
	.actions .popover button[aria-checked='true'] { color: var(--nt-accent); }
	.actions .popover button:hover { background: var(--nt-shell-hover); }
	@media (width <= 40rem) { .actions { gap: var(--nt-space-px-4); } .tools { gap: var(--nt-space-px-4); } }
	@media (prefers-reduced-motion: reduce) { .actions button.play:hover:not(:disabled) { transform: none; } }
</style>
