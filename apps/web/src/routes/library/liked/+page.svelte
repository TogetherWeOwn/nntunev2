<script lang="ts">
	import '#lib/design/signed-in.css';
	import { onMount } from 'svelte';
	import { shuffled } from '#lib/catalogue/play.js';
	import { rowsFromLibrary } from '#lib/library/library-rows.js';
	import { createLibraryListing } from '#lib/library/listing.svelte.js';
	import MoveFavorites from '#lib/library/MoveFavorites.svelte';
	import { addRowsToQueue, copyRowLink, playRows } from '#lib/library/play-rows.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import { currentTrack } from '#lib/player/queue.js';
	import ActionRow from '#lib/ui/ActionRow.svelte';
	import CollectionHeader from '#lib/ui/CollectionHeader.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import TrackTable from '#lib/ui/TrackTable.svelte';
	import { arrangeRows, songCount, sortChoices, type SortId, type TrackRow } from '#lib/ui/track-table.js';

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const playing = $derived(player.transportStatus === 'playing' || player.transportStatus === 'starting');
	const listing = createLibraryListing(player);
	onMount(() => listing.start());

	const likes = $derived(listing.likes);
	const ready = $derived(!!likes?.likes && !listing.loading && !listing.loadError && !listing.unavailable);

	// Hearts join the listing on the id they are stored under; a heart whose song is not in the
	// listing has nothing to show, so it stays out rather than appearing as an unknown track.
	const rows = $derived.by(() => {
		const byTarget = new Map(rowsFromLibrary(listing.items).flatMap((row) => (row.likeTargetId ? [[row.likeTargetId, row] as const] : [])));
		return (likes?.likes ?? []).flatMap((like): TrackRow[] => {
			const row = like.kind === 'track' ? byTarget.get(like.targetId) : undefined;
			if (!row || likes?.controls(row.id)?.liked === false) return [];
			return [{ ...row, key: `${row.key}:${like.targetId}`, addedAt: like.createdAt > 1e11 ? like.createdAt / 1000 : like.createdAt }];
		});
	});
	let query = $state('');
	let sort = $state<SortId>('custom');
	let view = $state<'list' | 'compact'>('list');
	const shown = $derived(arrangeRows(rows, { sort, query }));
	const inList = $derived(playingId !== null && rows.some((row) => row.id === playingId));
	const status = $derived(
		listing.requiresSignIn ? 'Sign in to see your Liked Songs.'
			: listing.unavailable ? 'Liked Songs are not available right now. Try again in a moment.'
			: (listing.loadError ?? likes?.feedback ?? '')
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
	{:else if !ready}
		<p role="status" class="notice">Loading your Liked Songs…</p>
	{:else}
		{#if listing.account}
			<MoveFavorites account={listing.account} onmoved={() => void listing.refresh()}
				onSessionChanged={listing.handleLocalAuthTransition} onVerificationSuspended={listing.suspendVerification} />
		{/if}
		{#if rows.length === 0}
			<EmptyState icon="heart" title="Songs you like will appear here" hint="Save songs by tapping the heart." action={{ label: 'Find songs', href: '/search' }} />
		{:else}
			<ActionRow
				playLabel="Play Liked Songs" playing={playing && inList}
				onplay={() => (inList ? void player.media.playCurrent() : void playRows(player, shown))} onpause={() => player.media.pauseCurrent()}
				onshuffle={() => void playRows(player, shuffled(shown))}
				menu={[{ label: 'Add all to queue', run: () => addRowsToQueue(player, shown) }]}
				bind:query bind:sort bind:view sorts={sortChoices(rows)} />
			{#if shown.length === 0}
				<p class="notice">No songs match “{query}”.</p>
			{:else}
				<TrackTable
					rows={shown} label="Liked Songs" {view} {playingId} {playing}
					onplay={(row) => void playRows(player, shown, row.id)}
					onqueue={(row) => addRowsToQueue(player, [row])} oncopylink={(row) => void copyRowLink(player, row)}
					likes={(row) => likes?.controls(row.id)} />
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
</style>
