<script lang="ts">
	import '#lib/design/signed-in.css';
	import Icon from '#lib/design/Icon.svelte';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { onDestroy, onMount } from 'svelte';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import { artAt } from '#lib/library/art.js';
	import { artistImagePath, lyricsSearchable, searchCatalogue, searchLyrics, type CatalogueTrack, type SearchResults } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { playTracks } from '#lib/catalogue/play.js';
	import SearchResultsView, { type Tab } from '#lib/catalogue/SearchResults.svelte';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { browserStorage, invalidateLibraryCache } from '#lib/library/cache.js';
	import { loadCollections, type Collection } from '#lib/library/collections.js';
	import { mountLibraryRefresher } from '#lib/library/mount-refresher.js';
	import { loadRecentFinds, recordRecentFind, saveRecentFinds } from '#lib/library/recent-finds.js';
	import { createLibraryRefresher } from '#lib/library/refresh.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';
	import SearchBox from '#lib/search/SearchBox.svelte';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

	const tabs: { id: Tab; label: string; api?: 'track' | 'artist' | 'album' }[] = [
		{ id: 'all', label: 'All' }, { id: 'songs', label: 'Songs', api: 'track' },
		{ id: 'artists', label: 'Artists', api: 'artist' }, { id: 'albums', label: 'Albums', api: 'album' }, { id: 'lyrics', label: 'Lyrics' }
	];
	const QUERY_MIN = 2, QUERY_MAX = 100, DEBOUNCE_MS = 250, LYRICS_PREVIEW = 3, LYRICS_PAGE = 10;

	const player = getAppPlayer();
	const local = browserStorage('local');
	let session = $state.raw<ReturnType<typeof browserStorage>>(null);
	let recents = $state<readonly string[]>([]);
	let requiresSignIn = $state(false);
	let browse = $state.raw<{ albums: Collection[]; artists: Collection[] } | 'error'>();

	const refresher = createLibraryRefresher({
		sessionStorage: () => browserStorage('session'),
		invalidateLibraryCache,
		onStateChange: (state, update) => {
			requiresSignIn = state.requiresSignIn;
			if (update.authBoundary) {
				session = null;
				recents = [];
				browse = undefined;
			}
			void update.runIfCurrent?.(() => {
				session = update.storageScope ?? null;
				recents = loadRecentFinds(session, local);
			});
		}
	});
	onMount(() => mountLibraryRefresher(refresher));

	const applied = $derived(page.url.searchParams.get('q') ?? '');
	const tab = $derived(tabs.find(({ id }) => id === page.url.searchParams.get('type')) ?? tabs[0]);
	const query = $derived(applied.trim().slice(0, QUERY_MAX));
	const tabHref = (id: Tab, q = query) => `/search?${new URLSearchParams({ q, ...(id !== 'all' && { type: id }) })}`;

	const TAGS = ['artist:', 'album:', 'track:', 'year:', 'tag:new'];
	let draft = $state('');
	let committed = '';
	let timer: ReturnType<typeof setTimeout> | undefined;
	$effect(() => {
		if (applied === committed || timer) return;
		draft = committed = applied;
	});
	function commit(push: boolean) {
		clearTimeout(timer);
		timer = undefined;
		const next = draft.trim();
		if (next === query) return;
		committed = draft;
		void goto(next ? tabHref(tab.id, next) : '/search', { replace: !push, reset: false });
	}
	const unused = $derived(TAGS.filter((tag) => !draft.toLowerCase().split(/\s+/).some((word) => word.startsWith(tag))));
	function addTag(tag: string, event: MouseEvent) {
		draft = `${draft.trim() && `${draft.trim()} `}${tag}${tag === 'tag:new' ? ' ' : ''}`;
		typing();
		(event.currentTarget as HTMLElement).closest('main')?.querySelector('input')?.focus();
	}
	const typing = () => { clearTimeout(timer); timer = setTimeout(() => commit(false), DEBOUNCE_MS); };
	onDestroy(() => clearTimeout(timer));

	let shown = $state.raw<{ tab: Tab; results: SearchResults; lyrics: CatalogueTrack[] }>();
	let phase = $state<'idle' | 'loading' | 'error' | 'sign-in'>('idle');
	let reference = $state<string>();
	let attempt = $state(0);
	const account = observeAccountSession(() => { shown = browse = undefined; });
	onDestroy(account.dispose);

	async function read<T>(signal: AbortSignal, run: (client: ApiClient) => Promise<T>): Promise<T | undefined> {
		const owner = await account.capture();
		if (!owner || signal.aborted) return;
		const value = await run(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }));
		return signal.aborted ? undefined : value;
	}

	$effect(() => {
		const [q, active] = [query, tab];
		void attempt;
		void catalogueVisibility.version;
		if (q.length < QUERY_MIN) return void (phase = 'idle');
		const controller = new AbortController();
		const { signal } = controller;
		phase = 'loading';
		reference = undefined;
		// Lyrics search is its own call: on All it never hides the other results, and on its own tab it is the page.
		const lyricsTab = active.id === 'lyrics', lyricsWanted = lyricsSearchable(q) && (lyricsTab || active.id === 'all');
		read(signal, async (client) => {
			const playableOnly = await catalogueVisibility.playableOnly();
			const lyricsRows = lyricsWanted ? searchLyrics(client, q, signal, lyricsTab ? LYRICS_PAGE : LYRICS_PREVIEW, playableOnly) : Promise.resolve([]);
			if (lyricsTab) return { results: { query: q, artists: [], albums: [], tracks: [] }, lyrics: await lyricsRows };
			const [results, lyrics] = await Promise.all([searchCatalogue(client, q, active.api, signal, active.api ? 25 : 10, playableOnly), lyricsRows.catch(() => [])]);
			return { results, lyrics };
		}).then((found) => {
			if (signal.aborted) return;
			if (!found) return void (phase = 'sign-in');
			shown = { tab: active.id, ...found };
			phase = 'idle';
			const next = recordRecentFind(recents, q);
			if (next !== recents && session) saveRecentFinds(session, local, (recents = next));
		}, (cause: unknown) => {
			if (signal.aborted) return;
			phase = cause instanceof ApiError && cause.status === 401 ? 'sign-in' : 'error';
			reference = cause instanceof ApiError ? cause.requestId : undefined;
		});
		return () => controller.abort();
	});

	$effect(() => {
		if (query || !session || browse) return;
		const controller = new AbortController();
		const { signal } = controller;
		read(signal, (client) => loadCollections(client, 'all')).then((rows) => {
			if (rows) browse = { albums: rows.filter((row) => row.kind === 'Album'), artists: rows.filter((row) => row.kind === 'Artist') };
		}, () => { if (!signal.aborted) browse = 'error'; });
		return () => controller.abort();
	});

	const view = $derived(shown?.tab === tab.id ? shown.results : undefined);
	const lyrics = $derived(shown?.tab === tab.id ? shown.lyrics : []);
	const total = $derived(view && (tab.id === 'all' ? view.artists.length + view.albums.length + view.tracks.length + lyrics.length : tab.id === 'lyrics' ? lyrics.length : view[tab.api === 'track' ? 'tracks' : tab.api === 'artist' ? 'artists' : 'albums'].length));
	const status = $derived(
		query.length === 0 ? '' : query.length < QUERY_MIN ? 'Keep typing: search needs at least 2 characters.'
			: phase === 'loading' ? 'Searching…' : view && phase === 'idle' ? `${total} ${total === 1 ? 'result' : 'results'} for “${query}”.` : ''
	);
	const playingId = $derived(player.selection.track?.id ?? null);
	const play = (tracks: readonly CatalogueTrack[], index: number) => void playTracks(player, tracks, index);
	const libraryEmpty = $derived(browse && browse !== 'error' && !browse.albums.length && !browse.artists.length);
</script>

<svelte:head>
	<title>{query ? `${query} — Search — NNTune` : 'Search — NNTune'}</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page search" id="main-content">
	<h1 class="nt-workbench-title">Search</h1>

	<form role="search" aria-label="Search the catalogue" onsubmit={(event) => { event.preventDefault(); commit(true); }}>
		<Icon name="search" size={20} />
		<SearchBox bind:value={draft} label="Search songs, artists and albums" placeholder="What do you want to play?" maxlength={QUERY_MAX}
			oninput={typing} onpick={() => { clearTimeout(timer); timer = undefined; }} />
	</form>

	{#if unused.length}
		<div class="tags" role="group" aria-label="Narrow a search with a tag">
			{#each unused as tag (tag)}<button type="button" onclick={(event) => addTag(tag, event)}>{tag}</button>{/each}
		</div>
	{/if}

	<p role="status" aria-atomic="true" class="nt-visually-hidden">{status}</p>

	{#if query}
		<nav class="chips" aria-label="Result type">
			{#each tabs as { id, label } (id)}
				<a href={tabHref(id)} aria-current={id === tab.id ? 'page' : undefined}>{label}</a>
			{/each}
		</nav>
	{/if}

	{#if phase === 'sign-in' || requiresSignIn}
		<p>Sign in to search the catalogue. <a href="/login">Sign in</a></p>
	{:else if phase === 'error'}
		<div role="alert" class="notice">
			<p>Search isn’t available right now.{#if reference} <ErrorReference {reference} />{/if}</p>
			<button type="button" class="nt-button" onclick={() => attempt++}>Try again</button>
		</div>
	{:else if view && query.length >= QUERY_MIN}
		<div class="results" aria-busy={phase === 'loading'}>
			{#if total}
				<SearchResultsView results={view} {lyrics} tab={tab.id} {tabHref} {playingId} playing={player.transportStatus === 'playing'} onplay={play} />
			{:else if tab.id === 'lyrics' && !lyricsSearchable(query)}
				<p class="hint">Lyrics search needs 3 or more words.</p>
			{:else}
				<div class="notice empty">
					<p><strong>No {tab.id === 'all' ? 'results' : tab.label.toLowerCase()} for “{query}”</strong></p>
					{#if catalogueVisibility.showUnavailable}
						<p>Check the spelling or try fewer or different words.</p>
					{:else}
						<p>Songs we don’t have yet are hidden. <a href="/settings">Show them in Settings</a></p>
					{/if}
				</div>
			{/if}
		</div>
	{:else if query && query.length < QUERY_MIN}
		<p class="notice">Keep typing: search needs at least 2 characters.</p>
	{:else if query}
		<div class="notice" aria-busy="true"><p>Searching for “{query}”…</p></div>
	{:else if !query}
		<nav class="chips" aria-label="Browse"><a href="/new-releases">New releases</a></nav>
		{#if recents.length}
			<div class="recents" role="group" aria-labelledby="recent-searches">
				<header>
					<h2 id="recent-searches">Recent searches</h2>
					<button type="button" onclick={() => saveRecentFinds(session, local, (recents = []))}>Clear all</button>
				</header>
				<ul role="list">
					{#each recents as recent (recent)}
						<li>
							<a href={tabHref('all', recent)}><Icon name="search" size={20} />{recent}</a>
							<button type="button" aria-label={`Remove ${recent} from recent searches`}
								onclick={() => saveRecentFinds(session, local, (recents = recents.filter((entry) => entry !== recent)))}><Icon name="x" size={18} /></button>
						</li>
					{/each}
				</ul>
			</div>
		{/if}
		{#if browse && browse !== 'error'}
			{#if browse.albums.length}
				<Shelf title="Albums in your library" href="/library">
					{#each browse.albums.slice(0, 12) as album (album.id)}
						<MediaCard title={album.title} lines={[album.creator]} art={artAt(album.artPath, 250)} color={album.color}
							href={`/library?${new URLSearchParams({ album: album.title })}`} />
					{/each}
				</Shelf>
			{/if}
			{#if browse.artists.length}
				<Shelf title="Artists in your library">
					{#each browse.artists.slice(0, 12) as artist (artist.id)}
						<MediaCard title={artist.title} lines={['Artist']} art={artistImagePath(artist.id, 250)} href={`/artist/${artist.id}`} round
							save={{ kind: 'artist', id: artist.id, title: artist.title, subtitle: 'Artist', artPath: artistImagePath(artist.id, 250) }} />
					{/each}
				</Shelf>
			{/if}
		{/if}
		{#if libraryEmpty && !recents.length}
			<p class="nt-signed-empty">Nothing in your library yet. Search above for something to play, or <a href="/requests">request music</a>.</p>
		{/if}
	{/if}
</main>

<style>
	.search { display: grid; gap: var(--nt-space-px-24); align-content: start; }
	.search > :global(*) { margin-block: 0; }
	form { position: relative; display: flex; align-items: center; gap: var(--nt-space-px-12); max-inline-size: 30rem; padding-inline: var(--nt-space-px-16); border: 1px solid transparent; border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg-muted); }
	form:hover { background: var(--nt-surface-tint-hover); }
	form:focus-within { border-color: var(--nt-fg); }
	.search form :global(input) { flex: 1; min-inline-size: 0; min-block-size: var(--nt-control); padding: 0; border: 0; border-radius: 0; background: transparent; box-shadow: none; color: var(--nt-fg); font: inherit; outline: none; }
	.chips { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.chips a { display: inline-grid; align-items: center; min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font-size: var(--nt-text-sm); text-decoration: none; }
	.tags { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.tags button { min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-12); border: 1px solid var(--nt-surface-tint-hover); border-radius: var(--nt-radius-pill); background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.tags button:hover { background: var(--nt-surface-tint-hover); color: var(--nt-fg); }
	.chips a:hover { background: var(--nt-surface-tint-hover); }
	.chips a[aria-current] { background: var(--nt-fg); color: var(--nt-bg); }
	.results { display: grid; gap: var(--nt-space-px-32); }
	.results[aria-busy='true'] { opacity: 0.6; }
	.hint { color: var(--nt-fg-muted); }
	.empty { padding-block: var(--nt-space-px-32); text-align: center; }
	.empty strong { font-size: var(--nt-text-xl); }
	.empty p:last-child { color: var(--nt-fg-muted); }
	.recents header { display: flex; align-items: baseline; justify-content: space-between; }
	.recents h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	.recents header button { padding: 0; border: 0; background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	.recents header button:hover { color: var(--nt-fg); text-decoration: underline; }
	.recents ul { display: grid; margin: var(--nt-space-px-8) 0 0; padding: 0; list-style: none; }
	.recents li { display: flex; align-items: center; border-radius: var(--nt-radius-sm); }
	.recents li:hover, .recents li:focus-within { background: var(--nt-shell-hover); }
	.recents a { display: flex; flex: 1; align-items: center; gap: var(--nt-space-px-16); min-inline-size: 0; min-block-size: 3rem; padding-inline: var(--nt-space-px-12); color: var(--nt-fg); text-decoration: none; }
	.recents a:focus-visible { outline-offset: -2px; }
	.recents li button { display: grid; place-items: center; inline-size: 2rem; block-size: 2rem; min-block-size: 0; margin-inline-end: var(--nt-space-px-8); padding: 0; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; opacity: 0; }
	.recents li:hover button, .recents li:focus-within button { opacity: 1; }
	.recents li button:hover { color: var(--nt-fg); }
	@media (pointer: coarse) { .recents li button { opacity: 1; } }
</style>
