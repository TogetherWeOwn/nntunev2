<script lang="ts">
	import '#lib/design/signed-in.css';
	import { SvelteSet } from 'svelte/reactivity';
	import Icon from '#lib/design/Icon.svelte';
	import ContextMenu from '#lib/interactions/ContextMenu.svelte';
	import { contextMenu, menuAt, type MenuAction, type MenuRequest } from '#lib/interactions/context-menu.js';
	import Artwork from '#lib/player/Artwork.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { likedCount } from '#lib/library/liked-count.svelte.js';
	import { memberPlaylists } from '#lib/library/member-playlists.svelte.js';
	import { createFolder, createPlaylistAndOpen, folderActions, playlistActions } from '#lib/library/playlist-menu.js';
	import { saved } from '#lib/library/saved.svelte.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';
	import { FILTER_LABELS, groupLibrary, playlistItem, type LibraryItem, type LibraryKind } from '#lib/shell/library-sidebar.js';
	import { onMount } from 'svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { listener } from '#lib/listener/index.svelte.js';
	import { untrack } from 'svelte';
	import type { PageProps } from './$types';

	let { data }: PageProps = $props();

	// The import view loads only when asked for, so it adds no route and nothing to the first load.
	const importing = $derived(page.url.searchParams.has('import'));
	const filters: { id: LibraryKind | 'all'; label: string }[] = [{ id: 'all', label: 'All' }, ...Object.entries(FILTER_LABELS).map(([id, label]) => ({ id: id as LibraryKind, label }))];
	const hrefs: Record<LibraryKind, string> = { album: '/album/', artist: '/artist/', playlist: '/playlist/' };
	const kindLabel: Record<LibraryKind, string> = { album: 'Album', artist: 'Artist', playlist: 'Playlist' };
	const sorts = { recent: { label: 'Recently saved', by: 'added' }, title: { label: 'Title A to Z', by: 'alphabetical' } } as const;

	type Filter = LibraryKind | 'all';
	type Layout = 'grid' | 'list';

	const filterKey = 'nntune.library.saved.filter';
	const layoutKey = 'nntune.library.saved.layout';
	const parseFilter = (value: string | null) => filters.find(({ id }) => id === value)?.id;
	const parseLayout = (value: string | null) => value === 'grid' || value === 'list' ? value : undefined;

	let preferredFilter = $state<Filter>('all');
	let preferredLayout = $state<Layout>('grid');
	const selectionUrl = $derived(page.shallow?.url ?? page.url);
	const urlView = $derived(selectionUrl.searchParams.get('view'));
	const urlFilter = $derived(parseFilter(selectionUrl.searchParams.get('filter')) ??
		(urlView?.endsWith('s') ? parseFilter(urlView.slice(0, -1)) : undefined));
	const urlLayout = $derived(parseLayout(urlView));
	const filter = $derived(urlFilter ?? preferredFilter);
	const layout = $derived(urlLayout ?? preferredLayout);

	onMount(() => {
		try {
			preferredFilter = parseFilter(localStorage.getItem(filterKey)) ?? 'all';
			preferredLayout = parseLayout(localStorage.getItem(layoutKey)) ?? 'grid';
		} catch {}
	});

	function selectFilter(next: Filter) {
		preferredFilter = next;
		try { localStorage.setItem(filterKey, next); } catch {}
		if (urlFilter === undefined) return;
		const url = new URL(selectionUrl.href);
		url.searchParams.set('filter', next);
		void goto(url, { shallow: true, replace: true, state: page.state });
	}

	function selectLayout(next: Layout) {
		preferredLayout = next;
		try { localStorage.setItem(layoutKey, next); } catch {}
		if (urlLayout === undefined) return;
		const url = new URL(selectionUrl.href);
		url.searchParams.set('view', next);
		void goto(url, { shallow: true, replace: true, state: page.state });
	}

	let sort = $state<keyof typeof sorts>('recent');
	let menu = $state.raw<MenuRequest | null>(null);
	const openFolders = new SvelteSet<string>();

	$effect(() => {
		void listener.revision;
		untrack(() => {
			saved.acquire();
			void likedCount.refresh();
		});
	});

	$effect(() => {
		if (memberPlaylists.state.kind === 'idle') untrack(() => void memberPlaylists.load());
	});

	const playlistState = $derived(memberPlaylists.state);

	const likedSongs = $derived({ key: 'liked', kind: null, id: '', pin: undefined, pinned: false, title: 'Liked Songs', lines: [likedCount.count === undefined ? 'Playlist' : `Playlist · ${likedCount.count} ${likedCount.count === 1 ? 'song' : 'songs'}`], art: null, href: '/library/liked', round: false });
	const entry = (item: LibraryItem) => ({
		key: `${item.kind}:${item.id}`,
		kind: item.kind,
		id: item.id,
		pin: item.kind === 'playlist' ? undefined : { kind: item.kind, id: item.id },
		pinned: !!item.pinnedAt,
		title: item.title,
		lines: [item.kind === 'album' ? `Album · ${item.subtitle}` : item.kind === 'playlist' ? `Playlist · ${item.subtitle}` : kindLabel[item.kind]],
		art: item.artPath,
		href: hrefs[item.kind] + encodeURIComponent(item.id),
		round: item.kind === 'artist'
	});
	const loaded = $derived(playlistState.kind === 'loaded' ? playlistState : { playlists: [], folders: [] });
	const library = $derived<LibraryItem[]>([...saved.items, ...loaded.playlists.map(playlistItem)]);
	const groups = $derived(groupLibrary(loaded.folders, library, filter === 'all' ? null : filter, sorts[sort].by));
	const showLiked = $derived(filter === 'all' || filter === 'playlist');
	const rootEntries = $derived([...(showLiked ? [likedSongs] : []), ...groups.items.map(entry)]);

	const show = (invoker: HTMLElement, label: string, actions: MenuAction[], point?: { x: number; y: number }) => {
		const owner = untrack(() => listener.current);
		if (owner && !owner.ensureCurrent()) return;
		menu = { ...menuAt(invoker, label, actions), owner, ...point };
	};
	const openCreateMenu = (invoker: HTMLElement) => {
		const current = untrack(() => listener.current);
		const owner = current && !current.isCurrent() ? (current.ensureCurrent(), null) : current;
		menu = {
			...menuAt(invoker, 'Create', [
				{ label: 'Create a new playlist', run: () => void createPlaylistAndOpen(undefined, owner) },
				{ label: 'Create a playlist folder', run: () => void createFolder(owner) },
				{ label: 'Import a playlist', run: () => void goto('/library?import') }
			]),
			owner
		};
	};
	const actionsOf = (kind: LibraryKind | null, id: string) => {
		const playlist = kind === 'playlist' ? memberPlaylists.get(id) : undefined;
		return playlist && playlistActions(playlist);
	};
</script>

<svelte:head><title>{data.unresolvedAlbum ? 'Album' : importing ? 'Import a playlist' : 'Your Library'} — NNTune</title></svelte:head>

{#if importing}
	{#await import('#lib/library/ImportPlaylist.svelte') then { default: ImportPlaylist }}<ImportPlaylist />{/await}
{:else}
<main class="nt-workbench-page nt-signed-page library" id="main-content">
	{#if data.unresolvedAlbum}
		<h1 class="nt-workbench-title">We couldn’t find that album</h1>
		<p>This older link only contains the album title. <a href="/search">Find the album in Search</a>.</p>
	{:else}
		{@render savedLibrary()}
	{/if}
</main>
{#if menu}<ContextMenu request={menu} onclose={() => (menu = null)} />{/if}
{/if}

{#snippet savedLibrary()}
	<div class="top">
		<h1 class="nt-workbench-title">Your Library</h1>
		<button type="button" class="create" aria-haspopup="menu" onclick={(event) => openCreateMenu(event.currentTarget)}><Icon name="plus" size={18} /> Create</button>
	</div>

	<div class="controls">
		<div class="chips" role="group" aria-label="Show">
			{#each filters as { id, label }}
				<button type="button" aria-pressed={filter === id} onclick={() => selectFilter(id)}>{label}</button>
			{/each}
		</div>
		<label>Sort by
			<select bind:value={sort}>
				{#each Object.entries(sorts) as [id, { label }]}<option value={id}>{label}</option>{/each}
			</select>
		</label>
		<div class="chips" role="group" aria-label="Layout">
			{#each ['grid', 'list'] as const as mode}
				<button type="button" aria-pressed={layout === mode} onclick={() => selectLayout(mode)}>{mode === 'grid' ? 'Grid' : 'List'}</button>
			{/each}
		</div>
	</div>

	{#snippet entryRow(entry: (typeof rootEntries)[number])}
		{@const actions = actionsOf(entry.kind, entry.id)}
		{@const pin = entry.pin}
		<li use:contextMenu={actions && ((invoker, point) => show(invoker, `Actions for ${entry.title}`, actions, point))}>
			{#if entry.key === 'liked'}
				{#if layout === 'grid'}
					<div class="liked-card">
						<span class="heart-tile"><Icon name="heart-filled" size={48} /></span>
						<a href={entry.href}>{entry.title}</a><span class="line">{entry.lines[0]}</span>
					</div>
				{:else}
					<span class="thumb heart-tile"><Icon name="heart-filled" size={24} /></span>
					<a href={entry.href}>{entry.title}</a>
					<span>{entry.lines[0]}</span>
				{/if}
			{:else if layout === 'grid'}
				<MediaCard title={entry.title} lines={entry.lines} art={entry.art} href={entry.href} round={entry.round}
					pin={entry.pin} />
			{:else}
				<Artwork src={entry.art} alt="" class={entry.round ? 'thumb round' : 'thumb'} />
				<a href={entry.href}>{entry.title}</a>
				<span>{entry.lines[0]}</span>
				{#if pin}
					<button type="button" class="pin" class:on={entry.pinned} aria-pressed={entry.pinned} aria-label={`${entry.pinned ? 'Unpin' : 'Pin'} ${entry.title}${entry.pinned ? '' : ' to top'}`}
						onclick={() => saved.pin(pin.kind, pin.id, !entry.pinned)}><Icon name="pin" size={16} /></button>
				{/if}
			{/if}
		</li>
	{/snippet}

	{#each groups.folders as { folder, items: inside } (folder.id)}
		<section class="folder" aria-label={folder.name}>
			<header>
				<button type="button" class="toggle" aria-expanded={openFolders.has(folder.id)}
					onclick={() => (openFolders.has(folder.id) ? openFolders.delete(folder.id) : openFolders.add(folder.id))}>
					<Icon name={openFolders.has(folder.id) ? 'chevron-down' : 'chevron-right'} size={18} />
					<Icon name="folder" size={22} /><strong>{folder.name}</strong>
					<span>{inside.length} {inside.length === 1 ? 'playlist' : 'playlists'}</span>
				</button>
				<button type="button" class="more" aria-haspopup="menu" aria-label={`More options for ${folder.name}`}
					onclick={(event) => show(event.currentTarget, `Actions for ${folder.name}`, folderActions(folder))}><Icon name="more-horizontal" size={20} /></button>
			</header>
			{#if openFolders.has(folder.id)}
				<ul class={layout}>{#each inside.map(entry) as row (row.key)}{@render entryRow(row)}{/each}</ul>
			{/if}
		</section>
	{/each}

	<ul class={layout}>
		{#each rootEntries as row (row.key)}{@render entryRow(row)}{/each}
	</ul>

	{#if memberPlaylists.paywall}
		{@const { headline, detail, ctaLabel, ctaHref } = memberPlaylists.paywall}
		<EmptyState icon="library" title={headline} hint={detail} action={ctaHref ? { label: ctaLabel ?? 'See plans', href: ctaHref } : undefined} />
	{:else if playlistState.kind === 'idle' || playlistState.kind === 'loading'}
		<p class="state" role="status">Loading your playlists…</p>
	{:else if playlistState.kind === 'failed'}
		{#if playlistState.reason === 'auth'}
			<div class="state"><p>Sign in to see your playlists. <a href="/login">Sign in</a></p></div>
		{:else}
			<div class="state" role="alert">
				<p>Your playlists didn’t load.</p>
				{#if playlistState.reference}<p><ErrorReference reference={playlistState.reference} /></p>{/if}
				<button type="button" class="retry" onclick={() => void memberPlaylists.load()}>Try again</button>
			</div>
		{/if}
	{:else if !groups.items.length && !groups.folders.length}
		<EmptyState icon="library" title="Save something to start your library" hint="Albums, artists and playlists you save show up here." action={{ label: 'Find music', href: '/search' }} />
	{/if}
{/snippet}

<style>
	.library { display: grid; gap: var(--nt-space-px-24); align-content: start; }
	.library > :global(*) { margin-block: 0; }
	.top { display: flex; align-items: center; justify-content: space-between; gap: var(--nt-space-px-16); }
	.create { display: flex; align-items: center; gap: var(--nt-space-px-8); min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	.folder header { display: flex; align-items: center; gap: var(--nt-space-px-8); }
	.folder .toggle { display: flex; flex: 1; align-items: center; justify-content: flex-start; gap: var(--nt-space-px-12); min-block-size: var(--nt-control); padding: 0 var(--nt-space-px-8); border: 0; border-radius: var(--nt-radius-pane); background: none; color: var(--nt-fg); font: inherit; text-align: start; cursor: pointer; }
	.folder .toggle:hover, .folder .more:hover { background: var(--nt-surface-hover); }
	.folder .toggle span { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.folder .more { display: grid; place-items: center; inline-size: var(--nt-control-sm); block-size: var(--nt-control-sm); padding: 0; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; }
	.controls { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-16); }
	.controls label { display: flex; align-items: center; gap: var(--nt-space-px-8); margin-inline-start: auto; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.chips { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.chips button { min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.chips button:hover { background: var(--nt-surface-tint-hover); }
	.chips button[aria-pressed='true'] { background: var(--nt-fg); color: var(--nt-bg); }
	ul { margin: 0; padding: 0; list-style: none; }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(9.5rem, 1fr)); gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
	.grid :global(.card) { grid-template-columns: minmax(0, 1fr); inline-size: auto; }
	.grid :global(.card .image) { display: block; }
	.grid :global(.line) { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.list li { position: relative; display: grid; grid-template-columns: 3rem 1fr; column-gap: var(--nt-space-px-12); align-items: center; padding: var(--nt-space-px-8); border-radius: var(--nt-radius-pane); }
	.list li:hover, .list li:focus-within { background: var(--nt-surface-hover); }
	.list li :global(.thumb) { grid-row: span 2; inline-size: 3rem; block-size: 3rem; border-radius: var(--nt-radius-pane); object-fit: cover; }
	.list li :global(.round) { border-radius: 50%; }
	.list a { overflow: hidden; color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; text-overflow: ellipsis; white-space: nowrap; }
	.list a::after { content: ''; position: absolute; inset: 0; }
	.list span { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.list .pin { position: absolute; z-index: 1; inset-block-start: 50%; inset-inline-end: var(--nt-space-px-8); display: grid; place-items: center; inline-size: var(--nt-control-sm); block-size: var(--nt-control-sm); padding: 0; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; opacity: 0; transform: translateY(-50%); }
	.list .pin.on { color: var(--nt-accent); opacity: 1; }
	.list li:hover .pin, .list li:focus-within .pin { opacity: 1; }
	@media (hover: none) { .list .pin { opacity: 1; } }
	.heart-tile { display: grid; place-items: center; background: linear-gradient(135deg, #5b3df5, var(--nt-accent)); color: #fff; }
	.liked-card { position: relative; display: grid; align-content: start; gap: var(--nt-space-px-4); padding: var(--nt-space-px-12); border-radius: var(--nt-radius-pane); }
	.liked-card:hover, .liked-card:focus-within { background: var(--nt-surface-hover); }
	.liked-card a { color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.liked-card a::after { content: ''; position: absolute; inset: 0; }
	.liked-card .heart-tile { margin-block-end: var(--nt-space-px-8); aspect-ratio: 1; border-radius: var(--nt-radius-pane); box-shadow: 0 8px 24px rgb(0 0 0 / 0.35); }
	.liked-card .line { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.state { display: grid; justify-items: start; gap: var(--nt-space-px-8); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.state p { margin: 0; }
	.retry { min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
</style>
