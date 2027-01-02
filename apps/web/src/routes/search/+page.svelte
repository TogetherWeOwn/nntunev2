<script lang="ts" module>
	import type { CatalogueTrack, ListedTrack, SearchResults } from '#lib/catalogue/client.js';

	import type { PlaylistSummary } from '#lib/api/playlist-client.js';

	type Found = { results: SearchResults<ListedTrack>; lyrics: ListedTrack[]; playlists: PlaylistSummary[] };
	const CACHE_MS = 15 * 60_000, CACHE_SIZE = 30;
	const caches = new WeakMap<object, Map<string, { at: number; found: Found }>>();
	const resultsCache = (owner: object) => caches.get(owner) ?? caches.set(owner, new Map()).get(owner)!;
	function remember(owner: object, key: string, found: Found) {
		const cache = resultsCache(owner);
		cache.delete(key);
		cache.set(key, { at: Date.now(), found });
		if (cache.size > CACHE_SIZE) cache.delete(cache.keys().next().value!);
	}
</script>

<script lang="ts">
	import '#lib/design/signed-in.css';
	import Icon from '#lib/design/Icon.svelte';
	import { page } from '$app/state';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { onDestroy, onMount } from 'svelte';
	import { ApiError } from '#lib/api/client.js';
	import { PlaylistClient } from '#lib/api/playlist-client.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { generation, observeAccountSession, signInSettled, type AccountSession } from '#lib/auth-fence.js';
	import BrowseTiles from '#lib/browse/BrowseTiles.svelte';
	import { artAt } from '#lib/library/art.js';
	import { artistImagePath, lyricsSearchable, searchCatalogue, searchLyrics } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import type { PickedId } from '#lib/catalogue/ids.js';
	import { playTracks } from '#lib/catalogue/play.js';
	import { songRadio } from '#lib/catalogue/radio-actions.js';
	import SearchResultsView, { type Tab } from '#lib/catalogue/SearchResults.svelte';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { browserStorage, invalidateLibraryCache } from '#lib/library/cache.js';
	import { loadCollections, type Collection } from '#lib/library/collections.js';
	import { mountLibraryRefresher } from '#lib/library/mount-refresher.js';
	import { loadRecentFinds, recordRecentFind, saveRecentFinds } from '#lib/library/recent-finds.js';
	import { createLibraryRefresher } from '#lib/library/refresh.js';
	import { LIBRARY_AUTH_TRANSITION_KEY } from '#lib/library/storage-keys.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';
	import { focusSearchBox, searchBox, typed } from '#lib/search/live.svelte.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
	import { preferences } from '#lib/settings/preferences.svelte.js';

	const tabs: { id: Tab; label: string; api?: 'track' | 'artist' | 'album' }[] = [
		{ id: 'all', label: 'All' }, { id: 'songs', label: 'Songs', api: 'track' },
		{ id: 'artists', label: 'Artists', api: 'artist' }, { id: 'albums', label: 'Albums', api: 'album' }, { id: 'playlists', label: 'Playlists' }, { id: 'lyrics', label: 'Lyrics' }
	];
	const RECHECK_MS = 3000;
	const QUERY_MIN = 2, QUERY_MAX = 100, LYRICS_PREVIEW = 3, LYRICS_PAGE = 10, PLAYLISTS_PREVIEW = 8, PLAYLISTS_PAGE = 25;

	const player = getAppPlayer();
	const local = browserStorage('local');
	let session = $state.raw<ReturnType<typeof browserStorage>>(null);
	let recents = $state<readonly string[]>([]);
	let requiresSignIn = $state(false);
	let browse = $state.raw<{ albums: Collection[]; artists: Collection[] } | 'error'>();

	let reread = false, signedOutHere = false;
	/** Words that come in this generation make the page ask nobody: it opened in it, or the server has refused in it. */
	let settledIn: string | null;
	/** The server's refusal then was a 403: someone is signed in, without a library. Later words of the same generation change nothing about that. */
	let signedInWithoutLibrary = false;
	const refresher = createLibraryRefresher({
		sessionStorage: () => browserStorage('session'),
		invalidateLibraryCache,
		onAccessRefused: (status) => {
			if (status) {
				settledIn = generation();
				signedInWithoutLibrary = status === 403;
			}
			// After a purge the player admits only the signed-in listener's songs, so an earlier listener's leftover library must not stop them.
			const ownSongs = player.needsAdmission && player.sessionOwner?.isCurrent();
			if (status || !ownSongs) player.purgeAtAuthBoundary();
			// The refusal cleared that leftover, so the next read is for the signed-in listener.
			if (!status && !reread) queueMicrotask(() => void refresher.refresh());
			reread ||= !status;
		},
		onStateChange: (state, update) => {
			requiresSignIn = state.requiresSignIn && !(signedInWithoutLibrary && settledIn === generation());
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
	onMount(() => subscribeLocalAuthTransition(() => { signedOutHere = true; }));
	onMount(() => {
		const mounted = new AbortController();
		settledIn = generation();
		let again: ReturnType<typeof setTimeout> | undefined;
		const unknown = () => requiresSignIn && !signedOutHere && settledIn !== generation();
		async function ask() {
			clearTimeout(again);
			await read(mounted.signal, async () => { if (unknown()) await refresher.refresh(); }).catch(() => {});
			if (unknown() && !mounted.signal.aborted) again = setTimeout(ask, RECHECK_MS);
		}
		// Several words tell of one change elsewhere, and each can come after this page has asked for the new listener. It takes that answer away, so the page asks until it knows.
		// A refusal sends such words to the other tabs, so once the server has refused, only the next change counts.
		addEventListener('storage', ({ key }) => {
			if (key !== LIBRARY_AUTH_TRANSITION_KEY || settledIn === generation()) return;
			signedOutHere = false;
			void ask();
		}, { signal: mounted.signal });
		mounted.signal.addEventListener('abort', () => clearTimeout(again));
		return () => mounted.abort();
	});

	const applied = $derived(page.url.searchParams.get('q') ?? '');
	const tab = $derived(tabs.find(({ id }) => id === page.url.searchParams.get('type')) ?? tabs[0]);
	const query = $derived(applied.trim().slice(0, QUERY_MAX));
	// Count NFC for the hint, but preserve the exact spelling for playlist matches.
	// Also respect the API's raw scalar minimum when NFC expands a single code point.
	const searchable = $derived([...query].length >= QUERY_MIN && [...query.normalize('NFC')].length >= QUERY_MIN);
	const tabHref = (id: Tab, q = query) => `/search?${new URLSearchParams({ q, ...(id !== 'all' && { type: id }) })}`;

	const TAGS = ['artist:', 'album:', 'track:', 'genre:', 'label:', 'year:', 'tag:new'];
	const unused = $derived(TAGS.filter((tag) => !searchBox.text.toLowerCase().split(/\s+/).some((word) => word.startsWith(tag))));
	function addTag(tag: string) {
		const text = searchBox.text.trim();
		searchBox.text = `${text && `${text} `}${tag}${tag === 'tag:new' ? ' ' : ''}`;
		typed();
		focusSearchBox();
	}

	let shown = $state.raw<{ tab: Tab; q: string; session: AccountSession } & Found>();
	let phase = $state<'idle' | 'loading' | 'error' | 'sign-in'>('idle');
	let reference = $state<string>();
	let attempt = $state(0);
	const account = observeAccountSession(() => { shown = browse = undefined; attempt++; });
	onDestroy(account.dispose);

	async function read<T>(signal: AbortSignal, run: (client: PlaylistClient, owner: AccountSession) => Promise<T>): Promise<T | undefined> {
		await signInSettled(signal);
		const owner = await account.capture();
		if (!owner || signal.aborted) return;
		const value = await run(new PlaylistClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), owner);
		return signal.aborted ? undefined : value;
	}

	/** Another tab changed the account, and this page has just heard who is signed in now. */
	function switched() {
		if (requiresSignIn && !signedOutHere) void refresher.refresh();
	}

	$effect(() => {
		const [q, active] = [query, tab];
		void attempt;
		void catalogueVisibility.version;
		const controller = new AbortController();
		const { signal } = controller;
		if (!searchable) {
			phase = 'idle';
			if (attempt) read(signal, async () => switched()).catch(() => {});
			return () => controller.abort();
		}
		phase = 'loading';
		reference = undefined;
		const lyricsTab = active.id === 'lyrics', playlistsTab = active.id === 'playlists', lyricsWanted = lyricsSearchable(q) && (lyricsTab || active.id === 'all');
		read(signal, async (client, owner) => {
			const playableOnly = await catalogueVisibility.playableOnly();
			const key = `${active.id} ${playableOnly} ${q}`;
			const hit = resultsCache(owner).get(key);
			if (hit && Date.now() - hit.at < CACHE_MS) return { found: hit.found, session: owner };
			let complete = true;
			const lyricsRows = lyricsWanted ? searchLyrics(client, q, signal, lyricsTab ? LYRICS_PAGE : LYRICS_PREVIEW, playableOnly) : Promise.resolve([]);
			const playlistRows = playlistsTab || active.id === 'all' ? client.searchPublicPlaylists(q, playlistsTab ? PLAYLISTS_PAGE : PLAYLISTS_PREVIEW, signal) : Promise.resolve([]);
			const none = { query: q, artists: [], albums: [], tracks: [] };
			const found: Found = lyricsTab || playlistsTab
				? { results: none, lyrics: lyricsTab ? await lyricsRows : [], playlists: playlistsTab ? await playlistRows : [] }
				: await Promise.all([searchCatalogue(client, q, active.api, signal, active.api ? 25 : 10, playableOnly), lyricsRows.catch(() => { complete = false; return []; }), playlistRows.catch(() => { complete = false; return []; })])
					.then(([results, lyrics, playlists]) => ({ results, lyrics, playlists }));
			if (complete) remember(owner, key, found);
			return { found, session: owner };
		}).then((loaded) => {
			if (signal.aborted) return;
			if (!loaded) {
				// Only this browser was asked so far. Its storage can come back, and then the search runs.
				phase = 'error';
				const recheck = setInterval(() => void account.capture().then((owner) => { if (owner && !signal.aborted) attempt++; }), RECHECK_MS);
				return signal.addEventListener('abort', () => clearInterval(recheck), { once: true });
			}
			shown = { tab: active.id, q, session: loaded.session, ...loaded.found };
			phase = 'idle';
			switched();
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
			if (rows && !signal.aborted) browse = { albums: rows.filter((row) => row.kind === 'Album'), artists: rows.filter((row) => row.kind === 'Artist') };
		}, () => { if (!signal.aborted) browse = 'error'; });
		return () => controller.abort();
	});

	const view = $derived(shown?.tab === tab.id ? { ...shown.results, tracks: shown.results.tracks.filter(preferences.allows) } : undefined);
	const lyrics = $derived(shown?.tab === tab.id ? shown.lyrics.filter(preferences.allows) : []);
	const playlists = $derived(shown?.tab === tab.id ? shown.playlists : []);
	const total = $derived(view && (tab.id === 'all' ? view.artists.length + view.albums.length + view.tracks.length + lyrics.length + playlists.length : tab.id === 'lyrics' ? lyrics.length : tab.id === 'playlists' ? playlists.length : view[tab.api === 'track' ? 'tracks' : tab.api === 'artist' ? 'artists' : 'albums'].length));
	const status = $derived(
		query === '' ? '' : !searchable ? `Keep typing: search needs at least ${QUERY_MIN} characters.`
			: phase === 'loading' ? 'Searching…' : view && phase === 'idle' ? `${total} ${total === 1 ? 'result' : 'results'} for “${query}”.` : ''
	);
	function keepRecent() {
		const next = recordRecentFind(recents, shown?.q);
		if (next !== recents && session) saveRecentFinds(session, local, (recents = next));
	}
	const playingId = $derived(player.selection.track?.id ?? null);
	/** Another tab can change the account while these results stay open. The press then plays nothing and searches again for the new listener. */
	function act(run: (session: AccountSession) => unknown) {
		if (shown?.session.isCurrent()) void run(shown.session);
		else attempt++;
	}
	const play = (tracks: readonly CatalogueTrack[], chosen: CatalogueTrack | undefined, picked: PickedId) => act((session) => playTracks(player, tracks, chosen, picked, session));
	const libraryEmpty = $derived(browse && browse !== 'error' && !browse.albums.length && !browse.artists.length);
</script>

<svelte:head>
	<title>{query ? `${query} — Search — NNTune` : 'Search — NNTune'}</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page search" id="main-content">
	<h1 class="nt-workbench-title" class:nt-visually-hidden={query}>Search</h1>


	{#if unused.length}
		<div class="tags" role="group" aria-label="Narrow a search with a tag">
			{#each unused as tag (tag)}<button type="button" onclick={() => addTag(tag)}>{tag}</button>{/each}
		</div>
	{/if}

	<p role="status" aria-atomic="true" class="nt-visually-hidden">{status}</p>

	{#if query}
		<nav class="chips" aria-label="Result type">
			{#each tabs as { id, label } (id)}
				<a href={tabHref(id)} data-sveltekit-replacestate aria-current={id === tab.id ? 'page' : undefined}>{label}</a>
			{/each}
		</nav>
	{/if}

	{#if phase === 'sign-in' || requiresSignIn}
		<p>Sign in to search the catalogue. <a href="/login">Sign in</a></p>
	{:else if phase === 'error'}
		<div role="alert" class="notice">
			<p>Search isn’t available right now. {#if reference}<ErrorReference {reference} />{/if}</p>
			<button type="button" class="nt-button" onclick={() => attempt++}>Try again</button>
		</div>
	{:else if view && searchable}
		<div class="results" aria-busy={phase === 'loading'} onclickcapture={(event) => { if ((event.target as Element).closest('a, button')) keepRecent(); }}>
			{#if total}
				<SearchResultsView results={view} {lyrics} {playlists} tab={tab.id} {tabHref} {playingId} playing={player.transportStatus === 'playing'} onplay={play} onradio={(row) => act((session) => songRadio(player, session)(row))} />
			{:else if tab.id === 'lyrics' && !lyricsSearchable(query)}
				<p class="hint">Lyrics search needs 3 or more words.</p>
			{:else if phase !== 'loading'}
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
	{:else if query && !searchable}
		<p class="notice">Keep typing: search needs at least {QUERY_MIN} characters.</p>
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
		<BrowseTiles />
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
	.chips { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.chips a { display: inline-grid; align-items: center; min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font-size: var(--nt-text-sm); text-decoration: none; }
	.tags { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.tags button { min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-12); border: 1px solid var(--nt-surface-tint-hover); border-radius: var(--nt-radius-pill); background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.tags button:hover { background: var(--nt-surface-tint-hover); color: var(--nt-fg); }
	.chips a:hover { background: var(--nt-surface-tint-hover); }
	.chips a[aria-current] { background: var(--nt-fg); color: var(--nt-bg); }
	.results { display: grid; gap: var(--nt-space-px-32); }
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
