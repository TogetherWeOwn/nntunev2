<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '../api/client.js';
	import { observeAccountSession } from '../auth-fence.js';
	import { artAt } from './art.js';
	import { readTracks, type CatalogueTrack } from '../catalogue/client.js';
	import { enqueueNext, enqueueTracks, firstPlayIndex, playId, playTracks, shuffled } from '../catalogue/play.js';
	import RequestButton from '../catalogue/RequestButton.svelte';
	import { catalogueRow, shareTrack } from '../catalogue/track-rows.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import Artwork from '../player/Artwork.svelte';
	import { currentTrack } from '../player/queue.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import EmptyState from '../ui/EmptyState.svelte';
	import TrackTable from '../ui/TrackTable.svelte';
	import { rowsSummary, type TrackRow } from '../ui/track-table.js';
	import { deletePlaylist, MAX_PLAYLIST_NAME, playlistById, removeFromPlaylist, renamePlaylist } from './playlists.js';
	import { saved } from './saved.svelte.js';

	let { id }: { id: string } = $props();
	type Status = { kind: 'loading' | 'ready' | 'signin' } | { kind: 'error'; reference?: string };
	let status = $state.raw<Status>({ kind: 'loading' });
	let resolved = $state.raw<ReadonlyMap<string, CatalogueTrack | null>>(new Map());
	let attempt = $state(0);
	let abort: AbortController | undefined;
	// Availability is per member, so the cache lives and dies with this visit.
	const cache = new Map<string, CatalogueTrack | null>();
	const account = observeAccountSession(() => { abort?.abort(); status = { kind: 'signin' }; });
	onMount(() => saved.sync());
	onDestroy(() => { abort?.abort(); account.dispose(); });

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const playlist = $derived(playlistById(id));
	const trackIds = $derived(playlist?.trackIds ?? []);
	const gone = (mbid: string): CatalogueTrack => ({
		mbid, title: 'Unavailable track', artist: null, artist_mbid: null, release_mbid: null, release: null, year: null,
		duration_ms: null, medium_no: null, track_no: null, art_url: null, available: false
	});
	const rows = $derived(trackIds.map((mbid) => resolved.get(mbid) ?? gone(mbid)));
	const open = $derived(rows.filter((track) => track.available));
	const covers = $derived([...new Set(rows.flatMap((track) => (track.art_url ? [track.art_url] : [])))].slice(0, 4));
	const tableRows = $derived(rows.map((track, index) => catalogueRow(track, index)));
	const trackOf = $derived(new Map(tableRows.map((row, index) => [row.key, rows[index]!])));
	const inPlaylist = $derived(open.some((track) => playId(track) === playingId));
	const playing = $derived(inPlaylist && (player.transportStatus === 'playing' || player.transportStatus === 'starting'));

	$effect(() => {
		const wanted = trackIds;
		void attempt;
		untrack(() => void load(wanted));
	});

	async function load(wanted: readonly string[]) {
		abort?.abort();
		if (wanted.every((mbid) => cache.has(mbid))) {
			resolved = new Map(cache);
			return void (status = { kind: 'ready' });
		}
		const { signal } = (abort = new AbortController());
		status = { kind: 'loading' };
		try {
			const owner = await account.capture();
			if (!owner) return void (status = { kind: 'error' });
			await readTracks(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), wanted, signal, cache);
			if (signal.aborted) return;
			resolved = new Map(cache);
			status = { kind: 'ready' };
		} catch (cause) {
			if (signal.aborted) return;
			status = cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	let renaming = $state(false);
	let nameInput = $state<HTMLInputElement>();
	let confirmDialog = $state<HTMLDialogElement>();
	$effect(() => { if (renaming) { nameInput?.focus(); nameInput?.select(); } });

	function commitName() {
		if (renaming && nameInput) renamePlaylist(id, nameInput.value);
		renaming = false;
	}
	function confirmDelete() {
		confirmDialog?.close();
		deletePlaylist(id);
		void goto('/library');
	}
</script>

<svelte:head><title>{playlist ? `${playlist.title} — NNTune` : 'Playlist — NNTune'}</title></svelte:head>
<main class="nt-workbench-page nt-signed-page playlist" id="main-content" aria-busy={status.kind === 'loading'}>
	{#if !playlist}
		<section class="notice">
			<h1>We couldn’t find that playlist</h1>
			<p>It may have been deleted, or it lives on another device. <a href="/library">Back to your library</a></p>
		</section>
	{:else}
		{#snippet collage()}<div class="collage">{#each covers as src (src)}<Artwork src={artAt(src, 250)} />{/each}</div>{/snippet}
		{#snippet rename()}
			<input class="rename" bind:this={nameInput} aria-label="Playlist name" value={playlist.title} maxlength={MAX_PLAYLIST_NAME}
				onblur={commitName} onkeydown={(event) => { if (event.key === 'Enter') commitName(); else if (event.key === 'Escape') renaming = false; }} />
		{/snippet}
		{#snippet meta()}<span>{rowsSummary(tableRows)}</span>{/snippet}
		{#snippet request(row: TrackRow)}
			{@const track = trackOf.get(row.key)}
			{#if track && resolved.get(track.mbid)}<RequestButton kind="recording" mbid={track.mbid} title={track.title} />{/if}
		{/snippet}
		<CollectionHeader eyebrow="Playlist" title={playlist.title} artUrl={covers[0] ?? null} cover={covers.length === 4 ? collage : undefined} name={renaming ? rename : undefined} {meta} />
		<ActionRow
			{playing} canPlay={open.length > 0} playLabel={open.length ? `Play ${playlist.title}` : 'Nothing to play yet'}
			onplay={() => (inPlaylist ? void player.media.playCurrent() : void playTracks(player, rows, firstPlayIndex(rows)))}
			onpause={() => player.media.pauseCurrent()}
			onshuffle={() => { const mixed = shuffled(open); void playTracks(player, mixed, firstPlayIndex(mixed)); }}
			menu={[
				{ label: 'Rename', run: () => (renaming = true) },
				{ label: 'Delete', destructive: true, run: () => confirmDialog?.showModal() }
			]}
		/>
		{#if status.kind === 'loading'}
			<div role="status"><span class="nt-visually-hidden">Loading tracks</span>{#each { length: Math.min(trackIds.length, 6) } as _}<i class="skeleton row"></i>{/each}</div>
		{:else if status.kind !== 'ready'}
			<section class="notice" role={status.kind === 'error' ? 'alert' : undefined}>
				{#if status.kind === 'signin'}
					<p>Sign in to see these tracks. <a href="/login">Sign in</a> and we will bring you back.</p>
				{:else if status.kind === 'error'}
					<p>The tracks didn’t load. Something went wrong on our side.</p>
					{#if status.reference}<p><ErrorReference reference={status.reference} /></p>{/if}
					<button type="button" onclick={() => attempt++}>Try again</button>
				{/if}
			</section>
		{:else if rows.length}
			<TrackTable
				rows={tableRows} label={`${playlist.title} tracks`} {playingId} {playing} {request}
				onplay={(row) => void playTracks(player, rows, rows.indexOf(trackOf.get(row.key)!))}
				onplaynext={(row) => enqueueNext(player, [trackOf.get(row.key)!])}
				onqueue={(row) => enqueueTracks(player, [trackOf.get(row.key)!])}
				onshare={(row) => shareTrack(trackOf.get(row.key))}
				extraActions={(row) => [{ label: 'Remove from this playlist', destructive: true, run: () => removeFromPlaylist(id, trackOf.get(row.key)!.mbid) }]}
			/>
		{:else}
			<EmptyState icon="list-music" title="Nothing here yet" hint="Find songs you like and add them to this playlist." action={{ label: 'Find music', href: '/search' }} />
		{/if}
		<dialog bind:this={confirmDialog} aria-labelledby="delete-playlist-title">
			<h2 id="delete-playlist-title">Delete “{playlist.title}”?</h2>
			<p>The playlist is removed from this device. The songs stay in the catalogue.</p>
			<div class="buttons">
				<button type="button" class="nt-button nt-button--ghost" onclick={() => confirmDialog?.close()}>Cancel</button>
				<button type="button" class="nt-button" onclick={confirmDelete}>Delete</button>
			</div>
		</dialog>
	{/if}
</main>

<style>
	main.playlist { max-inline-size: none; display: grid; align-content: start; gap: var(--nt-space-px-24); }
	.collage { display: grid; grid-template-columns: 1fr 1fr; }
	.collage :global(img) { inline-size: 100%; block-size: 100%; object-fit: cover; }
	input.rename { inline-size: 100%; font: inherit; letter-spacing: inherit; background: var(--nt-surface-tint); }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); margin: 0; padding: var(--nt-space-px-64) 0; border: 0; background: none; }
	.notice h1 { margin: 0; font-size: var(--nt-text-3xl); line-height: var(--nt-leading-3xl); }
	.notice p { margin: 0; color: var(--nt-fg-muted); }
	.skeleton { display: block; background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.row.skeleton { block-size: 3.5rem; margin-block-end: var(--nt-space-px-4); border-radius: var(--nt-radius-md); }
	@keyframes pulse { to { opacity: 0.55; } }
	dialog { inline-size: min(26rem, calc(100vw - 2rem)); padding: var(--nt-space-px-24); border: 0; border-radius: var(--nt-radius-dialog); background: var(--nt-bg-raised); color: var(--nt-fg); }
	dialog::backdrop { background: var(--nt-scrim); }
	dialog h2 { margin: 0 0 var(--nt-space-px-8); font-size: var(--nt-text-2xl); line-height: var(--nt-leading-base); }
	dialog p { margin: 0 0 var(--nt-space-px-24); color: var(--nt-fg-muted); }
	.buttons { display: flex; justify-content: flex-end; gap: var(--nt-space-px-8); }
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
