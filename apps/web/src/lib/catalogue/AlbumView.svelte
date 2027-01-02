<script lang="ts">
	import '../design/signed-in.css';
	import { goto } from '$app/navigation';
	import { openedBy } from '../interactions/opened-by.js';
	import { artAt, artUrl } from '../library/art.js';
	import { rowSelection } from '../library/playlist-rows.js';
	import { saved } from '../library/saved.svelte.js';
	import { listener, ownerOfItem, useListenerLoad } from '../listener/index.svelte.js';
	import { createSongLikes } from '../library/song-likes.svelte.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import Artwork from '../player/Artwork.svelte';
	import { currentTrack } from '../player/queue.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { preferences } from '../settings/preferences.svelte.js';
	import SignInPrompt from '../ui/SignInPrompt.svelte';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { shareMenuAction } from '../share/shareActions.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import TrackTable from '../ui/TrackTable.svelte';
	import { arrangeRows, rowsSummary, sortChoices, type SortId, type TrackRow } from '../ui/track-table.js';
	import { artistImagePath, isMbid, readAlbum, readArtist, type AlbumDetail, type AlbumVersion, type CatalogueAlbum } from './client.js';
	import MediaCard from './MediaCard.svelte';
	import { enqueueNext, enqueueTracks, playAll, playCollection, playId, playTracks, shuffled } from './play.js';
	import { cardId, saveIds } from './artist-view.svelte.js';
	import { togglePublicSave } from './public-save.js';
	import { albumSeed, radioAction, songRadio } from './radio-actions.js';
	import RequestButton from './RequestButton.svelte';
	import Shelf from './Shelf.svelte';
	import { albumRows, albumTrackRequest, shareTrack } from './track-rows.js';

	let { mbid }: { mbid: string } = $props();
	let cards = $state.raw<CatalogueAlbum[]>([]);
	let cardsRead: Promise<CatalogueAlbum[]> | undefined;
	let query = $state('');
	let sort = $state<SortId>('custom');
	let layout = $state<'list' | 'compact'>('list');

	const albumLoad = useListenerLoad(
		() => ({ id: mbid, version: catalogueVisibility.version }),
		async (owner, { id }, signal) => {
			cards = [];
			cardsRead = undefined;
			query = '';
			sort = 'custom';
			const playableOnly = await catalogueVisibility.playableOnly();
			if (signal.aborted) return undefined;
			const detail = await readAlbum(owner, id, signal, playableOnly);
			if (signal.aborted) return undefined;
			const { album } = detail;
			if (album.artist_mbid) {
				// A pending save still needs the edition after the listener navigates away.
				cardsRead = readArtist(owner, album.artist_mbid, AbortSignal.timeout(30_000), playableOnly).then((artist) => artist.albums, () => []);
				void cardsRead.then((found) => { if (!signal.aborted && owner.isCurrent()) cards = found; });
			}
			return detail;
		},
		{ missingOn404: true, skip: ({ id }) => (!isMbid(id) ? 'missing' : false) }
	);
	const songLikes = createSongLikes();

	$effect(() => {
		void mbid;
		void listener.revision;
		cards = [];
		cardsRead = undefined;
		query = '';
		sort = 'custom';
	});

	const view = $derived(albumLoad.view);
	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const data = $derived(view.kind === 'ready' ? view.data : null);
	const tracks = $derived(data?.tracks.filter(preferences.allows) ?? []);
	const open = $derived(tracks.filter((track) => track.available));
	const rows = $derived(albumRows(tracks, data?.album.release_mbid));
	const trackOf = $derived(new Map(rows.map((row, index) => [row.key, tracks[index]!])));
	const sorts = $derived(sortChoices(rows).filter((id) => id !== 'album'));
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
	const versionLines = (v: AlbumVersion) => [[v.year, songs(v.track_count)].filter(Boolean).join(' · '), v.countries.join(', ')].filter(Boolean);
	async function toggleSaveAlbum(album: AlbumDetail['album']) {
		const id = pageId(album), release = mbid;
		const owner = ownerOfItem(album);
		const wasSaved = saved.has('album', savedId(id, cards));
		const asPresser = openedBy();
		const from = (await cardsRead) ?? cards;
		const { title, art_url } = cardFor(id, from) ?? album;
		await asPresser(() => void togglePublicSave({
			owner,
			wasSaved,
			target: { kind: 'album', ...savedIds(id, from), title, subtitle: album.artist ?? '', artPath: art_url },
			revalidate: async (nextOwner) => {
				const playableOnly = await catalogueVisibility.playableOnly();
				if (!nextOwner.isCurrent()) return null;
				const fresh = await readAlbum(nextOwner, release, nextOwner.signal, playableOnly);
				if (!nextOwner.isCurrent()) return null;
				return { kind: 'album', id: pageId(fresh.album), title: fresh.album.title, subtitle: fresh.album.artist ?? '', artPath: fresh.album.art_url };
			}
		}));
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
			onplay={() => void playCollection(player, order.length ? order : open, inAlbum)} onpause={() => player.media.pauseCurrent()}
			onshuffle={() => void playAll(player, shuffled(open))}
			saved={saved.has('album', savedId(pageId(album), cards))} saveLabel="Save to Your Library"
			onsave={() => void toggleSaveAlbum(album)}
			menu={[
				...(open.length ? [{ label: 'Add to queue', run: () => void enqueueTracks(player, open) }] : []),
				...(album.artist_mbid ? [{ label: 'Go to artist', run: () => void goto(`/artist/${album.artist_mbid}`) }] : []),
				...(open.length ? [radioAction(player, 'Go to album radio', [albumSeed(album)], album.title)] : []),
				shareMenuAction({ kind: 'album', id: pageId(album), title: album.title, ...(album.artist && { subtitle: album.artist }), ...(album.art_url && { artUrl: album.art_url }) })
			]}
			{sorts} bind:query bind:sort bind:view={layout}
		/>
		{#snippet request(row: TrackRow)}
			{@const track = trackOf.get(row.key)}
			{#if track}
				{@const song = rowSelection({ ...track, release_mbid: track.release_mbid ?? album.release_mbid })}
				{@const target = albumTrackRequest(data, track)}
				<RequestButton {...target} {...(target.kind === 'recording' ? { mbid: song.mbid, release: song.releaseMbid, place: song.place } : {})} />
			{/if}
		{/snippet}
		{#if tracks.length || catalogueVisibility.showUnavailable}
			{#if shown.length || !query}
				<TrackTable onradio={songRadio(player)}
					rows={shown} label={`${album.title} tracks`} view={layout} {playingId} {playing} {request}
					likes={(row) => (row.playable ? songLikes.controls(row.recordingMbid, row.id) : undefined)}
					onplay={(row) => void playTracks(player, order, trackOf.get(row.key), row.id)}
					onplaynext={(row) => void enqueueNext(player, [trackOf.get(row.key)!])}
					onqueue={(row) => void enqueueTracks(player, [trackOf.get(row.key)!])}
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
				<p>Albums are for members. <SignInPrompt /></p>
			{:else if view.kind === 'missing'}
				<h1>We couldn’t find that album</h1>
				<p>It may have moved, or the link is out of date. <a href="/home">Back to home</a></p>
			{:else if view.kind === 'error'}
				<h1>This album didn’t load</h1>
				<p>Something went wrong on our side.</p>
				{#if view.reference}<p><ErrorReference reference={view.reference} /></p>{/if}
				<button type="button" onclick={albumLoad.retry}>Try again</button>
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
