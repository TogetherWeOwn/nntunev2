<script module lang="ts">
	const CONFIRMED_TRACKS = Symbol('nntune.playlist.confirmed');
</script>

<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, onMount, tick, untrack } from 'svelte';
	import { afterNavigate, beforeNavigate } from '$app/navigation';
	import { navigating } from '$app/state';
	import { ApiError } from '../api/client.js';
	import type { PlaylistDetail, PlaylistEntry, PlaylistSummary } from '../api/playlist-client.js';
	import { artAt } from './art.js';
	import { readAlbum, readTracks, songKey, type SavedSong, type CatalogueTrack, type ListedTrack } from '../catalogue/client.js';
	import { enhanceAction, playlistRadioAction, smartShuffleAction, songRadio } from '../catalogue/radio-actions.js';
	import { enqueueNext, enqueueTracks, playAll, playCollection, playId, playSong, playTracks, shuffled, type OwnedTrack } from '../catalogue/play.js';
	import type { RecordingId } from '../catalogue/ids.js';
	import RequestButton from '../catalogue/RequestButton.svelte';
	import { shareTrack } from '../catalogue/track-rows.js';
	import Icon from '../design/Icon.svelte';
	import ContextMenu from '../interactions/ContextMenu.svelte';
	import { menuAt, type MenuRequest, type MenuAction } from '../interactions/context-menu.js';
	import { listener, type ListenerOwner, type Owned } from '../listener/index.svelte.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import Artwork from '../player/Artwork.svelte';
	import { currentTrack } from '../player/queue.js';
	import SignInPrompt from '../ui/SignInPrompt.svelte';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { pushToast } from '../shell/toasts.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import EmptyState from '../ui/EmptyState.svelte';
	import TrackTable from '../ui/TrackTable.svelte';
	import { arrangeRows, rowsSummary, sortChoices, type PickedRow, type SortId, type TrackRow } from '../ui/track-table.js';
	import { memberPlaylists, PLAYLIST_READ_FENCE, type PlaylistRead } from './member-playlists.svelte.js';
	import { leaving, playlistActions, playlistHref } from './playlist-menu.js';
	import { tasteExclusions } from '../settings/taste-exclusions.svelte.js';
	import { preferences } from '../settings/preferences.svelte.js';
	import { playlistDialogs } from './playlist-dialogs.svelte.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { createSongLikes } from './song-likes.svelte.js';
	import { positionTrack, retainedSongs, requestedPlace, editionTrack, moved, placeChoices, readEditions, savedSongs, trackRow, unavailable, unmatched, type Edition } from './playlist-rows.js';
	import RecommendedSongs from './RecommendedSongs.svelte';

	const TRACK_CACHE = Symbol('nntune.playlist.tracks');
	const confirmedOf = (scope: ListenerOwner) => scope.store(CONFIRMED_TRACKS, () => new Map<string, CatalogueTrack>());
	const cacheOf = (scope: ListenerOwner) => scope.store(TRACK_CACHE, () => new Map<string, Owned<CatalogueTrack> | null>());

	let { id }: { id: string } = $props();
	type Status = { kind: 'loading' | 'ready' | 'signin' | 'missing' } | { kind: 'error'; reference?: string };
	let status = $state.raw<Status>({ kind: 'loading' });
	let read = $state.raw<PlaylistRead | null>(null);
	let loadedOwner = $state.raw<ListenerOwner | null>(null);
	let resolved = $state.raw<ReadonlyMap<string, Owned<CatalogueTrack> | null>>(new Map());
	let attempt = $state(0);
	let abort: AbortController | undefined, rereading: AbortController | undefined;
	/** The list as this page last knew it, shown until a read settles a doubtful edit. */
	let last: readonly PlaylistEntry[] = [];
	let recommended = $state.raw<Owned<ListedTrack>[]>([]);
	let editions = $state.raw<ReadonlyMap<string, Edition | null>>(new Map());
	let refreshing = $state(false);
	let query = $state('');
	let sort = $state<SortId>('custom');
	let view = $state<'list' | 'compact'>('list');
	let cache = new Map<string, Owned<CatalogueTrack> | null>();
	let editionCache = new Map<string, Edition | null>();
	const songLikes = createSongLikes();
	onDestroy(stop);
	function stop() {
		abort?.abort();
		rereading?.abort();
		last = [];
		choosing = null;
	}

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	// A song can sit in the playlist twice: the nth copy in the queue lights the nth row.
	const playingKey = $derived.by(() => {
		const { tracks, currentIndex } = $queueStore;
		const nth = tracks.slice(0, currentIndex).filter((track) => track.id === playingId).length;
		const same = arranged.filter((row) => row.playable && row.id === playingId);
		return (same[nth] ?? same[0])?.key ?? null;
	});
	const own = $derived(read?.own === true);
	const playlist = $derived<PlaylistSummary | undefined>(own ? memberPlaylists.get(id) ?? read?.playlist : read?.playlist);
	const known = $derived(own ? memberPlaylists.entriesOf(id) : read?.playlist.entries);
	const positions = $derived<readonly PlaylistEntry[]>((last = known ?? last));
	const trackIds = $derived([...new Set(positions.flatMap((entry) => (entry.track_mbid ? [entry.track_mbid] : [])))]);
	const unplaced = (list: readonly PlaylistEntry[]) => list.flatMap((entry) => entry.track_mbid && !entry.place ? [saved(entry)] : []);
	const editionsOf = (list: readonly PlaylistEntry[]) => [...new Set(list.flatMap((entry) => (entry.track_mbid && entry.release_mbid ? [entry.release_mbid] : [])))];
	const saved = ({ track_mbid, release_mbid, place }: PlaylistEntry): SavedSong => ({ mbid: track_mbid!, release_mbid, place });
	// A song confirmed on an edition plays that edition's copy, never another one of the same recording. One its
	// edition no longer lists by the id it was saved with, as after a MusicBrainz merge, reads as itself on that edition.
	function trackOf(entry: PlaylistEntry): CatalogueTrack {
		const { track_mbid, release_mbid, place, title, artist, album } = entry;
		if (!track_mbid) return unmatched(title ?? '', artist, album);
		if (own && !readIds.has(entry.id)) return unavailable(track_mbid, loadedOwner!, 'Loading…');
		const key = songKey(saved(entry)), edition = release_mbid ? editions.get(release_mbid) : undefined;
		const listed = edition && editionTrack(edition, track_mbid, place ?? null);
		// A repeated recording needs a choice even when the track endpoint offers a default copy.
		if (edition && listed && (place || placeChoices(edition, track_mbid, null).length)) return listed;
		return resolved.get(key) ?? listed ?? unavailable(track_mbid, loadedOwner!, resolved.has(key) ? undefined : 'Loading…');
	}
	const astray = (list: readonly PlaylistEntry[]) => list.flatMap((entry) => {
		const edition = entry.track_mbid && entry.release_mbid ? editions.get(entry.release_mbid) : undefined;
		return edition === undefined || (edition && editionTrack(edition, entry.track_mbid!, entry.place ?? null)) ? [] : [saved(entry)];
	});
	// A row saved before places were kept names its edition but not which of the edition's places: its owner chooses.
	function choicesOf({ track_mbid, release_mbid, place }: PlaylistEntry): CatalogueTrack[] {
		const edition = own && track_mbid && release_mbid ? editions.get(release_mbid) : null;
		return edition ? placeChoices(edition, track_mbid!, place ?? null) : [];
	}
	const listed = $derived(loadedOwner ? positions.map((entry) => ({ entry, track: positionTrack(loadedOwner!, trackOf(entry)) })) : []);
	const entries = $derived(catalogueVisibility.showUnavailable ? listed
		: listed.filter(({ entry, track }) => track.available || choicesOf(entry).some((choice) => choice.available)));
	function canShare(entry: PlaylistEntry, track: CatalogueTrack) {
		const { track_mbid, release_mbid, place } = entry;
		if (!track_mbid || track.mbid !== track_mbid) return false;
		if (!release_mbid) return resolved.has(track_mbid) && !!track.release_mbid;
		const edition = editions.get(release_mbid);
		return !!edition && track.release_mbid === release_mbid &&
			(!place || (track.medium_no === place.medium_no && track.track_no === place.track_no)) &&
			!!editionTrack(edition, track_mbid, place ?? null) && !placeChoices(edition, track_mbid, place ?? null).length;
	}
	const rows = $derived(entries.map(({ entry, track }) => {
		const exact = canShare(entry, track);
		// A full edition can identify a unique position. A fallback display may just show the first listing.
		const selection = entry.track_mbid && !(exact && entry.release_mbid) ? saved(entry) : undefined;
		return { ...trackRow(track, selection), key: entry.id, ...(!entry.track_mbid && { mbid: undefined }), unlinkable: !exact };
	}));
	const arranged = $derived(arrangeRows(rows, { sort, query }));
	const tracksByKey = $derived(new Map(entries.map(({ entry, track }) => [entry.id, track])));
	const entriesByKey = $derived(new Map(entries.map(({ entry }) => [entry.id, entry])));
	const shown = $derived<Owned<ListedTrack>[]>(arranged.map((row) => tracksByKey.get(row.key)!));
	const playable = $derived(shown.filter(preferences.allows).filter((track) => track.available));
	const suggested = $derived(recommended.filter(preferences.allows).filter(({ mbid }) => !trackIds.includes(mbid)));
	const inPlaylist = $derived(playable.some((track) => playId(track) === playingId));
	// A previous confirmation can identify Pause while reopening, but never authorizes Play.
	const pendingCurrent = $derived.by(() => {
		if (status.kind !== 'loading' || !playingId || !loadedOwner?.isCurrent()) return false;
		const confirmed = confirmedOf(loadedOwner);
		return positions.some((entry) => {
			if (!entry.track_mbid || !entry.release_mbid || !entry.place || !readIds.has(entry.id)) return false;
			const track = confirmed.get(songKey(saved(entry)));
			return track?.available && preferences.allows(track) && playId(track) === playingId;
		});
	});
	const playing = $derived((inPlaylist || pendingCurrent) && (player.transportStatus === 'playing' || player.transportStatus === 'starting'));
	const reorderable = $derived(own && sort === 'custom' && !query.trim() && entries.length === listed.length && rows.length > 1);
	const covers = $derived([...new Set(entries.flatMap(({ track }) => (track.art_url ? [track.art_url] : [])))].slice(0, 4));
	const headArt = $derived(playlist?.cover_url ?? artAt(covers[0] ?? null, 250));

	let arrival: PromiseWithResolvers<void> | undefined;
	let stoppedNavigation: Promise<void> | null;
	const settle = () => { arrival?.resolve(); arrival = undefined; };
	const stopped = () => {
		// If a full page load is dismissed, SvelteKit keeps its navigation pending.
		stoppedNavigation = navigating.complete;
		settle();
	};
	let linkDispatch: Promise<void> | undefined;
	function followLink(event: MouseEvent) {
		if (!event.defaultPrevented || event.button || event.metaKey || event.ctrlKey || event.shiftKey || event.altKey) return;
		const link = (event.target as Element | null)?.closest<HTMLAnchorElement>('a[href]');
		if (!link || link.origin !== location.origin || link.pathname === location.pathname || link.download
			|| (link.target && link.target !== '_self')) return;

		// SvelteKit defers link navigation until after paint, with a 100 ms fallback.
		// Give it that turn to publish a navigation even if hover preloading already requested the page.
		const dispatch = new Promise<void>((resolve) => {
			const frame = requestAnimationFrame(() => { setTimeout(resolve, 0); });
			setTimeout(() => { cancelAnimationFrame(frame); resolve(); }, 100);
		});
		linkDispatch = dispatch;
		void dispatch.then(() => { if (linkDispatch === dispatch) linkDispatch = undefined; });
	}
	beforeNavigate(({ complete }) => {
		void complete.catch(() => {
			if (!navigating.complete || navigating.complete === complete) settle();
		});
	});
	afterNavigate(settle);
	onMount(() => {
		leaving.wait = async () => {
			if (linkDispatch) await linkDispatch;
			const pending = navigating.complete;
			if (arrival) return arrival.promise;
			if (!pending || pending === stoppedNavigation) return;
			// A newer click can arrive while the original request is still on the wire.
			return (arrival = Promise.withResolvers<void>()).promise;
		};
		return () => { leaving.wait = undefined; settle(); };
	});

	$effect(() => {
		const wanted = id;
		void attempt;
		const off = listener.onSwitch((reason, told) => {
			if (told?.isCurrent()) return;
			query = '';
			sort = 'custom';
			view = 'list';
			// A generation change ends the old session. Only a completed sign-in or
			// discovery of a missed switch lets us read this playlist again.
			if (reason === 'fence' || reason === 'local' || reason === 'transition') {
				clearPlaylist();
				status = { kind: 'signin' };
			} else if (reason !== 'expired' || loadedOwner) {
				void open(wanted);
			}
		});
		untrack(() => void open(wanted));
		return off;
	});

	$effect(() => {
		if (!read?.own || !known) return;
		const playlist = retainedSongs(read.playlist, known.map(e => e.id));
		if (playlist !== read.playlist) read = { ...read, playlist };
	});

	/** What only another read can tell: the editions of new songs or, after a doubtful edit, the list itself. */
	const readIds = $derived(new Set(read?.playlist.entries.map((entry) => entry.id)));
	const unread = $derived(!own || status.kind !== 'ready' ? '' : !known ? 'list'
		: known.filter((entry) => !readIds.has(entry.id)).map((entry) => entry.id).sort().join());
	$effect(() => {
		if (unread) untrack(() => void reread());
	});

	$effect(() => {
		const missing = [...unplaced(positions), ...astray(positions)].filter((song) => !cache.has(songKey(song)));
		const unread = editionsOf(positions).filter((release) => !editionCache.has(release));
		if (status.kind === 'ready' && (missing.length || unread.length)) untrack(() => void resolve(missing, unread));
	});

	async function readAll(wanted: readonly (string | SavedSong)[], unread: readonly string[], signal: AbortSignal) {
		const api = loadedOwner;
		if (!api?.ensureCurrent()) return;
		if (signal.aborted) return;
		await Promise.all([
			readTracks(api, wanted, signal, cache).catch(() => {
				if (signal.aborted) return;
				for (const song of wanted) if (!cache.has(songKey(song))) cache.set(songKey(song), null);
			}),
			readEditions(unread, editionCache, (release) => readAlbum(api, release, signal))
		]);
		if (signal.aborted || !api.ensureCurrent()) return;
		resolved = new Map(cache);
		editions = new Map(editionCache);
		const confirmed = confirmedOf(api);
		for (const entry of positions) {
			if (!entry.track_mbid || !entry.release_mbid || !entry.place) continue;
			const edition = editions.get(entry.release_mbid);
			const track = edition && editionTrack(edition, entry.track_mbid, entry.place);
			const key = songKey(saved(entry));
			if (track?.available && track.release_mbid === entry.release_mbid) confirmed.set(key, track);
			else confirmed.delete(key);
		}
	}

	async function resolve(wanted: readonly (string | SavedSong)[], unread: readonly string[]) {
		const signal = abort?.signal;
		if (!signal) return;
		try {
			await readAll(wanted, unread, signal);
		} catch {
			if (signal.aborted) return;
			const failed = [...wanted, ...positions.filter((entry) => entry.release_mbid && unread.includes(entry.release_mbid)).map(saved)];
			resolved = new Map([...failed.map((song) => [songKey(song), null] as const), ...cache]);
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
			const list = found.playlist.entries;
			await readAll(unplaced(list), editionsOf(list), signal);
			if (signal.aborted) return;
			read = found;
			if (!suggested.length) void recommend();
		} catch (cause) {
			if (!signal.aborted && unread) status = failed(cause);
		}
	}

	const failed = (cause: unknown): Status => cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' }
		: { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };

	function clearPlaylist() {
		stop();
		editionCache = new Map();
		editions = new Map();
		read = null;
		loadedOwner = null;
		resolved = new Map();
		recommended = [];
		refreshing = false;
	}

	async function open(wanted: string) {
		clearPlaylist();
		const { signal } = (abort = new AbortController());
		status = { kind: 'loading' };
		let owner: ListenerOwner | undefined;
		try {
			owner = await listener.acquire(signal, PLAYLIST_READ_FENCE);
			if (signal.aborted) return;
			if (!owner) return void (status = { kind: 'error' });
			loadedOwner = owner;
			void memberPlaylists.load();
			void tasteExclusions.load();
			const found = await memberPlaylists.read(wanted, signal);
			if (signal.aborted || !owner.ensureCurrent()) return;
			if (!found) return void (status = { kind: 'missing' });
			cache = cacheOf(owner);
			resolved = new Map(cache);
			read = found;
			const list = found.playlist.entries;
			await Promise.all([readAll(unplaced(list), editionsOf(list), signal), catalogueVisibility.playableOnly()]);
			if (signal.aborted) return;
			status = { kind: 'ready' };
			if (found.own) void recommend(owner);
		} catch (cause) {
			if (signal.aborted) return;
			if (owner && !owner.ensureCurrent()) return;
			status = cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	async function recommend(scope = loadedOwner) {
		if (!scope || !scope.isCurrent()) return;
		const signal = abort?.signal;
		refreshing = true;
		try {
			const found = await memberPlaylists.recommendations(id, signal);
			if (!signal?.aborted && scope.isCurrent()) recommended = scope.ownAll(found).filter(({ mbid }) => !trackIds.includes(mbid));
		} catch {} finally {
			if (!signal?.aborted) refreshing = false;
		}
	}

	function addRecommended(track: OwnedTrack) {
		const scope = loadedOwner;
		if (!scope || !scope.ensureCurrent()) return;
		const cache = cacheOf(scope);
		cache.set(track.mbid, track);
		resolved = new Map(cache);
		void memberPlaylists.add(id, savedSongs([track]));
	}

	function removeFromPlaylist(mbid: string) {
		if (!loadedOwner || !loadedOwner.ensureCurrent()) return;
		return memberPlaylists.removeTrack(id, mbid);
	}

	let choosing = $state.raw<MenuRequest | null>(null);
	function choose(entry: PlaylistEntry, title: string, invoker: HTMLElement) {
		const discs = new Set(editions.get(entry.release_mbid!)?.tracks.map((track) => track.medium_no)).size > 1;
		const row = invoker.closest('li');
		// Once chosen the row plays, and its Play button takes the place of this one.
		const settle = () => void tick().then(() => (row?.querySelector<HTMLElement>('button.start') ?? row)?.focus({ preventScroll: true }));
		const owner = loadedOwner;
		const actions = choicesOf(entry).map(({ medium_no, track_no, available }): MenuAction => ({
			label: discs ? `Disc ${medium_no}, track ${track_no}` : `Track ${track_no}`, hint: available ? undefined : 'Not on NNTune yet',
			run: () => { if (!owner?.ensureCurrent()) return; void memberPlaylists.placeTrack(id, entry.id, { medium_no: medium_no!, track_no: track_no! }); settle(); }
		}));
		choosing = { ...menuAt(invoker, `Which ${title} this row plays`, actions), fallbackFocus: settle };
	}

	function move(from: number, to: number) {
		if (!loadedOwner || !loadedOwner.ensureCurrent()) return;
		void memberPlaylists.reorderTracks(id, moved(positions.map(e => e.id), from, to), positions.map(e => e.id));
	}

	function playFrom(row: PickedRow) {
		const chosen = tracksByKey.get(row.key)!;
		const queue = shown.filter((track): track is OwnedTrack => track === chosen || preferences.allows(track));
		return playTracks(player, queue, chosen, row.id);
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
	const radio = $derived<MenuAction[]>(playlist && status.kind === 'ready' && playable.length
		? [smartShuffleAction(player, playable), playlistRadioAction(player, playable, playlist.name)] : []);
	const menu = $derived<MenuAction[]>(playlist && own
		? [...radio, ...playlistActions(playlist)]
		: [...radio, ...(playlist?.is_public !== false ? [{ label: 'Copy link', atOnce: true, run: () => void copyLink() }] : [])]);

	const summary = $derived(rowsSummary(rows));
	const visibility = $derived(own ? playlist?.pending ?? (playlist?.is_public ? 'Public' : 'Private') : 'Public');
</script>

<svelte:window onclick={followLink} onbeforeunload={stopped} />
<svelte:head><title>{playlist ? `${playlist.name} — NNTune` : 'Playlist — NNTune'}</title></svelte:head>

<main class="nt-workbench-page nt-signed-page playlist" id="main-content" aria-busy={status.kind === 'loading'}>
	{#if status.kind === 'missing'}
		<section class="notice">
			<h1>We couldn’t find that playlist</h1>
			<p>It may have been deleted or made private. <a href="/library">Back to Your Library</a></p>
		</section>
	{:else if status.kind === 'signin'}
		<section class="notice">
			<p>Sign in to see this playlist. <SignInPrompt /></p>
		</section>
	{:else if status.kind === 'error'}
		<section class="notice" role="alert">
			<p>The playlist didn’t load. Something went wrong on our side.</p>
			{#if status.reference}<p><ErrorReference reference={status.reference} /></p>{/if}
			<button type="button" onclick={() => attempt++}>Try again</button>
		</section>
	{:else if playlist}
		{#snippet request(row: TrackRow)}
			{@const entry = entriesByKey.get(row.key)}
			{@const track = entry?.track_mbid ? tracksByKey.get(row.key) : undefined}
			{#if entry && choicesOf(entry).length}
				<button type="button" class="choose" aria-haspopup="menu" aria-label={`Choose which ${row.title} this row plays`}
					onclick={(event) => choose(entry, row.title, event.currentTarget)}>Choose</button>
			{:else if entry?.track_mbid && track?.mbid === entry.track_mbid}
				{#if entry.release_mbid ? track.release_mbid === entry.release_mbid : resolved.get(entry.track_mbid)}
					<RequestButton kind="recording" mbid={entry.track_mbid} release={row.releaseMbid} place={entry.release_mbid ? requestedPlace(saved(entry), track) : row.place} title={row.title} />
				{/if}
			{/if}
		{/snippet}
		<CollectionHeader eyebrow={own ? 'Playlist' : 'Public playlist'} title={playlist.name} description={playlist.description}
			artUrl={headArt} onedit={own && loadedOwner ? () => playlistDialogs.edit(id, loadedOwner) : undefined}>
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
		{#snippet enhance()}<button type="button" class="pill" disabled={!loadedOwner || !trackIds.length} onclick={() => loadedOwner && enhanceAction(loadedOwner, id).run?.()}>Enhance</button>{/snippet}
		<ActionRow {playing} canPlay={status.kind === 'ready' && playable.length > 0} playLabel={`Play ${playlist.name}`} {menu} extra={own ? enhance : undefined}
			onplay={() => void playCollection(player, playable, inPlaylist)}
			onpause={() => player.media.pauseCurrent()}
			onshuffle={() => void playAll(player, shuffled(playable))}
			bind:query bind:sort bind:view sorts={rows.length ? sortChoices(rows) : undefined} />
		{#if status.kind === 'loading'}
			<div role="status"><span class="nt-visually-hidden">Loading tracks</span>{#each { length: Math.min(trackIds.length || 3, 6) } as _}<i class="skeleton row"></i>{/each}</div>
		{:else if rows.length}
			<TrackTable onradio={songRadio(player)} rows={arranged} label={`${playlist.name} tracks`} {playingId} {playingKey} {playing} {view} {request} onplay={(row) => void playFrom(row)}
				onplaynext={(row) => void enqueueNext(player, [tracksByKey.get(row.key)!])}
				onqueue={(row) => void enqueueTracks(player, [tracksByKey.get(row.key)!])}
				likes={(row) => (row.playable ? songLikes.controls(row.mbid, row.id) : undefined)}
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
				onplay={(track) => void playSong(player, track)} />
		{/if}
		{#if choosing}<ContextMenu request={choosing} onclose={() => (choosing = null)} />{/if}
	{:else}
		<div role="status"><span class="nt-visually-hidden">Loading playlist</span>{#each { length: 3 } as _}<i class="skeleton row"></i>{/each}</div>
	{/if}
</main>

<style>
	main.playlist { display: grid; align-content: start; gap: var(--nt-space-px-24); padding-block-start: var(--nt-space-px-24); max-inline-size: none; }
	button.choose { min-block-size: 0; padding: var(--nt-space-px-4) var(--nt-space-px-12); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); background: transparent; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); white-space: nowrap; cursor: pointer; }
	button.choose:hover { border-color: var(--nt-fg); }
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
