<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { goto } from '$app/navigation';
	import { ApiClient, ApiError } from '../api/client.js';
	import { AUTH_LOCK, observeAccountSession, type AccountSession } from '../auth-fence.js';
	import { openedBy } from '../interactions/opened-by.js';
	import { artAt, artUrl } from '../library/art.js';
	import { saved } from '../library/saved.svelte.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import Artwork from '../player/Artwork.svelte';
	import { currentTrack } from '../player/queue.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { preferences } from '../settings/preferences.svelte.js';
	import { page } from '$app/state';
	import { signInHref } from '../return-path.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { shareMenuAction } from '../share/shareActions.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import { openRadio, songRadio } from './radio-actions.js';
	import TrackTable from '../ui/TrackTable.svelte';
	import { arrangeRows, rowsSummary, sortChoices, type SortId, type TrackRow } from '../ui/track-table.js';
	import { artistImagePath, readAlbum, readArtist, type AlbumDetail, type AlbumVersion, type CatalogueAlbum } from './client.js';
	import { cardId, saveIds } from './artist-view.svelte.js';
	import MediaCard from './MediaCard.svelte';
	import { enqueueNext, enqueueTracks, playAll, playId, playTracks, resumeTrack, shuffled } from './play.js';
	import RequestButton from './RequestButton.svelte';
	import Shelf from './Shelf.svelte';
	import { albumRows, albumTrackRequest, shareTrack } from './track-rows.js';

	let { mbid }: { mbid: string } = $props();
	type View = { kind: 'loading' | 'signin' | 'missing' } | { kind: 'ready'; data: AlbumDetail; session: AccountSession } | { kind: 'error'; reference?: string };
	let view = $state.raw<View>({ kind: 'loading' });
	let cards = $state.raw<CatalogueAlbum[]>([]);
	let cardsRead: Promise<CatalogueAlbum[]> | undefined;
	let attempt = $state(0);
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); attempt++; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const data = $derived(view.kind === 'ready' ? view.data : null);
	const tracks = $derived(data?.tracks.filter(preferences.allows) ?? []);
	const open = $derived(tracks.filter((track) => track.available));
	const rows = $derived(albumRows(tracks));
	const trackOf = $derived(new Map(rows.map((row, index) => [row.key, tracks[index]!])));
	const sorts = $derived(sortChoices(rows).filter((id) => id !== 'album'));
	let query = $state('');
	let sort = $state<SortId>('custom');
	let layout = $state<'list' | 'compact'>('list');
	const shown = $derived(arrangeRows(rows, { sort, query }));
	const inAlbum = $derived(open.some((track) => playId(track) === playingId));
	const playing = $derived(inAlbum && (player.transportStatus === 'playing' || player.transportStatus === 'starting'));
	const order = $derived(shown.map((row) => trackOf.get(row.key)!));
	const songs = (n: number) => `${n} ${n === 1 ? 'song' : 'songs'}`;
	const pageId = (album: AlbumDetail['album']) => (mbid.toLowerCase() === album.mbid ? album.mbid : (album.release_mbid ?? album.mbid));
	const cardFor = (id: string, from: readonly CatalogueAlbum[]) =>
		from.find((other) => cardId(other) === id) ?? from.find((other) => other.release_mbid === id);
	// The artist page's card for this link and this page are one library entry.
	const savedIds = (id: string, from: readonly CatalogueAlbum[]) => {
		const card = cardFor(id, from);
		return card ? saveIds(card) : { id };
	};
	const savedId = (id: string, from: readonly CatalogueAlbum[]) => savedIds(id, from).id;
	const more = $derived.by(() => {
		const seen = new Set([data?.album.mbid]);
		return cards.filter((other) => !seen.has(other.mbid) && seen.add(other.mbid)).slice(0, 12);
	});
	async function save(album: AlbumDetail['album']) {
		const link = pageId(album), asPresser = openedBy();
		const keep = !saved.has('album', savedId(link, cards));
		const from = (await cardsRead) || cards;
		// Another account may have signed in while this waited, also in a way that this tab has not heard of.
		await asPresser(() => {
			const ids = savedIds(link, from);
			if (saved.has('album', ids.id) === keep) return;
			const { title, art_url } = cardFor(link, from) ?? album;
			saved.toggle({ kind: 'album', ...ids, title, subtitle: album.artist ?? '', artPath: art_url });
		});
	}
	const versionLines = (v: AlbumVersion) => [[v.year, songs(v.track_count)].filter(Boolean).join(' · '), v.countries.join(', ')].filter(Boolean);

	$effect(() => {
		const id = mbid;
		void attempt;
		void catalogueVisibility.version;
		untrack(() => void load(id));
	});

	/** Another tab can change the account while this album stays open. The press then plays nothing and loads the album for the new listener. */
	function act(run: (session: AccountSession) => unknown) {
		if (view.kind !== 'ready') return;
		if (view.session.isCurrent()) void run(view.session);
		else attempt++;
	}

	async function load(id: string) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		view = { kind: 'loading' };
		cards = [];
		cardsRead = undefined;
		query = '';
		sort = 'custom';
		try {
			// A sign-in in any tab holds this lock, so this waits for the account it leaves.
			await navigator.locks?.request(AUTH_LOCK, { mode: 'shared', signal }, () => {});
			const owner = await account.capture();
			if (signal.aborted) return;
			if (!owner) return void (view = { kind: 'error' });
			const playableOnly = await catalogueVisibility.playableOnly();
			if (signal.aborted) return;
			const client = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } });
			const detail = await readAlbum(client, id, signal, playableOnly);
			if (signal.aborted) return;
			view = { kind: 'ready', data: detail, session: owner };
			const { album } = detail;
			if (album.artist_mbid) {
				// A save waits for this, even one made just before leaving the page.
				cardsRead = readArtist(client, album.artist_mbid, AbortSignal.timeout(30_000), playableOnly).then((artist) => artist.albums, () => []);
				void cardsRead.then((found) => { if (!signal.aborted) cards = found; });
			}
		} catch (cause) {
			if (signal.aborted) return;
			if (cause instanceof ApiError && cause.status === 401) view = { kind: 'signin' };
			else if (cause instanceof ApiError && cause.status === 404) view = { kind: 'missing' };
			else if (cause instanceof TypeError && cause.message.startsWith('Invalid')) view = { kind: 'missing' };
			else view = { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}
</script>

<svelte:head>
	<title>{view.kind === 'ready' ? `${view.data.album.title} — NNTune` : 'Album — NNTune'}</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page album" id="main-content" aria-busy={view.kind === 'loading'}>
	{#if data}
		{@const { album } = data}
		<CollectionHeader eyebrow={album.type ?? 'Album'} title={album.title} artUrl={album.art_url}>
			{#snippet meta()}
				{#if album.artist}
					<span class="by">
						{#if album.artist_mbid}
							<Artwork src={artistImagePath(album.artist_mbid, 250)} class="avatar" />
							<a href={`/artist/${album.artist_mbid}`}>{album.artist}</a>
						{:else}<strong>{album.artist}</strong>{/if}
					</span>
				{/if}
				{#if album.year}<span>{album.year}</span>{/if}
				<span>{rowsSummary(rows)}</span>
			{/snippet}
		</CollectionHeader>
		{#snippet requestAlbum()}<RequestButton kind="release" mbid={album.release_mbid!} title={album.title} label="Request album" />{/snippet}
		<ActionRow
			{playing} canPlay={open.length > 0} playLabel={open.length ? `Play ${album.title}` : 'Nothing to play yet'}
			lead={!open.length && album.release_mbid && catalogueVisibility.showUnavailable ? requestAlbum : undefined}
			onplay={() => act((session) => (inAlbum ? resumeTrack(player, session) : playAll(player, order, undefined, session)))} onpause={() => player.media.pauseCurrent()}
			onshuffle={() => act((session) => playAll(player, shuffled(open), undefined, session))}
			saved={saved.has('album', savedId(pageId(album), cards))} saveLabel="Save to Your Library" onsave={() => act(() => save(album))}
			menu={[
				...(open.length ? [{ label: 'Add to queue', run: () => act((session) => enqueueTracks(player, open, undefined, session)) }] : []),
				...(album.artist_mbid ? [{ label: 'Go to artist', run: () => void goto(`/artist/${album.artist_mbid}`) }] : []),
				...(open.length ? [{ label: 'Go to album radio', run: () => act((session) => openRadio(player, [{ kind: 'album', mbid: album.mbid }], album.title, session)) }] : []),
				shareMenuAction({ kind: 'album', id: pageId(album), title: album.title, ...(album.artist && { subtitle: album.artist }), ...(album.art_url && { artUrl: album.art_url }) })
			]}
			{sorts} bind:query bind:sort bind:view={layout}
		/>
		{#snippet request(row: TrackRow)}
			{@const track = trackOf.get(row.key)}
			{#if track}<RequestButton {...albumTrackRequest(data, track)} />{/if}
		{/snippet}
		{#if tracks.length || catalogueVisibility.showUnavailable}
			{#if shown.length || !query}
				<TrackTable onradio={(row) => act((session) => songRadio(player, session)(row))}
					rows={shown} label={`${album.title} tracks`} view={layout} {playingId} {playing} {request}
					onplay={(row) => act((session) => playTracks(player, order, trackOf.get(row.key), row.id, session))}
					onplaynext={(row) => act((session) => enqueueNext(player, [trackOf.get(row.key)!], session))}
					onqueue={(row) => act((session) => enqueueTracks(player, [trackOf.get(row.key)!], undefined, session))}
					onshare={(row) => shareTrack(trackOf.get(row.key))}
				/>
			{:else}
				<p class="empty">No songs match “{query}”.</p>
			{/if}
		{:else}
			<p class="empty">Nothing to play from this album yet. <a href="/settings">Show songs we don’t have yet</a></p>
		{/if}
		{#await import('./TrackCredits.svelte') then { default: Credits }}<Credits footer mbid={album.release_mbid ?? album.mbid} />{/await}
		{@const others = data.versions.filter((v) => v.release_mbid !== album.release_mbid)}
		{#if others.length}
			<Shelf title="Other versions">
				{#each others as other (other.release_mbid)}
					<MediaCard
						title={other.title} lines={versionLines(other)} art={artUrl('release', other.release_mbid, 250)} href={`/album/${other.release_mbid}`}
						available={other.playable_count > 0} request={other.playable_count ? undefined : { kind: 'release', mbid: other.release_mbid }}
					/>
				{/each}
			</Shelf>
		{/if}
		{#if more.length}
			<Shelf title={`More by ${album.artist}`} href={`/artist/${album.artist_mbid}/discography`}>
				{#each more as other (other.mbid)}
					<MediaCard title={other.title} lines={[[other.year, other.type].filter(Boolean).join(' · ')]} art={artAt(other.art_url, 250)} href={`/album/${cardId(other)}`} />
				{/each}
			</Shelf>
		{/if}
	{:else if view.kind === 'loading'}
		<div class="hero" role="status"><span class="nt-visually-hidden">Loading album</span><div class="cover skeleton"></div><div class="head"><i class="skeleton line short"></i><i class="skeleton line"></i></div></div>
		<i class="skeleton play"></i>
		{#each { length: 6 } as _}<i class="skeleton row"></i>{/each}
	{:else}
		<section class="notice" role={view.kind === 'error' ? 'alert' : undefined}>
			{#if view.kind === 'signin'}
				<h1>Sign in to see this album</h1>
				<p>Albums are for members. <a href={signInHref(page.url)}>Sign in</a> and we will bring you back.</p>
			{:else if view.kind === 'missing'}
				<h1>We couldn’t find that album</h1>
				<p>It may have moved, or the link is out of date. <a href="/home">Back to home</a></p>
			{:else if view.kind === 'error'}
				<h1>This album didn’t load</h1>
				<p>Something went wrong on our side.</p>
				{#if view.reference}<p><ErrorReference reference={view.reference} /></p>{/if}
				<button type="button" onclick={() => attempt++}>Try again</button>
			{/if}
		</section>
	{/if}
</main>

<style>
	main.album { max-inline-size: none; display: grid; align-content: start; gap: var(--nt-space-px-24); }
	.by { display: inline-flex; align-items: center; gap: var(--nt-space-px-8); }
	.by :global(.avatar) { inline-size: 1.5rem; block-size: 1.5rem; border-radius: 50%; object-fit: cover; }
	.empty { margin: 0; color: var(--nt-fg-muted); }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); margin: 0; padding: var(--nt-space-px-64) 0; border: 0; background: none; }
	.notice h1 { font-size: var(--nt-text-3xl); line-height: var(--nt-leading-3xl); }
	.notice p { margin: 0; color: var(--nt-fg-muted); }
	.hero { display: grid; grid-template-columns: 14.5rem 1fr; align-items: end; gap: var(--nt-space-px-24); }
	.head { display: grid; gap: var(--nt-space-px-8); min-inline-size: 0; }
	.skeleton { display: block; background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.cover.skeleton { inline-size: 14.5rem; aspect-ratio: 1; border-radius: var(--nt-radius-sm); }
	.line { inline-size: 60%; block-size: 3rem; border-radius: var(--nt-radius-sm); }
	.line.short { inline-size: 5rem; block-size: 1rem; }
	.play.skeleton { inline-size: var(--nt-control-lg); block-size: var(--nt-control-lg); border-radius: 50%; }
	.row.skeleton { block-size: 3.5rem; border-radius: var(--nt-radius-md); }
	@keyframes pulse { to { opacity: 0.55; } }
	@media (max-width: 40rem) {
		.hero { grid-template-columns: 1fr; justify-items: center; }
		.cover.skeleton { inline-size: min(14.5rem, 62vw); }
		.head { justify-self: stretch; }
	}
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
