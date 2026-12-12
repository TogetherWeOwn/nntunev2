<script lang="ts">
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '../api/client.js';
	import { artAt } from '../library/art.js';
	import { saved } from '../library/saved.svelte.js';
	import Artwork from '../player/Artwork.svelte';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import { currentTrack } from '../player/queue.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { preferences } from '../settings/preferences.svelte.js';
	import { shareMenuAction } from '../share/shareActions.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import ActionRow from '../ui/ActionRow.svelte';
	import TrackTable from '../ui/TrackTable.svelte';
	import { cardId } from './artist-view.svelte.js';
	import { readAlbum, type AlbumDetail, type CatalogueAlbum } from './client.js';
	import { enqueueNext, enqueueTracks, firstPlayIndex, playId, playTracks } from './play.js';
	import { songRadio } from './radio-actions.js';
	import RequestButton from './RequestButton.svelte';
	import { albumRows, shareTrack } from './track-rows.js';

	let { album }: { album: CatalogueAlbum } = $props();
	const id = $derived(cardId(album));
	const player = getAppPlayer();
	const queue = player.queue;
	const playingId = $derived(currentTrack($queue)?.id);
	let detail = $state.raw<AlbumDetail>();
	let failure = $state<{ reference?: string }>();
	let retry = $state(0);
	const tracks = $derived(detail?.tracks.filter(track => preferences.explicit || !track.explicit) ?? []);
	const rows = $derived(albumRows(tracks));
	const playable = $derived(tracks.filter(track => track.available));
	const active = $derived(playable.some(track => playId(track) === playingId));
	const playing = $derived(active && (player.transportStatus === 'playing' || player.transportStatus === 'starting'));
	const count = $derived(detail?.versions.find(v => v.release_mbid === detail?.album.release_mbid)?.track_count ?? album.track_count ?? detail?.tracks.length);
	const cover = $derived(detail?.album.art_url ?? album.art_url);

	$effect(() => {
		void retry;
		const abort = new AbortController();
		detail = undefined;
		failure = undefined;
		readAlbum(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }), id, abort.signal, !catalogueVisibility.showUnavailable).then(
			(result) => { if (!abort.signal.aborted) detail = result; },
			(error) => { if (!abort.signal.aborted) failure = { reference: error instanceof ApiError ? error.requestId : undefined }; }
		);
		return () => abort.abort();
	});
</script>

<article>
	<div class="release">
		<a class="cover" href={`/album/${id}`} tabindex="-1" aria-hidden="true">
			<Artwork src={artAt(cover, 250)} sizes="8.5rem" class="image" />
		</a>
		<div class="info">
			<h2><a href={`/album/${id}`}>{album.title}</a></h2>
			<p>{[album.type, album.year, count === undefined ? null : `${count} ${count === 1 ? 'song' : 'songs'}`].filter(Boolean).join(' · ')}</p>
			{#if detail}
				<ActionRow {playing} canPlay={playable.length > 0} playLabel={`Play ${album.title}`}
					onplay={() => active ? void player.media.playCurrent() : void playTracks(player, tracks, firstPlayIndex(tracks))}
					onpause={() => player.media.pauseCurrent()}
					saved={saved.has('album', id)} saveLabel={`Save ${album.title}`}
					onsave={() => saved.toggle({ kind: 'album', id, title: album.title, subtitle: album.artist ?? '', artPath: cover })}
					menu={[
						...(playable.length ? [{ label: 'Add to queue', run: () => enqueueTracks(player, playable) }] : []),
						shareMenuAction({ kind: 'album', id, title: album.title })
					]} />
			{/if}
		</div>
	</div>
	{#if failure}
		<p role="alert">Songs couldn’t load. {#if failure.reference}<ErrorReference reference={failure.reference} />{/if}
			<button type="button" onclick={() => retry++}>Try again</button>
		</p>
	{:else if !detail}
		<div class="loading" role="status">Loading songs…</div>
	{:else if rows.length}
		<TrackTable {rows} showArt={false} label={`${album.title} tracks`} {playingId} {playing} onradio={songRadio(player)}
			onplay={(row) => void playTracks(player, tracks, rows.indexOf(row))}
			onplaynext={(row) => enqueueNext(player, [tracks[rows.indexOf(row)]!])}
			onqueue={(row) => enqueueTracks(player, [tracks[rows.indexOf(row)]!])}
			onshare={(row) => shareTrack(tracks[rows.indexOf(row)])}>
			{#snippet request(row)}
				{@const track = tracks[rows.indexOf(row)]}
				{#if track?.other_version && detail?.album.release_mbid}
					<RequestButton kind="release" mbid={detail.album.release_mbid} title={album.title} />
				{:else if track}
					<RequestButton kind="recording" mbid={track.mbid} title={track.title} />
				{/if}
			{/snippet}
		</TrackTable>
	{:else}
		<p>No songs to show with your current settings.</p>
	{/if}
</article>

<style>
	.release { display: flex; align-items: center; gap: var(--nt-space-px-24); margin: 0 var(--nt-space-px-32) var(--nt-space-px-24); }
	.cover { flex: none; inline-size: 8.5rem; aspect-ratio: 1; }
	.cover :global(.image) { display: block; inline-size: 100%; block-size: 100%; object-fit: cover; border-radius: var(--nt-radius-md); box-shadow: 0 8px 24px rgb(0 0 0 / 30%); }
	.info { min-inline-size: 0; }
	h2 { margin: 0; font-size: clamp(1.25rem, 3vw, 2rem); line-height: 1.15; letter-spacing: -0.035em; overflow-wrap: anywhere; }
	h2 a { color: inherit; text-decoration: none; }
	h2 a:hover { text-decoration: underline; }
	p, .loading { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); margin: var(--nt-space-px-12) 0; }
	.loading { min-block-size: 8rem; }
	.info :global(.actions) { min-block-size: var(--nt-control); gap: var(--nt-space-px-8); }
	.info :global(.actions button.play) { inline-size: var(--nt-control-sm); block-size: var(--nt-control-sm); }
	.info :global(.play svg) { width: 18px; height: 18px; }
	@media (width <= 40rem) {
		.release { margin-inline: 0; gap: var(--nt-space-px-16); }
		.cover { inline-size: 6rem; }
		p { margin-block: var(--nt-space-px-8); }
	}
</style>
