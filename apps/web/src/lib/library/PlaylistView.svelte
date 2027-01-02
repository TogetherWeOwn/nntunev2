<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, onMount, untrack } from 'svelte';
	import { afterNavigate, beforeNavigate } from '$app/navigation';
	import { navigating } from '$app/state';
	import { ApiError } from '../api/client.js';
	import type { PlaylistSummary } from '../api/playlist-client.js';
	import { observeAccountSession, type AccountSession } from '../auth-fence.js';
	import { artAt } from './art.js';
	import { readTracks, type CatalogueTrack, type ListedTrack } from '../catalogue/client.js';
	import { enhanceAction, playlistRadioAction, smartShuffleAction } from '../catalogue/radio-actions.js';
	import { enqueueNext, enqueueTracks, playAll, playId, playSong, playTracks, resumeTrack, shuffled } from '../catalogue/play.js';
	import RequestButton from '../catalogue/RequestButton.svelte';
	import { shareTrack } from '../catalogue/track-rows.js';
	import Icon from '../design/Icon.svelte';
	import type { MenuAction } from '../interactions/context-menu.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import Artwork from '../player/Artwork.svelte';
	import { currentTrack } from '../player/queue.js';
	import SignInPrompt from '../ui/SignInPrompt.svelte';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { pushToast } from '../shell/toasts.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import EmptyState from '../ui/EmptyState.svelte';
	import { songRadio } from '../catalogue/radio-actions.js';
	import TrackTable from '../ui/TrackTable.svelte';
	import { arrangeRows, rowsSummary, sortChoices, type PickedRow, type SortId, type TrackRow } from '../ui/track-table.js';
	import { memberPlaylists, type PlaylistRead } from './member-playlists.svelte.js';
	import { leaving, playlistActions, playlistHref } from './playlist-menu.js';
	import { tasteExclusions } from '../settings/taste-exclusions.svelte.js';
	import { preferences } from '../settings/preferences.svelte.js';
	import { playlistDialogs } from './playlist-dialogs.svelte.js';
	import { moved, trackRow, unavailable } from './playlist-rows.js';
	import RecommendedSongs from './RecommendedSongs.svelte';

	let { id }: { id: string } = $props();
	type Status = { kind: 'loading' | 'signin' | 'missing' } | { kind: 'ready'; session: AccountSession } | { kind: 'error'; reference?: string };
	let status = $state.raw<Status>({ kind: 'loading' });
	let read = $state.raw<PlaylistRead | null>(null);
	let resolved = $state.raw<ReadonlyMap<string, CatalogueTrack | null>>(new Map());
	let attempt = $state(0);
	let abort: AbortController | undefined;
	let recommended = $state.raw<ListedTrack[]>([]);
	let refreshing = $state(false);
	let query = $state('');
	let sort = $state<SortId>('custom');
	let view = $state<'list' | 'compact'>('list');
	const cache = new Map<string, CatalogueTrack | null>();
	const account = observeAccountSession(() => { abort?.abort(); read = null; status = { kind: 'signin' }; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const own = $derived(read?.own === true);
	const playlist = $derived<PlaylistSummary | undefined>(own ? memberPlaylists.get(id) ?? read?.playlist : read?.playlist);
	const trackIds = $derived((own ? memberPlaylists.tracksOf(id) : read?.playlist.track_mbids) ?? []);
	const entries = $derived(trackIds.map((mbid) => resolved.get(mbid) ?? unavailable(mbid)));
	const rows = $derived(entries.map(trackRow));
	const arranged = $derived(arrangeRows(rows, { sort, query }));
	const tracksByKey = $derived(new Map(entries.map((track) => [track.mbid, track])));
	const shown = $derived<ListedTrack[]>(arranged.map((row) => tracksByKey.get(row.key)!));
	const playable = $derived(shown.filter(preferences.allows).filter((track) => track.available));
	const inPlaylist = $derived(playable.some((track) => playId(track) === playingId));
	const playing = $derived(inPlaylist && (player.transportStatus === 'playing' || player.transportStatus === 'starting'));
	const reorderable = $derived(own && sort === 'custom' && !query.trim() && rows.length > 1);
	const covers = $derived([...new Set(entries.flatMap((track) => (track.art_url ? [track.art_url] : [])))].slice(0, 4));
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
		void memberPlaylists.load();
		void tasteExclusions.load();
		return () => { leaving.wait = undefined; settle(); };
	});

	$effect(() => {
		const wanted = id;
		void attempt;
		untrack(() => void open(wanted));
	});

	$effect(() => {
		if (own && status.kind === 'ready' && memberPlaylists.tracksOf(id) === undefined) {
			// The store can clear before this view receives the same account change.
			if (status.session.isCurrent()) untrack(() => attempt++);
			else account.prepare();
		}
	});

	$effect(() => {
		const missing = trackIds.filter((mbid) => !cache.has(mbid));
		if (status.kind === 'ready' && missing.length) untrack(() => void resolve(missing));
	});

	async function resolve(wanted: readonly string[]) {
		try {
			const { signal } = abort ?? new AbortController();
			const api = await memberPlaylists.client();
			await readTracks(api, wanted, signal, cache);
			if (signal.aborted) return;
			resolved = new Map(cache);
		} catch {}
	}

	/** Another tab can change the account while this playlist stays open. The press then plays nothing and opens the playlist for the new listener. */
	function act(run: (session: AccountSession) => unknown) {
		if (status.kind !== 'ready') return;
		if (status.session.isCurrent()) void run(status.session);
		else attempt++;
	}

	async function open(wanted: string) {
		account.prepare();
		abort?.abort();
		const { signal } = (abort = new AbortController());
		status = { kind: 'loading' };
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
			await readTracks(api, found.playlist.track_mbids, signal, cache);
			if (signal.aborted) return;
			resolved = new Map(cache);
			status = { kind: 'ready', session: owner };
			if (found.own) void recommend();
		} catch (cause) {
			if (signal.aborted) return;
			status = cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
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
		recommended = recommended.filter(({ mbid }) => mbid !== track.mbid);
		void memberPlaylists.add(id, [track.mbid]);
	}

	const removeFromPlaylist = (mbid: string) => memberPlaylists.removeTrack(id, mbid);

	function move(from: number, to: number) {
		void memberPlaylists.reorderTracks(id, moved(trackIds, from, to));
	}

	function playFrom(row: PickedRow, session: AccountSession) {
		const chosen = tracksByKey.get(row.key)!;
		const queue = shown.filter((track): track is CatalogueTrack => track === chosen || preferences.allows(track));
		return playTracks(player, queue, chosen, row.id, session);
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
	const radio = $derived<MenuAction[]>(playlist && playable.length && status.kind === 'ready'
		? [smartShuffleAction(player, playable, status.session), playlistRadioAction(player, playable.map((track) => track.mbid), playlist.name, status.session)]
			.map(({ label, run }) => ({ label, run: () => act(run) })) : []);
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
			{#if resolved.get(row.key)}<RequestButton kind="recording" mbid={row.key} title={row.title} />{/if}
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
		{#snippet enhance()}<button type="button" class="pill" disabled={!trackIds.length} onclick={enhanceAction(id).run}>Enhance</button>{/snippet}
		<ActionRow {playing} canPlay={status.kind === 'ready' && playable.length > 0} playLabel={`Play ${playlist.name}`} {menu} extra={own ? enhance : undefined}
			onplay={() => act((session) => (inPlaylist ? resumeTrack(player, session) : playAll(player, playable, undefined, session)))}
			onpause={() => player.media.pauseCurrent()}
			onshuffle={() => act((session) => playAll(player, shuffled(playable), undefined, session))}
			bind:query bind:sort bind:view sorts={rows.length ? sortChoices(rows) : undefined} />
		{#if status.kind === 'loading'}
			<div role="status"><span class="nt-visually-hidden">Loading tracks</span>{#each { length: Math.min(trackIds.length || 3, 6) } as _}<i class="skeleton row"></i>{/each}</div>
		{:else if rows.length}
			<TrackTable onradio={(row) => act((session) => songRadio(player, session)(row))} rows={arranged} label={`${playlist.name} tracks`} {playingId} {playing} {view} {request} onplay={(row) => act((session) => playFrom(row, session))}
				onplaynext={(row) => act((session) => enqueueNext(player, [tracksByKey.get(row.key)!], session))}
				onqueue={(row) => act((session) => enqueueTracks(player, [tracksByKey.get(row.key)!], undefined, session))}
				onshare={(row) => shareTrack(tracksByKey.get(row.key))}
				onmove={reorderable ? move : undefined}
				extraActions={own ? (row) => [{ label: 'Remove from this playlist', destructive: true, run: () => void removeFromPlaylist(row.mbid ?? row.id) }] : undefined} />
		{:else if own}
			<EmptyState icon="list-music" title="Let’s find something for your playlist" hint="Search for songs to add, or pick from the recommended songs below." action={{ label: 'Find songs', href: '/search' }} />
		{:else}
			<EmptyState icon="list-music" title="Nothing here yet" hint="This playlist has no songs." />
		{/if}
		{#if own && status.kind === 'ready'}
			<RecommendedSongs tracks={recommended.filter(preferences.allows)} onadd={addRecommended} onrefresh={() => void recommend()} {refreshing}
				onplay={(track) => act((session) => playSong(player, track, session))} />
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
