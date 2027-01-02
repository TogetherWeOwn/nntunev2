<script lang="ts">
	import '#lib/design/signed-in.css';
	import { onMount } from 'svelte';
	import { readTracks, songKey, type CatalogueTrack, type SavedSong } from '#lib/catalogue/client.js';
	import RequestButton from '#lib/catalogue/RequestButton.svelte';
	import { shuffled } from '#lib/catalogue/play.js';
	import { songRadio } from '#lib/catalogue/radio-actions.js';
	import { goneTrack, rowFromCatalogue, rowsFromLibrary } from '#lib/library/library-rows.js';
	import { createLibraryListing } from '#lib/library/listing.svelte.js';
	import type { LibraryLike } from '#lib/library/likes.js';
	import MoveFavorites from '#lib/library/MoveFavorites.svelte';
	import { addRowsToQueue, copyRowLink, playRowCollection, playRows } from '#lib/library/play-rows.js';
	import { playlistFromLiked } from '#lib/library/playlist-menu.js';
	import { deriveOwned, type ListenerOwner, type Owned } from '#lib/listener/index.svelte.js';
	import { requestedPlace, savedSongs } from '#lib/library/playlist-rows.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import { currentTrack } from '#lib/player/queue.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
	import ActionRow from '#lib/ui/ActionRow.svelte';
	import CollectionHeader from '#lib/ui/CollectionHeader.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import TrackTable from '#lib/ui/TrackTable.svelte';
	import { arrangeRows, songCount, sortChoices, type SortId, type TrackRow } from '#lib/ui/track-table.js';

	const LIKED_CACHE = Symbol('nntune.liked.tracks');
	const cacheOf = (owner: ListenerOwner) => owner.store(LIKED_CACHE, () => new Map<string, Owned<CatalogueTrack> | null>());

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const playing = $derived(player.transportStatus === 'playing' || player.transportStatus === 'starting');
	const listing = createLibraryListing(player);
	onMount(() => listing.start());

	const likes = $derived(listing.likes);
	const ready = $derived(!!likes?.likes && !listing.loading && !listing.loadError && !listing.unavailable);

	const listed = $derived(new Map(rowsFromLibrary(listing.ownedItems).flatMap((row) => (row.likeTargetId ? [[row.likeTargetId, row] as const] : []))));
	const songs = $derived((likes?.likes ?? []).filter((like) => like.kind === 'track'));
	// A song liked on an edition reads as that edition; one liked before editions were kept, by its recording.
	const saved = (like: LibraryLike): SavedSong => ({ mbid: like.targetId, release_mbid: like.release, place: like.place });
	let found = $state.raw<ReadonlyMap<string, Owned<CatalogueTrack> | null>>(new Map());
	let lookupFailed = $state(false);
	const unlisted = $derived(listing.loading ? [] : songs.filter((like) => like.release || !listed.has(like.targetId)).map(saved));
	const resolving = $derived(!lookupFailed && unlisted.some((song) => !found.has(songKey(song))));

	$effect(() => {
		const wanted = unlisted;
		const owner = listing.owner;
		lookupFailed = false;
		if (!owner) {
			found = new Map();
			return;
		}
		const cache = cacheOf(owner);
		found = new Map(cache);
		if (!wanted.length) return;
		const controller = new AbortController();
		const read = async () => {
			await readTracks(owner, wanted, controller.signal, cache);
			// An edition with no copy left may be one the catalogue does not list. Its recording still has a name.
			const gone = wanted.filter((song) => cache.get(songKey(song)) === null);
			await readTracks(owner, gone.map((song) => song.mbid), controller.signal, cache);
		};
		void read().then(() => false, () => true).then(async (failed) => {
			await catalogueVisibility.playableOnly();
			if (controller.signal.aborted || !owner.isCurrent()) return;
			found = new Map(cache);
			lookupFailed = failed;
		});
		return () => controller.abort();
	});

	const liked = $derived(songs.flatMap((like): Owned<TrackRow>[] => {
		const song = saved(like);
		const result = found.get(songKey(song));
		const track = result === null && like.release && listing.owner ? listing.owner.own(goneTrack(like.targetId, found.get(like.targetId))) : result;
		const row = (like.release ? undefined : listed.get(like.targetId)) ?? (track ? rowFromCatalogue(like.targetId, track, song) : undefined);
		if (!row || likes?.controlsForTarget(like.targetId)?.liked === false) return [];
		return [deriveOwned(row, { ...row, key: `${row.key}:${like.targetId}`, addedAt: like.createdAt > 1e11 ? like.createdAt / 1000 : like.createdAt })];
	}));
	const rows = $derived(catalogueVisibility.showUnavailable ? liked : liked.filter((row) => row.playable));
	let query = $state('');
	let sort = $state<SortId>('custom');
	let view = $state<'list' | 'compact'>('list');
	const shown = $derived(arrangeRows(rows, { sort, query }));
	const inList = $derived(playingId !== null && rows.some((row) => row.id === playingId));
	const status = $derived(
		listing.requiresSignIn ? 'Sign in to see your Liked Songs.'
			: listing.unavailable ? 'Liked Songs are not available right now. Try again in a moment.'
			: (listing.loadError ?? (!likes?.likes && likes?.feedback ? 'Could not load your Liked Songs.' : ''))
	);
</script>

<svelte:head>
	<title>Liked Songs — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page liked-page" id="main-content" aria-busy={!ready && !status}>
	<CollectionHeader eyebrow="Playlist" title="Liked Songs">
		{#snippet cover()}<span class="tile" aria-hidden="true"><svg viewBox="0 0 24 24" width="96" height="96" fill="currentColor"><path d="M12 20.5C7 16.5 3 13.2 3 9.3 3 6.4 5.2 4.5 7.7 4.5c1.7 0 3.3.9 4.3 2.4 1-1.5 2.6-2.4 4.3-2.4 2.5 0 4.7 1.9 4.7 4.8 0 3.9-4 7.2-9 11.2z"/></svg></span>{/snippet}
		{#snippet meta()}<strong>You</strong>{#if ready}<span>{songCount(rows.length)}</span>{/if}{/snippet}
	</CollectionHeader>

	{#if status}
		<section class="notice" role="alert">
			<p>{status}</p>
			{#if listing.requiresSignIn}<a class="pill" href="/login">Sign in</a>{/if}
			<button type="button" class="pill" onclick={() => void listing.refresh()}>Try again</button>
		</section>
	{:else if !ready || (resolving && rows.length === 0)}
		<p role="status" class="notice">Loading your Liked Songs…</p>
	{:else}
		{#if listing.account}
			<MoveFavorites account={listing.account} onmoved={() => void listing.refresh()}
				onSessionChanged={listing.sessionChanged} onVerificationSuspended={listing.suspendVerification} />
		{/if}
		{#if likes?.feedback}<p role="status" class="notice">{likes.feedback}</p>{/if}
		{#if lookupFailed}
			<p role="alert" class="notice">Some songs could not be loaded. <button type="button" class="pill" onclick={() => void listing.refresh()}>Try again</button></p>
		{/if}
		{#if liked.length === 0}
			<EmptyState icon="heart" title="Nothing liked yet" hint="Tap the heart beside a song to keep it here." action={{ label: 'Browse music', href: '/search' }} />
		{:else if rows.length === 0}
			<EmptyState icon="heart" title="Nothing to play here yet" hint="These songs aren’t on NNTune yet, and you’ve chosen to hide songs we don’t have." action={{ label: 'Change in Settings', href: '/settings' }} />
		{:else}
			<ActionRow
				canPlay={shown.some((row) => row.playable)} playLabel="Play Liked Songs" playing={playing && inList}
				onplay={() => void playRowCollection(player, shown, inList)} onpause={() => player.media.pauseCurrent()}
				onshuffle={() => void playRows(player, shuffled(shown))}
				menu={[
					{ label: 'Add all to queue', run: () => void addRowsToQueue(player, shown) },
					{ label: 'Make this a playlist', run: () => void playlistFromLiked(savedSongs(shown), listing.owner) }
				]}
				bind:query bind:sort bind:view sorts={sortChoices(rows)} />
			{#if shown.length === 0}
				<p class="notice">No songs match “{query}”.</p>
			{:else}
				{#snippet request(row: TrackRow)}
					{#if row.recordingMbid && row.releaseMbid}
						{@const song = { mbid: row.recordingMbid, release_mbid: row.releaseMbid, place: row.place }}
						{@const track = found.get(songKey(song))}
						{#if track && track.release_mbid === song.release_mbid}
							<RequestButton kind="recording" mbid={song.mbid} release={song.release_mbid} place={requestedPlace(song, track)} title={row.title} />
						{/if}
					{/if}
				{/snippet}
				<TrackTable {request} onradio={songRadio(player)}
					rows={shown} label="Liked Songs" {view} {playingId} {playing}
					onplay={(row) => void playRows(player, shown, row.id)}
					onqueue={(row) => void addRowsToQueue(player, [row])} oncopylink={(row) => void copyRowLink(player, row)}
					likes={(row) => (row.likeTargetId ? likes?.controlsForTarget(row.likeTargetId) : undefined)} />
			{/if}
		{/if}
	{/if}
</main>

<style>
	.liked-page { display: grid; align-content: start; gap: var(--nt-space-px-24); position: relative; }
	.tile { display: grid; place-items: center; inline-size: 100%; block-size: 100%; background: linear-gradient(135deg, #5b3df5, var(--nt-accent)); color: #fff; }
	.notice { margin: 0; color: var(--nt-fg-muted); }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); }
	.pill { display: inline-grid; align-items: center; min-block-size: var(--nt-control); padding: 0 var(--nt-space-px-24); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font: inherit; font-weight: var(--nt-weight-strong); text-decoration: none; cursor: pointer; }
	@container (width > 37.5rem) {
		.liked-page :global(.duration.ask .failure.earlier-request) { padding-block: var(--nt-space-px-4); }
	}
</style>
