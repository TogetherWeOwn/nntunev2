<script lang="ts">
	import { mount, onMount, unmount, untrack } from 'svelte';
	import { afterNavigate, goto } from '$app/navigation';
	import { page } from '$app/state';
	import { listener, type ListenerOwner } from '../listener/index.svelte.js';
	import Icon from '../design/Icon.svelte';
	import ContextMenu from '../interactions/ContextMenu.svelte';
	import { contextMenu, menuAt, type MenuAction, type MenuRequest } from '../interactions/context-menu.js';
	import { browserStorage, LIBRARY_SAVED_KEY } from '../library/cache.js';
	import { likedCount } from '../library/liked-count.svelte.js';
	import { memberPlaylists } from '../library/member-playlists.svelte.js';
	import { readOpened, recordOpened, type Opened } from '../library/opened.js';
	import { playlistDialogs } from '../library/playlist-dialogs.svelte.js';
	import { createFolder, createPlaylistAndOpen, folderActions, playlistActions } from '../library/playlist-menu.js';
	import { saved, type SavedKind } from '../library/saved.svelte.js';
	import Artwork from '../player/Artwork.svelte';
	import { matchesBoundary } from './public-routes.js';
	import { pushToast } from './toasts.js';
	import {
		FILTER_LABELS,
		groupLibrary,
		likedSubtitle,
		playlistItem,
		readLibraryPrefs,
		savedHref,
		savedSubtitle,
		SORT_LABELS,
		VIEW_LABELS,
		writeLibraryPrefs,
		type LibraryItem,
		type LibraryKind,
		type LibraryPrefs,
		type LibrarySort,
		type LibraryView
	} from './library-sidebar.js';

	let prefs = $state<LibraryPrefs>(readLibraryPrefs(null));
	let filter = $state<LibraryKind | null>(null);
	let menu = $state<'create' | 'sort' | 'view' | null>(null);
	let createMenuOwner: ListenerOwner | null = null;
	let rowMenu = $state.raw<MenuRequest | null>(null);
	let openFolders = $state.raw<readonly string[]>([]);
	let query = $state('');
	let searching = $state(false);
	let opened = $state<Opened>({});
	let input = $state<HTMLInputElement>();
	const compact = $derived(prefs.view === 'compact');
	const grid = $derived(prefs.view === 'grid');
	const playlistState = $derived(memberPlaylists.state);
	const loaded = $derived(playlistState.kind === 'loaded' ? playlistState : { playlists: [], folders: [] });
	const library = $derived<LibraryItem[]>([...saved.items, ...loaded.playlists.map(playlistItem)]);
	const groups = $derived(groupLibrary(loaded.folders, library, filter, prefs.sort, opened, query));
	const showLiked = $derived((!filter || filter === 'playlist') && (!query.trim() || 'liked songs'.includes(query.trim().toLowerCase())));

	$effect(() => {
		if (memberPlaylists.state.kind === 'idle') untrack(() => void memberPlaylists.load());
	});

	/** Not `latest()`, because importing that here puts `/login` over its first-load limit. */
	let turn = 0;
	function refresh(external = false) {
		const mine = ++turn;
		if (external) saved.reload();
		else saved.sync();
		opened = readOpened();
		if (memberPlaylists.state.kind !== 'failed') {
			void memberPlaylists.load().then(() => { if (mine === turn) opened = readOpened(); });
		}
	}

	function noteVisit(pathname: string) {
		const [, kind, id] = pathname.match(/^\/(album|artist|playlist)\/([^/]+)/) ?? [];
		if (!kind || !id) return;
		const known = kind === 'playlist' ? !!memberPlaylists.get(decodeURIComponent(id)) : saved.has(kind as SavedKind, decodeURIComponent(id));
		if (known) opened = recordOpened(kind, decodeURIComponent(id));
	}

	function openRowMenu(invoker: HTMLElement, label: string, actions: MenuAction[], point?: { x: number; y: number }) {
		const owner = untrack(() => listener.current);
		if (owner && !owner.ensureCurrent()) return;
		rowMenu = { ...menuAt(invoker, label, actions), owner, ...point };
	}

	function itemActions(item: LibraryItem) {
		const playlist = item.kind === 'playlist' ? memberPlaylists.get(item.id) : undefined;
		return playlist ? playlistActions(playlist) : undefined;
	}

	function openSearch() {
		searching = true;
		queueMicrotask(() => input?.focus());
	}

	function setPrefs(next: LibraryPrefs) {
		prefs = next;
		writeLibraryPrefs(browserStorage('local'), next);
	}

	function closeMenu() {
		menu = null;
		createMenuOwner = null;
	}

	function toggleCreateMenu() {
		if (menu === 'create') {
			closeMenu();
			return;
		}
		const current = untrack(() => listener.current);
		if (current && !current.isCurrent()) {
			current.ensureCurrent();
			createMenuOwner = null;
		} else {
			createMenuOwner = current;
		}
		menu = 'create';
	}

	function pickSort(sort: LibrarySort) {
		setPrefs({ ...prefs, sort });
		closeMenu();
	}

	function pickView(view: LibraryView) {
		setPrefs({ ...prefs, view });
		closeMenu();
	}

	$effect(() => listener.onSwitch((reason, told) => {
		if (told?.isCurrent()) return;
		if (reason !== 'expired') {
			resetDialogs();
			closeMenu();
			rowMenu = null;
			query = '';
			searching = false;
			openFolders = [];
		}
	}));

	$effect(() => {
		if (!listener.current) return;
		untrack(() => refresh());
	});

	afterNavigate(({ from, to }) => {
		if (from && from.url.pathname !== to?.url.pathname) resetDialogs();
		refresh();
		if (to) noteVisit(to.url.pathname);
	});
	// The rail is display:none below 800px and a modal inside it never shows, so the dialogs live on the body.
	const asking = $derived(playlistDialogs.request !== null);
	// Browser tests can observe a row action while the dialog module is still loading.
	const fixtureDialogRequest = $derived.by(() => {
		if (import.meta.env.MODE !== 'browser-fixtures') return undefined;
		const request = playlistDialogs.request;
		return request && 'id' in request ? `${request.kind}:${request.id}` : undefined;
	});
	let dismissFailure = () => {};
	let dialogGeneration = 0;
	function resetDialogs() {
		dialogGeneration++;
		playlistDialogs.close();
		dismissFailure();
	}

	$effect(() => {
		if (!asking) return;
		dismissFailure();
		const generation = dialogGeneration;
		let host: ReturnType<typeof mount> | undefined;
		void import('../library/PlaylistDialogs.svelte').then(({ default: PlaylistDialogs }) => {
			if (generation === dialogGeneration) host = mount(PlaylistDialogs, { target: document.body });
		}, () => {
			if (generation !== dialogGeneration) return;
			playlistDialogs.close();
			dismissFailure = pushToast('We couldn’t open that. Try again, or reload the page.');
		});
		return () => {
			dialogGeneration++;
			if (host) void unmount(host);
		};
	});

	onMount(() => {
		prefs = readLibraryPrefs(browserStorage('local'));
		const onStorage = (event: StorageEvent) => {
			if (event.key?.startsWith(LIBRARY_SAVED_KEY)) refresh(true);
		};
		window.addEventListener('storage', onStorage);
		return () => {
			window.removeEventListener('storage', onStorage);
			resetDialogs();
		};
	});
</script>

<svelte:window
	onclick={(event) => { if (menu && !(event.target as Element).closest('.menu-root')) closeMenu(); }}
	onkeydown={(event) => {
		if (event.key !== 'Escape' || !menu) return;
		const trigger = document.querySelector<HTMLElement>('.menu-root button[aria-expanded="true"]');
		closeMenu();
		trigger?.focus();
	}}
/>

<div class="lib" role="group" aria-label="Saved library" data-testid="library-sidebar" data-fixture-dialog-request={fixtureDialogRequest}>
	<div class="head">
		<a class="title" href="/library" aria-label="Your Library overview" aria-current={matchesBoundary(page.url.pathname, '/library') ? 'page' : undefined}>
			<Icon name="library" size={22} /><span>Your Library</span>
		</a>
		<div class="menu-root">
			<button type="button" class="round" aria-label="Create" aria-haspopup="menu" aria-expanded={menu === 'create'}
				title="Create" onclick={toggleCreateMenu}>
				<Icon name="plus" size={18} />
			</button>
			{#if menu === 'create'}
				<div class="menu" role="menu" aria-label="Create">
					<button type="button" role="menuitem" onclick={() => { const origin = createMenuOwner; closeMenu(); void createPlaylistAndOpen(undefined, origin); }}><Icon name="list-music" size={16} /> Create a new playlist</button>
					<button type="button" role="menuitem" onclick={() => { const origin = createMenuOwner; closeMenu(); void createFolder(origin); }}><Icon name="folder" size={16} /> Create a playlist folder</button>
					<button type="button" role="menuitem" onclick={() => { closeMenu(); void goto('/library?import'); }}><Icon name="upload" size={16} /> Import a playlist</button>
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
				<button type="button" class="chip" aria-label="Filter {label.toLowerCase()}" aria-pressed={filter === kind} onclick={() => (filter = kind as LibraryKind)}>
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
		{#each groups.folders as { folder, items: inside } (folder.id)}
			<li use:contextMenu={(invoker, point) => openRowMenu(invoker, `Actions for ${folder.name}`, folderActions(folder), point)}>
				<button type="button" class="row folder" aria-expanded={openFolders.includes(folder.id)} title="{folder.name}, Folder"
					onclick={() => (openFolders = openFolders.includes(folder.id) ? openFolders.filter((id) => id !== folder.id) : [...openFolders, folder.id])}>
					<span class="art" aria-hidden="true"><Icon name="folder" size={compact ? 16 : 22} /></span>
					<span class="text"><span class="name">{folder.name}</span><span class="sub">Folder, {inside.length} {inside.length === 1 ? 'playlist' : 'playlists'}</span></span>
					<span class="chevron" aria-hidden="true"><Icon name={openFolders.includes(folder.id) ? 'chevron-down' : 'chevron-right'} size={14} /></span>
				</button>
				{#if openFolders.includes(folder.id)}
					<ul class="inside">{#each inside as item (`${item.kind}:${item.id}`)}{@render entry(item)}{/each}</ul>
				{/if}
			</li>
		{/each}
		{#each groups.items as item (`${item.kind}:${item.id}`)}{@render entry(item)}{/each}
	</ul>

	{#snippet entry(item: LibraryItem)}
		{@const actions = itemActions(item)}
		<li use:contextMenu={actions && ((invoker, point) => openRowMenu(invoker, `Actions for ${item.title}`, actions, point))}>
			<a class="row" class:pinned={item.pinnedAt} href={savedHref(item)} title="{item.title}, {savedSubtitle(item)}">
				<span class="art" class:round={item.kind === 'artist'} aria-hidden="true">
					{#if item.artPath || item.kind !== 'playlist'}<Artwork src={item.artPath} alt="" />{:else}<Icon name="list-music" size={compact ? 16 : 22} />{/if}
				</span>
				<span class="text"><span class="name">{item.title}</span><span class="sub">{savedSubtitle(item)}</span></span>
				{#if grid && item.kind === 'playlist' && item.pending}<span class="status" aria-hidden="true">{item.pending}</span>{/if}
			</a>
			{#if item.kind !== 'playlist'}
				<button type="button" class="pin" class:on={item.pinnedAt} aria-pressed={!!item.pinnedAt} title={item.pinnedAt ? 'Unpin' : 'Pin to top'}
					aria-label={item.pinnedAt ? `Unpin ${item.title}` : `Pin ${item.title} to top`} onclick={() => saved.pin(item.kind, item.id, !item.pinnedAt)}>
					<Icon name="pin" size={16} />
				</button>
			{/if}
		</li>
	{/snippet}

	{#if memberPlaylists.paywall}
		<p class="none">{memberPlaylists.paywall.headline}</p>
	{:else if playlistState.kind === 'idle' || playlistState.kind === 'loading'}
		<p class="none" role="status">Loading playlists…</p>
	{:else if playlistState.kind === 'failed'}
		<div class="empty">
			<h3>{playlistState.reason === 'auth' ? 'Sign in to see your playlists' : 'Playlists didn’t load'}</h3>
			<p>{playlistState.reason === 'auth' ? 'Your session ended. Sign in again to load your library.' : 'Something went wrong while loading your playlists.'}</p>
			{#if playlistState.reason === 'auth'}
				<a class="pill" href="/login">Log in</a>
			{:else}
				<button type="button" class="pill" onclick={() => void memberPlaylists.load()}>Reload playlists</button>
			{/if}
		</div>
	{:else if !library.length && !playlistState.folders.length}
		<div class="empty">
			<h3>Create your first playlist</h3>
			<p>It’s easy, we’ll help you. Albums and artists you save show up here too.</p>
			<button type="button" class="pill" onclick={() => void createPlaylistAndOpen(undefined, null)}>Create playlist</button>
		</div>
	{:else if !groups.items.length && !groups.folders.length && !showLiked}
		<p class="none">{query ? 'No matches in Your Library.' : 'Nothing saved here yet.'}</p>
	{/if}
</div>
{#if rowMenu}<ContextMenu request={rowMenu} onclose={() => (rowMenu = null)} />{/if}

<style>
	.lib { display: flex; flex-direction: column; flex: 1 1 0; min-block-size: 0; gap: var(--nt-space-px-8); }
	.head, .tools { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-8); padding-inline: var(--nt-space-px-8); }
	.title { display: flex; align-items: center; gap: var(--nt-space-px-12); min-block-size: var(--nt-control-sm); color: var(--nt-fg-muted); font-size: var(--nt-text-base); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.title:hover { color: var(--nt-fg); }
	.menu-root { position: relative; }
	.round { display: grid; place-items: center; inline-size: var(--nt-control-sm); block-size: var(--nt-control-sm); padding: 0; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; }
	.round:hover, .round[aria-expanded='true'] { background: var(--nt-shell-hover); color: var(--nt-fg); }
	.menu { position: absolute; z-index: var(--nt-z-rail); inset-block-start: 100%; inset-inline-start: 0; display: grid; inline-size: max-content; min-inline-size: 11rem; padding: var(--nt-space-px-4); border-radius: var(--nt-space-px-8); background: var(--nt-shell-elevated); box-shadow: var(--nt-shadow-overlay); }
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
	.art :global(svg) { color: var(--nt-fg-muted); }
	.art.liked :global(svg) { color: inherit; }
	.art.liked { background: linear-gradient(135deg, #5b3df5, var(--nt-accent)); color: #fff; }
	.text { display: grid; min-inline-size: 0; }
	.name, .sub { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.name { color: var(--nt-fg); font-size: var(--nt-text-base); }
	.sub { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }

	button.row { inline-size: 100%; border: 0; background: none; font: inherit; text-align: start; cursor: pointer; }
	.chevron { margin-inline-start: auto; color: var(--nt-fg-muted); }
	.inside { margin: 0; padding: 0 0 0 var(--nt-space-px-12); list-style: none; }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(4rem, 1fr)); gap: var(--nt-space-px-4); }
	.grid .row { justify-content: center; min-block-size: 0; padding: var(--nt-space-px-4); }
	.grid .text { display: none; }
	.grid .row:has(.status) { flex-direction: column; gap: var(--nt-space-px-4); }
	.status { color: var(--nt-fg-muted); font-size: var(--nt-text-xs); text-align: center; }
	.grid .art { inline-size: 100%; block-size: auto; aspect-ratio: 1; }
	.compact .row { min-block-size: 2.5rem; padding-block: var(--nt-space-px-4); }
	.compact .art { inline-size: 2rem; block-size: 2rem; }
	.compact .text { display: flex; align-items: baseline; gap: var(--nt-space-px-8); }
	.compact .sub { flex-shrink: 8; min-inline-size: 0; font-size: var(--nt-text-xs); }

	.empty { display: grid; justify-items: start; gap: var(--nt-space-px-8); margin: var(--nt-space-px-8); padding: var(--nt-space-px-16) var(--nt-space-px-20); border-radius: var(--nt-radius-pane); background: var(--nt-shell-elevated); }
	.empty h3 { margin: 0; font-size: var(--nt-text-base); }
	.empty p, .none { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.none { padding-inline: var(--nt-space-px-8); }
	.pill { margin-block-start: var(--nt-space-px-8); border: 0; font: inherit; cursor: pointer; padding: var(--nt-space-px-8) var(--nt-space-px-16); border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.pill:hover { transform: scale(1.04); }

	@media (width <= 63.9375rem) {
		.title, .chips, .tools, .empty, .none, .text, .compact .text, .pin, .chevron { display: none; }
		.inside { padding-inline-start: 0; }
		.head { justify-content: center; padding: 0; }
		.row, .compact .row { justify-content: center; padding: var(--nt-space-px-8) 0; min-block-size: 4rem; }
		.compact .art { inline-size: 3rem; block-size: 3rem; }
	}
	@media (prefers-reduced-motion: reduce) { .pill:hover { transform: none; } }
</style>
