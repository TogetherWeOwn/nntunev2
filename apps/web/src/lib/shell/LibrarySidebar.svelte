<script lang="ts">
	import { onMount } from 'svelte';
	import { afterNavigate } from '$app/navigation';
	import Icon from '../design/Icon.svelte';
	import { browserStorage, LIBRARY_FAVORITES_KEY, LIBRARY_SAVED_KEY } from '../library/cache.js';
	import { loadFavorites } from '../library/favorites.js';
	import { saved, type SavedKind } from '../library/saved.svelte.js';
	import Artwork from '../player/Artwork.svelte';
	import {
		arrangeSaved,
		FILTER_LABELS,
		likedSubtitle,
		readLibraryPrefs,
		savedHref,
		savedSubtitle,
		SORT_LABELS,
		writeLibraryPrefs,
		type LibraryPrefs,
		type LibrarySort
	} from './library-sidebar.js';

	let prefs = $state<LibraryPrefs>(readLibraryPrefs(null));
	let filter = $state<SavedKind | null>(null);
	let menu = $state<'create' | 'sort' | null>(null);
	let likedCount = $state(0);
	const compact = $derived(prefs.view === 'compact');
	const rows = $derived(arrangeSaved(saved.items, filter, prefs.sort));
	const showLiked = $derived(!filter || filter === 'playlist');

	// The account context appears after sign-in and on the first Library visit.
	function refresh() {
		saved.reload();
		likedCount = loadFavorites(browserStorage('session'), browserStorage('local')).length;
	}

	function setPrefs(next: LibraryPrefs) {
		prefs = next;
		writeLibraryPrefs(browserStorage('local'), next);
	}

	function pickSort(sort: LibrarySort) {
		setPrefs({ ...prefs, sort });
		menu = null;
	}

	afterNavigate(refresh);
	onMount(() => {
		prefs = readLibraryPrefs(browserStorage('local'));
		const onStorage = (event: StorageEvent) => {
			if (event.key?.startsWith(LIBRARY_SAVED_KEY) || event.key?.startsWith(LIBRARY_FAVORITES_KEY)) refresh();
		};
		window.addEventListener('storage', onStorage);
		return () => window.removeEventListener('storage', onStorage);
	});
</script>

<svelte:window
	onclick={(event) => { if (menu && !(event.target as Element).closest('.menu-root')) menu = null; }}
	onkeydown={(event) => {
		if (event.key !== 'Escape' || !menu) return;
		const trigger = document.querySelector<HTMLElement>('.menu-root button[aria-expanded="true"]');
		menu = null;
		trigger?.focus();
	}}
/>

<div class="lib" role="group" aria-label="Saved library" data-testid="library-sidebar">
	<div class="head">
		<a class="title" href="/library" aria-label="Your Library overview">
			<Icon name="library" size={22} /><span>Your Library</span>
		</a>
		<div class="menu-root">
			<button type="button" class="round" aria-label="Create" aria-haspopup="menu" aria-expanded={menu === 'create'}
				title="Create" onclick={() => (menu = menu === 'create' ? null : 'create')}>
				<Icon name="plus" size={18} />
			</button>
			{#if menu === 'create'}
				<div class="menu" role="menu" aria-label="Create">
					<button type="button" role="menuitem" disabled title="Playlists are coming soon">New playlist (soon)</button>
				</div>
			{/if}
		</div>
	</div>

	<div class="chips" role="group" aria-label="Filter library">
		{#if filter}
			<button type="button" class="chip clear" aria-label="Clear filter" onclick={() => (filter = null)}>
				<Icon name="x" size={14} />
			</button>
		{/if}
		{#each Object.entries(FILTER_LABELS) as [kind, label] (kind)}
			{#if !filter || filter === kind}
				<button type="button" class="chip" aria-label="Filter {label.toLowerCase()}" aria-pressed={filter === kind} onclick={() => (filter = kind as SavedKind)}>
					{label}
				</button>
			{/if}
		{/each}
	</div>

	<div class="tools">
		<div class="menu-root">
			<button type="button" class="tool" aria-haspopup="menu" aria-expanded={menu === 'sort'}
				onclick={() => (menu = menu === 'sort' ? null : 'sort')}>
				<span class="sr">Sort by</span>{SORT_LABELS[prefs.sort]}<Icon name="chevron-down" size={14} />
			</button>
			{#if menu === 'sort'}
				<div class="menu" role="menu" aria-label="Sort by">
					{#each Object.entries(SORT_LABELS) as [sort, label] (sort)}
						<button type="button" role="menuitemradio" aria-checked={prefs.sort === sort} onclick={() => pickSort(sort as LibrarySort)}>
							{label}{#if prefs.sort === sort}<Icon name="check" size={14} />{/if}
						</button>
					{/each}
				</div>
			{/if}
		</div>
		<button type="button" class="tool icon" aria-label="Compact list" aria-pressed={compact} title="Compact list"
			onclick={() => setPrefs({ ...prefs, view: compact ? 'list' : 'compact' })}>
			<Icon name="lyrics" size={16} />
		</button>
	</div>

	<ul class="rows" class:compact>
		{#if showLiked}
			<li>
				<a class="row" href="/library/liked" title="Liked Songs, {likedSubtitle(likedCount)}" aria-label="Liked Songs, {likedSubtitle(likedCount)}">
					<span class="art liked"><Icon name="heart-filled" size={compact ? 16 : 22} /></span>
					<span class="text"><span class="name">Liked Songs</span><span class="sub">{likedSubtitle(likedCount)}</span></span>
				</a>
			</li>
		{/if}
		{#each rows as item (`${item.kind}:${item.id}`)}
			<li>
				<a class="row" href={savedHref(item)} title="{item.title}, {savedSubtitle(item)}" aria-label="{item.title}, {savedSubtitle(item)}">
					<span class="art" class:round={item.kind === 'artist'}><Artwork src={item.artPath} alt="" /></span>
					<span class="text"><span class="name">{item.title}</span><span class="sub">{savedSubtitle(item)}</span></span>
				</a>
			</li>
		{/each}
	</ul>

	{#if saved.items.length === 0}
		<div class="empty">
			<h3>Save your first album</h3>
			<p>Albums and artists you save show up here.</p>
			<a class="pill" href="/search">Find music</a>
		</div>
	{:else if rows.length === 0}
		<p class="none">Nothing saved here yet.</p>
	{/if}
</div>

<style>
	.lib { display: flex; flex-direction: column; flex: 1 1 0; min-block-size: 0; gap: var(--nt-space-px-8); }
	.head, .tools { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-8); padding-inline: var(--nt-space-px-8); }
	.title { display: flex; align-items: center; gap: var(--nt-space-px-12); min-block-size: var(--nt-control-sm); color: var(--nt-fg-muted); font-size: var(--nt-text-base); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.title:hover { color: var(--nt-fg); }
	.menu-root { position: relative; }
	.round { display: grid; place-items: center; inline-size: var(--nt-control-sm); block-size: var(--nt-control-sm); padding: 0; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; }
	.round:hover, .round[aria-expanded='true'] { background: var(--nt-shell-hover); color: var(--nt-fg); }
	.menu { position: absolute; z-index: var(--nt-z-rail); inset-block-start: 100%; inset-inline-start: 0; display: grid; min-inline-size: 11rem; padding: var(--nt-space-px-4); border-radius: var(--nt-space-px-8); background: var(--nt-shell-elevated); box-shadow: var(--nt-shadow-overlay); }
	.menu button { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-8); padding: var(--nt-space-px-8) var(--nt-space-px-12); border: 0; border-radius: var(--nt-space-px-4); background: none; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); text-align: start; cursor: pointer; }
	.menu button:hover:not(:disabled) { background: var(--nt-shell-hover); }
	.menu button:disabled { color: var(--nt-fg-subtle); cursor: default; }

	.chips { display: flex; gap: var(--nt-space-px-8); padding-inline: var(--nt-space-px-8); overflow-x: auto; scrollbar-width: none; }
	.chip { flex: none; min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-12); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-shell-elevated); color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.chip:hover { background: var(--nt-shell-hover); }
	.chip[aria-pressed='true'] { background: var(--nt-fg); color: var(--nt-bg); }
	.chip.clear { display: grid; place-items: center; padding: 0; inline-size: var(--nt-control-sm); }

	.tool { display: flex; align-items: center; gap: var(--nt-space-px-4); min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-8); border: 0; border-radius: var(--nt-radius-pill); background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.tool:hover, .tool[aria-pressed='true'] { color: var(--nt-fg); }
	.tool.icon { padding: 0; inline-size: var(--nt-control-sm); justify-content: center; }
	.tool.icon[aria-pressed='true'] { background: var(--nt-shell-elevated); }
	.sr { position: absolute; clip-path: inset(50%); }

	.rows { flex: 0 1 auto; min-block-size: 0; margin: 0; padding: 0; overflow-y: auto; list-style: none; overscroll-behavior: contain; }
	.row { display: flex; align-items: center; gap: var(--nt-space-px-12); min-block-size: 4rem; padding: var(--nt-space-px-8); border-radius: 6px; color: inherit; text-decoration: none; }
	.row:hover { background: var(--nt-shell-hover); }
	.art { flex: none; display: grid; place-items: center; inline-size: 3rem; block-size: 3rem; overflow: hidden; border-radius: var(--nt-space-px-4); background: var(--nt-shell-elevated); }
	.art.round { border-radius: 50%; }
	.art :global(img) { inline-size: 100%; block-size: 100%; object-fit: cover; }
	.art.liked { background: linear-gradient(135deg, #5b3df5, var(--nt-accent)); color: #fff; }
	.text { display: grid; min-inline-size: 0; }
	.name, .sub { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.name { color: var(--nt-fg); font-size: var(--nt-text-base); }
	.sub { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }

	.compact .row { min-block-size: 2.5rem; padding-block: var(--nt-space-px-4); }
	.compact .art { inline-size: 2rem; block-size: 2rem; }
	.compact .text { display: flex; align-items: baseline; gap: var(--nt-space-px-8); }
	.compact .sub { flex-shrink: 8; min-inline-size: 0; font-size: var(--nt-text-xs); }

	.empty { display: grid; justify-items: start; gap: var(--nt-space-px-8); margin: var(--nt-space-px-8); padding: var(--nt-space-px-16) var(--nt-space-px-20); border-radius: var(--nt-radius-pane); background: var(--nt-shell-elevated); }
	.empty h3 { margin: 0; font-size: var(--nt-text-base); }
	.empty p, .none { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.none { padding-inline: var(--nt-space-px-8); }
	.pill { margin-block-start: var(--nt-space-px-8); padding: var(--nt-space-px-8) var(--nt-space-px-16); border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.pill:hover { transform: scale(1.04); }

	@media (width <= 63.9375rem) {
		.title, .chips, .tools, .empty, .none, .text, .compact .text { display: none; }
		.head { justify-content: center; padding: 0; }
		.row, .compact .row { justify-content: center; padding: var(--nt-space-px-8) 0; min-block-size: 4rem; }
		.compact .art { inline-size: 3rem; block-size: 3rem; }
	}
	@media (prefers-reduced-motion: reduce) { .pill:hover { transform: none; } }
</style>
