<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, onMount, untrack } from 'svelte';
	import { afterNavigate, beforeNavigate } from '$app/navigation';
	import { ApiError } from '../api/client.js';
	import type { PlaylistDetail, PlaylistSummary } from '../api/playlist-client.js';
	import { observeAccountSession } from '../auth-fence.js';
	import { artAt } from './art.js';
	import { readTracks, songKey, type CatalogueTrack, type ListedTrack, type SavedSong } from '../catalogue/client.js';
	import type { RecordingId } from '../catalogue/ids.js';
	import { enhanceAction, playlistRadioAction, smartShuffleAction } from '../catalogue/radio-actions.js';
	import { enqueueNext, enqueueTracks, playAll, playId, playTracks, shuffled } from '../catalogue/play.js';
	import RequestButton from '../catalogue/RequestButton.svelte';
	import { shareTrack } from '../catalogue/track-rows.js';
	import Icon from '../design/Icon.svelte';
	import type { MenuAction } from '../interactions/context-menu.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import Artwork from '../player/Artwork.svelte';
	import { currentTrack } from '../player/queue.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { pushToast } from '../shell/toasts.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import EmptyState from '../ui/EmptyState.svelte';
	import { songRadio } from '../catalogue/radio-actions.js';
	import TrackTable from '../ui/TrackTable.svelte';
	import { arrangeRows, rowsSummary, sortChoices, type SortId, type TrackRow } from '../ui/track-table.js';
	import { memberPlaylists, type PlaylistRead } from './member-playlists.svelte.js';
	import { leaving, playlistActions, playlistHref } from './playlist-menu.js';
	import { tasteExclusions } from '../settings/taste-exclusions.svelte.js';
	import { preferences } from '../settings/preferences.svelte.js';
	import { playlistDialogs } from './playlist-dialogs.svelte.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { createSongLikes } from './song-likes.svelte.js';
	import { moved, requestedPlace, savedSongs, trackRow, unavailable } from './playlist-rows.js';
	import RecommendedSongs from './RecommendedSongs.svelte';

	let { id }: { id: string } = $props();
	type Status = { kind: 'loading' | 'ready' | 'signin' | 'missing' } | { kind: 'error'; reference?: string };
	let status = $state.raw<Status>({ kind: 'loading' });
	let read = $state.raw<PlaylistRead | null>(null);
	let resolved = $state.raw<ReadonlyMap<string, CatalogueTrack | null>>(new Map());
	let attempt = $state(0);
	let abort: AbortController | undefined, rereading: AbortController | undefined;
	/** The list as this page last knew it, shown until a read settles a doubtful edit. */
	let last: readonly string[] = [];
	let recommended = $state.raw<ListedTrack[]>([]);
	let refreshing = $state(false);
	let query = $state('');
	let sort = $state<SortId>('custom');
	let view = $state<'list' | 'compact'>('list');
	let cache = new Map<string, CatalogueTrack | null>();
	const account = observeAccountSession(() => { stop(); read = null; status = { kind: 'signin' }; });
	const songLikes = createSongLikes();
	onDestroy(() => { stop(); account.dispose(); songLikes.dispose(); });
	function stop() {
		abort?.abort();
		rereading?.abort();
		last = [];
	}

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const own = $derived(read?.own === true);
	const playlist = $derived<PlaylistSummary | undefined>(own ? memberPlaylists.get(id) ?? read?.playlist : read?.playlist);
	const known = $derived(own ? memberPlaylists.tracksOf(id) : read?.playlist.track_mbids);
	const trackIds = $derived((last = known ?? last));
	const editions = (from?: PlaylistDetail) => new Map(from?.entries?.map((row) => [row.track_mbid, row]));
	const selections = $derived(editions(read?.playlist));
	function selected(mbid: RecordingId, from = selections): SavedSong {
		const entry = from.get(mbid);
		return entry ? { mbid, release_mbid: entry.release_mbid, place: entry.place } : { mbid };
	}
	const listed = $derived(trackIds.map((mbid) => {
		const key = songKey(selected(mbid));
		return { mbid, track: resolved.get(key) ?? unavailable(mbid, resolved.has(key) ? undefined : 'Loading…') };
	}));
	const entries = $derived(catalogueVisibility.showUnavailable ? listed : listed.filter(({ track }) => track.available));
	const rows = $derived(entries.map(({ mbid, track }) => ({ ...trackRow(track, selected(mbid)), key: mbid })));
	const arranged = $derived(arrangeRows(rows, { sort, query }));
	const tracksByKey = $derived(new Map(entries.map(({ mbid, track }) => [mbid, track])));
	const shown = $derived<ListedTrack[]>(arranged.map((row) => tracksByKey.get(row.key)!));
	const playable = $derived(shown.filter(preferences.allows).filter((track) => track.available));
	const suggested = $derived(recommended.filter(preferences.allows).filter(({ mbid }) => !trackIds.includes(mbid)));
	const inPlaylist = $derived(playable.some((track) => playId(track) === playingId));
	const playing = $derived(inPlaylist && (player.transportStatus === 'playing' || player.transportStatus === 'starting'));
	const reorderable = $derived(own && sort === 'custom' && !query.trim() && entries.length === listed.length && rows.length > 1);
	const covers = $derived([...new Set(entries.flatMap(({ track }) => (track.art_url ? [track.art_url] : [])))].slice(0, 4));
	const headArt = $derived(playlist?.cover_url ?? artAt(covers[0] ?? null, 250));

	let ended = () => {};
	const settle = () => { ended(); leaving.page = undefined; };
	beforeNavigate(({ willUnload }) => { if (!willUnload) leaving.page = new Promise((resolve) => (ended = resolve)); });
	afterNavigate(settle);
	onDestroy(settle);
	onMount(() => { void memberPlaylists.load(); void tasteExclusions.load(); });

	$effect(() => {
		const wanted = id;
		void attempt;
		untrack(() => void open(wanted));
	});

	/** What only another read can tell: the editions of new songs or, after a doubtful edit, the list itself. */
	const unread = $derived(!own || status.kind !== 'ready' ? '' : !known ? 'list'
		: known.filter((mbid) => !read!.playlist.track_mbids.includes(mbid)).sort().join());
	$effect(() => {
		if (unread) untrack(() => void reread());
	});

	$effect(() => {
		const missing = trackIds.map((mbid) => selected(mbid)).filter((song) => !cache.has(songKey(song)));
		if (status.kind === 'ready' && missing.length) untrack(() => void resolve(missing));
	});

	async function resolve(wanted: readonly SavedSong[]) {
		const signal = abort?.signal;
		if (!signal) return;
		try {
			const api = await memberPlaylists.client();
			if (signal.aborted) return;
			await readTracks(api, wanted, signal, cache);
			if (signal.aborted) return;
			resolved = new Map(cache);
		} catch {
			if (!signal.aborted) resolved = new Map([...wanted.map((song) => [songKey(song), null] as const), ...cache]);
		}
	}

	/** Reads the playlist again behind the page. What it found replaces the page at once, songs included. */
	async function reread() {
		rereading?.abort();
		const { signal } = (rereading = new AbortController());
		try {
			const found = await memberPlaylists.read(id, signal);
			if (signal.aborted) return;
			if (!found) return void (status = { kind: 'missing' });
			const songs = editions(found.playlist), api = await memberPlaylists.client();
			await readTracks(api, found.playlist.track_mbids.map((mbid) => selected(mbid, songs)), signal, cache);
			if (signal.aborted) return;
			resolved = new Map(cache);
			read = found;
			if (!suggested.length) void recommend();
		} catch (cause) {
			if (!signal.aborted && !known) status = failed(cause);
		}
	}

	const failed = (cause: unknown): Status => cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' }
		: { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };

	async function open(wanted: string) {
		stop();
		const { signal } = (abort = new AbortController());
		status = { kind: 'loading' };
		cache = new Map();
		resolved = new Map();
		read = null;
		recommended = [];
		refreshing = false;
		try {
			const owner = await account.capture();
			if (signal.aborted) return;
			if (!owner) return void (status = { kind: 'error' });
			const found = await memberPlaylists.read(wanted, signal);
			if (signal.aborted) return;
			if (!found) return void (status = { kind: 'missing' });
			read = found;
			const api = await memberPlaylists.client();
			if (signal.aborted) return;
			await Promise.all([readTracks(api, found.playlist.track_mbids.map((mbid) => selected(mbid)), signal, cache), catalogueVisibility.playableOnly()]);
			if (signal.aborted) return;
			resolved = new Map(cache);
			status = { kind: 'ready' };
			if (found.own) void recommend();
		} catch (cause) {
			if (signal.aborted) return;
			status = failed(cause);
		}
	}

	async function recommend() {
		const signal = abort?.signal;
		refreshing = true;
		try {
			const found = await memberPlaylists.recommendations(id, signal);
			if (!signal?.aborted) recommended = found.filter(({ mbid }) => !trackIds.includes(mbid));
		} catch {} finally {
			if (!signal?.aborted) refreshing = false;
		}
	}

	function addRecommended(track: CatalogueTrack) {
		cache.set(track.mbid, track);
		resolved = new Map(cache);
		void memberPlaylists.add(id, savedSongs([track]));
	}

	const removeFromPlaylist = (mbid: string) => memberPlaylists.removeTrack(id, mbid);

	function move(from: number, to: number) {
		void memberPlaylists.reorderTracks(id, moved(trackIds, from, to));
	}

	function playFrom(index: number) {
		const chosen = tracksByKey.get(arranged[index]!.key)!;
		const queue = shown.filter((track): track is CatalogueTrack => track === chosen || preferences.allows(track));
		return playTracks(player, queue, chosen);
	}

	async function copyLink() {
		try {
			await navigator.clipboard.writeText(new URL(playlistHref(id), location.href).href);
			pushToast('Link copied');
		} catch {
			pushToast('We couldn’t copy the link.');
		}
	}

	const out = $derived(own && tasteExclusions.has('playlist', id));
	const radio = $derived<MenuAction[]>(playlist && playable.length
		? [smartShuffleAction(player, playable), playlistRadioAction(player, playable.map((track) => track.mbid), playlist.name)] : []);
	const menu = $derived<MenuAction[]>(playlist && own
		? [...radio, ...playlistActions(playlist)]
		: [...radio, ...(playlist?.is_public !== false ? [{ label: 'Copy link', atOnce: true, run: () => void copyLink() }] : [])]);

	const summary = $derived(rowsSummary(rows));
	const visibility = $derived(own ? playlist?.pending ?? (playlist?.is_public ? 'Public' : 'Private') : 'Public');
</script>

<svelte:head><title>{playlist ? `${playlist.name} — NNTune` : 'Playlist — NNTune'}</title></svelte:head>

<main class="nt-workbench-page nt-signed-page playlist" id="main-content" aria-busy={status.kind === 'loading'}>
	{#if status.kind === 'missing'}
		<section class="notice">
			<h1>We couldn’t find that playlist</h1>
			<p>It may have been deleted or made private. <a href="/library">Back to Your Library</a></p>
		</section>
	{:else if status.kind === 'signin'}
		<section class="notice">
			<p>Sign in to see this playlist. <a href="/login">Sign in</a> and we will bring you back.</p>
		</section>
	{:else if status.kind === 'error'}
		<section class="notice" role="alert">
			<p>The playlist didn’t load. Something went wrong on our side.</p>
			{#if status.reference}<p><ErrorReference reference={status.reference} /></p>{/if}
			<button type="button" onclick={() => attempt++}>Try again</button>
		</section>
	{:else if playlist}
		{#snippet request(row: TrackRow)}
			{@const song = selected(row.key)}
			{@const track = resolved.get(songKey(song))}
			{#if track && (!song.release_mbid || song.release_mbid === track.release_mbid)}
				<RequestButton kind="recording" mbid={row.mbid ?? row.key} release={row.releaseMbid} place={song.release_mbid ? requestedPlace(song, track) : undefined} title={row.title} />
			{/if}
		{/snippet}
		<CollectionHeader eyebrow={own ? 'Playlist' : 'Public playlist'} title={playlist.name} description={playlist.description}
			artUrl={headArt} onedit={own ? () => playlistDialogs.edit(id) : undefined}>
			{#snippet cover()}
				{#if playlist.cover_url}
					<Artwork src={playlist.cover_url} alt="" eager class="image" />
				{:else if covers.length === 4}
					<div class="collage">{#each covers as src (src)}<Artwork src={artAt(src, 250)} alt="" />{/each}</div>
				{:else if covers.length}
					<Artwork src={artAt(covers[0]!, 500)} alt="" eager class="image" />
				{:else}
					<div class="blank"><Icon name="list-music" size={64} /></div>
				{/if}
			{/snippet}
			{#snippet meta()}
				<span>{visibility}</span><span>{summary}</span>{#if out}<span>Excluded from your taste profile</span>{/if}
			{/snippet}
		</CollectionHeader>
		{#snippet enhance()}<button type="button" class="pill" disabled={!known?.length} onclick={enhanceAction(id).run}>Enhance</button>{/snippet}
		<ActionRow {playing} canPlay={playable.length > 0} playLabel={`Play ${playlist.name}`} {menu} extra={own ? enhance : undefined}
			onplay={() => (inPlaylist ? void player.media.playCurrent() : void playAll(player, playable))}
			onpause={() => player.media.pauseCurrent()}
			onshuffle={() => void playAll(player, shuffled(playable))}
			bind:query bind:sort bind:view sorts={rows.length ? sortChoices(rows) : undefined} />
		{#if status.kind === 'loading'}
			<div role="status"><span class="nt-visually-hidden">Loading tracks</span>{#each { length: Math.min(trackIds.length || 3, 6) } as _}<i class="skeleton row"></i>{/each}</div>
		{:else if rows.length}
			<TrackTable onradio={songRadio(player)} rows={arranged} label={`${playlist.name} tracks`} {playingId} {playing} {view} {request} onplay={(row) => playFrom(arranged.indexOf(row))}
				likes={(row) => (row.playable ? songLikes.controls(row.mbid, row.id) : undefined)}
				onplaynext={(row) => enqueueNext(player, [tracksByKey.get(row.key)!])}
				onqueue={(row) => enqueueTracks(player, [tracksByKey.get(row.key)!])}
				onshare={(row) => shareTrack(tracksByKey.get(row.key))}
				onmove={reorderable ? move : undefined}
				extraActions={own ? (row) => [{ label: 'Remove from this playlist', destructive: true, run: () => void removeFromPlaylist(row.key) }] : undefined} />
		{:else if listed.length}
			<EmptyState icon="list-music" title="Nothing to play here yet" hint="These songs aren’t on NNTune yet, and you’ve chosen to hide songs we don’t have." action={{ label: 'Change in Settings', href: '/settings' }} />
		{:else if own}
			<EmptyState icon="list-music" title="Let’s find something for your playlist" hint="Search for songs to add, or pick from the recommended songs below." action={{ label: 'Find songs', href: '/search' }} />
		{:else}
			<EmptyState icon="list-music" title="Nothing here yet" hint="This playlist has no songs." />
		{/if}
		{#if own && status.kind === 'ready'}
			<RecommendedSongs tracks={suggested} onadd={addRecommended} onrefresh={() => void recommend()} {refreshing}
				onplay={(track) => void playTracks(player, [track], track)} />
		{/if}
	{:else}
		<div role="status"><span class="nt-visually-hidden">Loading playlist</span>{#each { length: 3 } as _}<i class="skeleton row"></i>{/each}</div>
	{/if}
</main>

<style>
	main.playlist { display: grid; align-content: start; gap: var(--nt-space-px-24); padding-block-start: var(--nt-space-px-24); max-inline-size: none; }
	.collage { display: grid; grid-template-columns: 1fr 1fr; }
	.collage :global(img) { inline-size: 100%; block-size: 100%; object-fit: cover; }
	.blank { display: grid; place-items: center; background: var(--nt-shell-elevated); color: var(--nt-fg-muted); }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); margin: 0; padding: var(--nt-space-px-64) 0; border: 0; background: none; }
	.notice h1 { margin: 0; font-size: var(--nt-text-3xl); line-height: var(--nt-leading-3xl); }
	.notice p { margin: 0; color: var(--nt-fg-muted); }
	.skeleton { display: block; background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.row.skeleton { block-size: 3.5rem; margin-block-end: var(--nt-space-px-4); border-radius: var(--nt-radius-md); }
	@keyframes pulse { to { opacity: 0.55; } }
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
