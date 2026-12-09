<script lang="ts">
	import { onMount } from 'svelte';
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import Icon from '../design/Icon.svelte';
	import CreatePlaylistDialog, { openCreatePlaylist } from '../library/CreatePlaylistDialog.svelte';
	import { browserStorage, LIBRARY_SAVED_KEY } from '../library/cache.js';
	import { likedCount } from '../library/liked-count.svelte.js';
	import { readOpened, recordOpened, type Opened } from '../library/opened.js';
	import { saved, type SavedKind } from '../library/saved.svelte.js';
	import Artwork from '../player/Artwork.svelte';
	import { matchesBoundary } from './public-routes.js';
	import {
		arrangeSaved,
		FILTER_LABELS,
		likedSubtitle,
		readLibraryPrefs,
		savedHref,
		savedSubtitle,
		SORT_LABELS,
		VIEW_LABELS,
		writeLibraryPrefs,
		type LibraryPrefs,
		type LibrarySort,
		type LibraryView
	} from './library-sidebar.js';

	let prefs = $state<LibraryPrefs>(readLibraryPrefs(null));
	let filter = $state<SavedKind | null>(null);
	let menu = $state<'create' | 'sort' | 'view' | null>(null);
	let query = $state('');
	let searching = $state(false);
	let opened = $state<Opened>({});
	let input = $state<HTMLInputElement>();
	const compact = $derived(prefs.view === 'compact');
	const grid = $derived(prefs.view === 'grid');
	const rows = $derived(arrangeSaved(saved.items, filter, prefs.sort, opened, query));
	const showLiked = $derived((!filter || filter === 'playlist') && (!query.trim() || 'liked songs'.includes(query.trim().toLowerCase())));

	// The account context appears after sign-in and on the first Library visit.
	function refresh(external = false) {
		if (external) saved.reload();
		else saved.sync();
		opened = readOpened();
	}

	// Opening a saved item is what Recents sorts by.
	function noteVisit(pathname: string) {
		const [, kind, id] = pathname.match(/^\/(album|artist|playlist)\/([^/]+)/) ?? [];
		if (kind && id && saved.has(kind as SavedKind, decodeURIComponent(id))) opened = recordOpened(kind as SavedKind, decodeURIComponent(id));
	}

	function openSearch() {
		searching = true;
		queueMicrotask(() => input?.focus());
	}

	function setPrefs(next: LibraryPrefs) {
		prefs = next;
		writeLibraryPrefs(browserStorage('local'), next);
	}

	function pickSort(sort: LibrarySort) {
		setPrefs({ ...prefs, sort });
		menu = null;
	}

	function pickView(view: LibraryView) {
		setPrefs({ ...prefs, view });
		menu = null;
	}

	afterNavigate(({ to }) => {
		refresh();
		if (to) noteVisit(to.url.pathname);
	});
	onMount(() => {
		prefs = readLibraryPrefs(browserStorage('local'));
		const onStorage = (event: StorageEvent) => {
			if (event.key?.startsWith(LIBRARY_SAVED_KEY)) refresh(true);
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

<CreatePlaylistDialog />
<div class="lib" role="group" aria-label="Saved library" data-testid="library-sidebar">
	<div class="head">
		<a class="title" href="/library" aria-label="Your Library overview" aria-current={matchesBoundary(page.url.pathname, '/library') ? 'page' : undefined}>
			<Icon name="library" size={22} /><span>Your Library</span>
		</a>
		<div class="menu-root">
			<button type="button" class="round" aria-label="Create" aria-haspopup="menu" aria-expanded={menu === 'create'}
				title="Create" onclick={() => (menu = menu === 'create' ? null : 'create')}>
				<Icon name="plus" size={18} />
			</button>
			{#if menu === 'create'}
				<div class="menu" role="menu" aria-label="Create">
					<button type="button" role="menuitem" onclick={() => { menu = null; openCreatePlaylist(); }}>New playlist</button>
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
		{#if searching || query}
			<label class="find">
				<Icon name="search" size={14} />
				<input bind:this={input} bind:value={query} type="search" placeholder="Search in Your Library" aria-label="Search in Your Library"
					onblur={() => { if (!query) searching = false; }}
					onkeydown={(event) => { if (event.key === 'Escape') { query = ''; searching = false; } }} />
			</label>
		{:else}
			<button type="button" class="tool icon" aria-label="Search in Your Library" title="Search in Your Library" onclick={openSearch}>
				<Icon name="search" size={16} />
			</button>
		{/if}
		<div class="menu-root">
			<button type="button" class="tool" aria-haspopup="menu" aria-expanded={menu === 'sort'}
				onclick={() => (menu = menu === 'sort' ? null : 'sort')}>
				<span class="sr">Sort by</span>{SORT_LABELS[prefs.sort]}<Icon name="chevron-down" size={14} />
			</button>
			{#if menu === 'sort'}
				<div class="menu end" role="menu" aria-label="Sort by">
					{#each Object.entries(SORT_LABELS) as [sort, label] (sort)}
						<button type="button" role="menuitemradio" aria-checked={prefs.sort === sort} onclick={() => pickSort(sort as LibrarySort)}>
							{label}{#if prefs.sort === sort}<Icon name="check" size={14} />{/if}
						</button>
					{/each}
				</div>
			{/if}
		</div>
		<div class="menu-root">
			<button type="button" class="tool" aria-haspopup="menu" aria-expanded={menu === 'view'}
				onclick={() => (menu = menu === 'view' ? null : 'view')}>
				<span class="sr">View as</span>{VIEW_LABELS[prefs.view]}<Icon name="chevron-down" size={14} />
			</button>
			{#if menu === 'view'}
				<div class="menu end" role="menu" aria-label="View as">
					{#each Object.entries(VIEW_LABELS) as [view, label] (view)}
						<button type="button" role="menuitemradio" aria-checked={prefs.view === view} onclick={() => pickView(view as LibraryView)}>
							{label}{#if prefs.view === view}<Icon name="check" size={14} />{/if}
						</button>
					{/each}
				</div>
			{/if}
		</div>
	</div>

	<ul class="rows" class:compact class:grid>
		{#if showLiked}
			<li>
				<a class="row" href="/library/liked" title="Liked Songs, {likedSubtitle(likedCount.count)}">
					<span class="art liked" aria-hidden="true"><Icon name="heart-filled" size={compact ? 16 : 22} /></span>
					<span class="text"><span class="name">Liked Songs</span><span class="sub">{likedSubtitle(likedCount.count)}</span></span>
				</a>
			</li>
		{/if}
		{#each rows as item (`${item.kind}:${item.id}`)}
			<li>
				<a class="row" class:pinned={item.pinnedAt} href={savedHref(item)} title="{item.title}, {savedSubtitle(item)}">
					<span class="art" class:round={item.kind === 'artist'} aria-hidden="true"><Artwork src={item.artPath} alt="" /></span>
					<span class="text"><span class="name">{item.title}</span><span class="sub">{savedSubtitle(item)}</span></span>
				</a>
				<button type="button" class="pin" class:on={item.pinnedAt} aria-pressed={!!item.pinnedAt} title={item.pinnedAt ? 'Unpin' : 'Pin to top'}
					aria-label={item.pinnedAt ? `Unpin ${item.title}` : `Pin ${item.title} to top`} onclick={() => saved.pin(item.kind, item.id, !item.pinnedAt)}>
					<Icon name="pin" size={16} />
				</button>
			</li>
		{/each}
	</ul>

	{#if saved.items.length === 0}
		<div class="empty">
			<h3>Save your first album</h3>
			<p>Albums and artists you save show up here.</p>
			<a class="pill" href="/search">Find music</a>
		</div>
	{:else if rows.length === 0 && !showLiked}
		<p class="none">{query ? 'No matches in Your Library.' : 'Nothing saved here yet.'}</p>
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
	.menu.end { inset-inline-start: auto; inset-inline-end: 0; }
	.menu button { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-8); padding: var(--nt-space-px-8) var(--nt-space-px-12); border: 0; border-radius: var(--nt-space-px-4); background: none; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); text-align: start; cursor: pointer; }
	.menu button:hover:not(:disabled) { background: var(--nt-shell-hover); }
	.menu button:disabled { color: var(--nt-fg-subtle); cursor: default; }

	.chips { display: flex; gap: var(--nt-space-px-8); padding-inline: var(--nt-space-px-8); overflow-x: auto; scrollbar-width: none; }
	.chip { flex: none; min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-12); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-shell-elevated); color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.chip:hover { background: var(--nt-shell-hover); }
	.chip[aria-pressed='true'] { background: var(--nt-fg); color: var(--nt-bg); }
	.chip.clear { display: grid; place-items: center; padding: 0; inline-size: var(--nt-control-sm); }

	.tool { display: flex; align-items: center; gap: var(--nt-space-px-4); min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-8); border: 0; border-radius: var(--nt-radius-pill); background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.tool:hover { color: var(--nt-fg); }
	.tool.icon { padding: 0; inline-size: var(--nt-control-sm); justify-content: center; }
	.sr { position: absolute; clip-path: inset(50%); }
	.tools { position: relative; justify-content: flex-start; }
	/* Anchored to the row: a menu anchored to its own button can leave the screen. */
	.tools .menu-root { position: static; }
	.tools .menu.end { inset-inline-end: var(--nt-space-px-8); }
	.tools > .tool.icon { margin-inline-end: auto; }
	.find { display: flex; flex: 1; align-items: center; gap: var(--nt-space-px-8); min-inline-size: 0; padding-inline: var(--nt-space-px-8); border-radius: var(--nt-radius-sm); background: var(--nt-shell-elevated); color: var(--nt-fg-muted); }
	.find input { flex: 1; min-inline-size: 0; min-block-size: var(--nt-control-sm); padding: 0; border: 0; background: none; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); outline: none; }
	.find:focus-within { outline: 2px solid var(--nt-focus-ring); }

	.rows { flex: 0 1 auto; min-block-size: 0; margin: 0; padding: 0; overflow-y: auto; list-style: none; overscroll-behavior: contain; }
	.row { display: flex; align-items: center; gap: var(--nt-space-px-12); min-block-size: 4rem; padding: var(--nt-space-px-8); border-radius: 6px; color: inherit; text-decoration: none; }
	.row:hover { background: var(--nt-shell-hover); }
	.rows li { position: relative; }
	.row.pinned { padding-inline-end: 2.5rem; }
	.pin { position: absolute; inset-block-start: 50%; inset-inline-end: var(--nt-space-px-8); display: grid; place-items: center; inline-size: var(--nt-control-sm); block-size: var(--nt-control-sm); padding: 0; border: 0; border-radius: 50%; background: var(--nt-shell-hover); color: var(--nt-fg-muted); cursor: pointer; opacity: 0; transform: translateY(-50%); }
	.pin.on { background: none; color: var(--nt-accent); opacity: 1; }
	li:hover .pin, .pin:focus-visible { opacity: 1; }
	.pin:hover { color: var(--nt-fg); }
	@media (hover: none) { .pin { opacity: 1; } }
	.art { flex: none; display: grid; place-items: center; inline-size: 3rem; block-size: 3rem; overflow: hidden; border-radius: var(--nt-space-px-4); background: var(--nt-shell-elevated); }
	.art.round { border-radius: 50%; }
	.art :global(img) { inline-size: 100%; block-size: 100%; object-fit: cover; }
	.art.liked { background: linear-gradient(135deg, #5b3df5, var(--nt-accent)); color: #fff; }
	.text { display: grid; min-inline-size: 0; }
	.name, .sub { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.name { color: var(--nt-fg); font-size: var(--nt-text-base); }
	.sub { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }

	.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(4rem, 1fr)); gap: var(--nt-space-px-4); }
	.grid .row { justify-content: center; min-block-size: 0; padding: var(--nt-space-px-4); }
	.grid .text { display: none; }
	.grid .art { inline-size: 100%; block-size: auto; aspect-ratio: 1; }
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
		.title, .chips, .tools, .empty, .none, .text, .compact .text, .pin { display: none; }
		.head { justify-content: center; padding: 0; }
		.row, .compact .row { justify-content: center; padding: var(--nt-space-px-8) 0; min-block-size: 4rem; }
		.compact .art { inline-size: 3rem; block-size: 3rem; }
	}
	@media (prefers-reduced-motion: reduce) { .pill:hover { transform: none; } }
</style>
