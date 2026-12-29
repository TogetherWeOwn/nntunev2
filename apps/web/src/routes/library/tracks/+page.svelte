<script lang="ts">
	import '#lib/design/signed-in.css';
	import { onMount, tick } from 'svelte';
	import { afterNavigate } from '$app/navigation';
	import { page } from '$app/state';
	import { staleLabel } from '#lib/library/cache.js';
	import { createLibraryListing } from '#lib/library/listing.svelte.js';
	import { rowsFromLibrary } from '#lib/library/library-rows.js';
	import type { MenuAction } from '#lib/interactions/context-menu.js';
	import { SNOOZE_DAYS } from '#lib/library/taste.js';
	import { addRowsToQueue, copyRowLink, playableRow, playRowCollection, playRows } from '#lib/library/play-rows.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import { resolveShareTarget } from '#lib/player/shareTimestamp.js';
	import { addTrack, currentTrack, selectTrack } from '#lib/player/queue.js';
	import { shuffled } from '#lib/catalogue/play.js';
	import ActionRow from '#lib/ui/ActionRow.svelte';
	import CollectionHeader from '#lib/ui/CollectionHeader.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import { songRadio } from '#lib/catalogue/radio-actions.js';
	import TrackTable from '#lib/ui/TrackTable.svelte';
	import { arrangeRows, rowsSummary, sortChoices, type SortId } from '#lib/ui/track-table.js';

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const playing = $derived(player.transportStatus === 'playing' || player.transportStatus === 'starting');

	let highlightId = $state<string | null>(null);
	/** A link whose song is not in the list yet. Refresh looks for it again. */
	let pendingShare = $state.raw<{ restoredQueue: boolean } | null>(null);
	let handledSearch: string | null = null;
	let entryUrl: URL | undefined;

	const listing = createLibraryListing(player, {
		onLoaded: (restored) => applyShareLink(restored),
		onBoundary: () => {
			handledSearch = window.location.search;
			highlightId = null;
			pendingShare = null;
		}
	});

	const inList = $derived(playingId !== null && listing.items.some((item) => item.id === playingId));
	const rows = $derived(rowsFromLibrary(listing.ownedItems));
	let query = $state('');
	let sort = $state<SortId>('custom');
	let view = $state<'list' | 'compact'>('list');
	const shown = $derived(arrangeRows(rows, { sort, query }));
	const likes = $derived(listing.likes);

	const VIEW_KEY = 'nntune:density:v1';
	$effect(() => {
		try { window.localStorage.setItem(VIEW_KEY, view === 'compact' ? 'compact' : 'comfortable'); } catch {}
	});

	function applyShareLink(restoredQueue = false): void {
		if (!listing.alive || listing.loading || listing.loadError || listing.unavailable) return;
		const { pathname, search } = window.location;
		if (entryUrl && (entryUrl.pathname !== pathname || entryUrl.search !== search)) return;
		if (search !== handledSearch) {
			handledSearch = search;
			pendingShare = null;
		} else if (!pendingShare) return;
		const inputIsCurrent = () => listing.alive && handledSearch === search && window.location.search === search;
		const params = new URLSearchParams(search);
		if (!params.has('track') && !params.has('t')) {
			highlightId = null;
			return player.media.clearShareSeek();
		}
		const late = pendingShare;
		let intent = late ? null : player.media.beginShareInput();
		const target = resolveShareTarget({ track: params.get('track'), t: params.get('t') }, listing.items.map((item) => item.id));
		if (!target || params.getAll('track').length !== 1 || params.getAll('t').length !== 1) {
			pendingShare = late ?? { restoredQueue };
			highlightId = null;
			return;
		}
		pendingShare = null;
		if (player.claimShareEntry?.(late?.restoredQueue ?? restoredQueue) === false) return;
		const row = rows.find((candidate) => candidate.id === target.trackId);
		if (!row || !player.queue.hasLibraryTrack(row.id) || !inputIsCurrent()) return;
		highlightId = row.id;
		// A song found by Refresh opens only in an empty player. Otherwise the list just marks it.
		if (late && player.queue.snapshot.tracks.length > 0) return;
		intent ??= player.media.beginShareInput();
		player.media.clearShareSeek();
		const appended = addTrack(player.queue.snapshot, playableRow(player, row));
		if (!player.replaceQueue(selectTrack(appended, appended.tracks.findIndex((track) => track.id === row.id)))) return;
		const trySeek = player.media.captureShareSeek(intent, target, inputIsCurrent);
		if (trySeek) void tick().then(trySeek);
	}

	afterNavigate(() => {
		entryUrl = new URL(window.location.href);
		void tick().then(() => applyShareLink());
	});

	onMount(() => {
		try { view = window.localStorage.getItem(VIEW_KEY) === 'compact' ? 'compact' : 'list'; } catch {}
		return listing.start();
	});

	const ready = $derived(!listing.loading && !listing.loadError && !listing.unavailable && !listing.requiresSignIn);
	const status = $derived(
		listing.loadError ?? (listing.requiresSignIn ? 'Sign in to see what is new on NNTune.' : 'New songs are not available right now. Try again in a moment.')
	);

	function preferenceActions(id: string): MenuAction[] {
		const control = likes?.controls(id);
		if (!control?.taste) return [];
		const { set, saved } = control.taste;
		const choices = [['dislike', 'Dislike'], ['hide', 'Hide'], ['ban', 'Ban'], ['snooze', `Snooze for ${SNOOZE_DAYS} days`]] as const;
		const children: MenuAction[] = choices.map(([signal, label]) => ({ label, checked: saved === signal, run: () => void set(signal) }));
		if (saved) children.push({ label: 'Clear track preference', run: () => void set(null) });
		return [{ label: 'Track preferences', disabled: control.pending, ...(control.pending && { hint: 'Saving an account change…' }), children }];
	}

	function playAll(list = shown): void {
		void playRows(player, list);
	}
</script>

<svelte:head>
	<title>New on NNTune — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page library-page" id="main-content" aria-busy={listing.loading}>
	<CollectionHeader eyebrow="Playlist" title="New on NNTune" tint="var(--nt-accent)">
		{#snippet cover()}<span class="tile" aria-hidden="true">NN</span>{/snippet}
		{#snippet meta()}<strong>NNTune</strong>{#if ready}<span>{rowsSummary(rows)}</span>{/if}{/snippet}
	</CollectionHeader>

	{#if listing.loading && rows.length === 0}
		<p role="status" class="notice">Loading new songs…</p>
	{:else if !ready && rows.length === 0}
		<section class="notice">
			<p class="notice" role="alert">{status}</p>
			{#if listing.requiresSignIn}<a class="pill" href="/login">Sign in</a>{/if}
			<button type="button" class="pill" onclick={() => void listing.refresh()}>Retry</button>
		</section>
	{:else if rows.length === 0}
		<EmptyState icon="list-music" title="Nothing new yet" hint="New songs show up here as soon as they can play." action={{ label: 'Find songs', href: '/search' }} />
	{:else}
		{#if listing.loading}<p role="status" class="nt-visually-hidden">Loading new songs…</p>{/if}
		<ActionRow
			canPlay={shown.length > 0} playLabel="Play New on NNTune" playing={playing && inList}
			onplay={() => void playRowCollection(player, shown, inList)} onpause={() => player.media.pauseCurrent()}
			onshuffle={() => playAll(shuffled(shown))}
			menu={[
				{ label: 'Add all to queue', run: () => void addRowsToQueue(player, shown) },
				{ label: 'Refresh', disabled: listing.loading, run: () => void listing.refresh() }
			]}
			bind:query bind:sort bind:view sorts={sortChoices(rows)} />
		{#if listing.staleAt}
			<p class="notice stale" role="status">
				<span data-testid="library-stale-badge">{staleLabel(listing.staleAt)}</span>
				<button type="button" class="pill" disabled={listing.loading} onclick={() => void listing.refresh()}>Retry</button>
			</p>
		{/if}
		{#if pendingShare}
			<p data-testid="library-share-invalid" role="alert" class="notice">That link does not match a song here. Pick one from the list.</p>
		{/if}
		{#if listing.likes?.feedback}<p role="status" class="notice">{listing.likes.feedback}</p>{/if}
		{#if shown.length === 0}
			<p class="notice">No songs match “{query}”.</p>
		{:else}
			<TrackTable onradio={songRadio(player)}
				rows={shown} label="New on NNTune" {view} {playingId} {playing} {highlightId}
				listTestId="library-list" itemTestId="library-item"
				onplay={(row) => void playRows(player, shown, row.id)}
				onqueue={(row) => void addRowsToQueue(player, [row])} oncopylink={(row) => void copyRowLink(player, row)}
				likes={(row) => (row.likeTargetId ? likes?.controls(row.id) : undefined)} extraActions={(row) => preferenceActions(row.id)} />
		{/if}
	{/if}
</main>

<style>
	.library-page { display: grid; align-content: start; gap: var(--nt-space-px-24); position: relative; }
	.tile { display: grid; place-items: center; inline-size: 100%; block-size: 100%; background: linear-gradient(135deg, var(--nt-accent), color-mix(in srgb, var(--nt-accent) 40%, #6d28d9)); color: var(--nt-accent-fg); font-size: 4rem; font-weight: var(--nt-weight-display); letter-spacing: -0.05em; }
	.notice { margin: 0; color: var(--nt-fg-muted); }
	.stale { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-12); }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); }
	.pill { display: inline-grid; align-items: center; min-block-size: var(--nt-control); padding: 0 var(--nt-space-px-24); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font: inherit; font-weight: var(--nt-weight-strong); text-decoration: none; cursor: pointer; }
</style>
