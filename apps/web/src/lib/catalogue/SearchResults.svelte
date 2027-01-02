<script module lang="ts">
	export type Tab = 'all' | 'songs' | 'artists' | 'albums' | 'lyrics' | 'playlists';
</script>

<script lang="ts">
	import { artAt } from '../library/art.js';
	import type { PlaylistSummary } from '../api/playlist-client.js';
	import { artistImagePath, type SearchResults } from './client.js';
	import MediaCard from './MediaCard.svelte';
	import Shelf from './Shelf.svelte';
	import TopResult from './TopResult.svelte';
	import RequestButton from './RequestButton.svelte';
	import { playId, type OwnedTrack } from './play.js';
	import { catalogueRow } from './track-rows.js';
	import type { Owned } from '../listener/ownership.js';
	import TrackTable from '../ui/TrackTable.svelte';
	import type { TrackRow } from '../ui/track-table.js';
	import type { PickedId } from './ids.js';
	import type { CatalogueAlbum } from './client.js';

	let { results, lyrics = [], playlists = [], tab, tabHref, playingId, playing = false, onplay, onradio }: {
		results: SearchResults<OwnedTrack>; lyrics?: readonly OwnedTrack[]; playlists?: readonly PlaylistSummary[]; tab: Tab; tabHref: (tab: Tab) => string; playingId: string | null; playing?: boolean;
		onplay: (tracks: readonly OwnedTrack[], chosen: OwnedTrack | undefined, picked: PickedId) => void;
		onradio: (row: Owned<TrackRow>) => void;
	} = $props();

	const { artists, albums, tracks } = $derived(results);
	const query = $derived(results.query.toLowerCase());
	const top = $derived(
		artists.find((row) => row.name.toLowerCase() === query) ?? albums.find((row) => row.title.toLowerCase() === query) ?? artists[0] ?? albums[0]
	);
	const songs = $derived(tab === 'all' ? tracks.slice(0, 4) : tracks);
	const albumLines = (album: CatalogueAlbum) => [[album.year, album.artist].filter(Boolean).join(' · ')];
</script>

{#snippet requestSong(row: TrackRow)}
	{#if row.recordingMbid}<RequestButton kind="recording" mbid={row.recordingMbid} release={row.releaseMbid} place={row.place} title={row.title} />{/if}
{/snippet}
{#snippet songTable()}
	<TrackTable searchResults {onradio} rows={songs.map((track, index) => catalogueRow(track, index))} label="Songs" {playingId} {playing}
		onplay={(row) => onplay(songs, songs.find((track) => playId(track) === row.id), row.id)}>
		{#snippet request(row)}{@render requestSong(row)}{/snippet}
	</TrackTable>
{/snippet}
{#snippet lyricsTable()}
	<TrackTable searchResults {onradio} rows={lyrics.map((track, index) => catalogueRow(track, index))} label="Lyrics match" {playingId} {playing}
		onplay={(row) => onplay(lyrics, lyrics.find((track) => playId(track) === row.id), row.id)}>
		{#snippet request(row)}{@render requestSong(row)}{/snippet}
	</TrackTable>
{/snippet}
{#snippet playlistCards()}
	{#each playlists as playlist (playlist.id)}
		<MediaCard title={playlist.name} lines={[`${playlist.track_count} ${playlist.track_count === 1 ? 'song' : 'songs'}`]} art={playlist.cover_url} href={`/playlist/${encodeURIComponent(playlist.id)}`} />
	{/each}
{/snippet}
{#snippet artistCards()}
	{#each artists as artist (artist.mbid)}
		<MediaCard title={artist.name} lines={['Artist']} art={artistImagePath(artist.mbid, 250)} href={`/artist/${artist.mbid}`} round
			save={{ kind: 'artist', id: artist.mbid, title: artist.name, subtitle: 'Artist', artPath: artistImagePath(artist.mbid, 250) }} />
	{/each}
{/snippet}
{#snippet albumCards()}
	{#each albums as album (album.mbid)}
		<MediaCard title={album.title} lines={albumLines(album)} art={artAt(album.art_url, 250)} href={`/album/${album.mbid}`}
			save={{ kind: 'album', id: album.mbid, title: album.title, subtitle: album.artist ?? '', artPath: album.art_url }} />
	{/each}
{/snippet}

{#if tab === 'all'}
	<div class="lead">
		{#if top}
			<div role="group" aria-labelledby="top-result">
				<h2 id="top-result">Top result</h2>
				{#if 'name' in top}
					<TopResult title={top.name} label="Artist" art={artistImagePath(top.mbid, 500)} href={`/artist/${top.mbid}`} round />
				{:else}
					<TopResult title={top.title} label={['Album', top.artist].filter(Boolean).join(' · ')} art={top.art_url} href={`/album/${top.mbid}`} />
				{/if}
			</div>
		{/if}
		{#if songs.length}
			<div role="group" aria-labelledby="songs-result">
				<h2 id="songs-result">Songs</h2>
				{@render songTable()}
			</div>
		{/if}
	</div>
	{#if lyrics.length}
		<div role="group" aria-labelledby="lyrics-result">
			<header><h2 id="lyrics-result">Lyrics match</h2><a href={tabHref('lyrics')} aria-label="Show all lyrics matches">Show all</a></header>
			{@render lyricsTable()}
		</div>
	{/if}
	{#if playlists.length}<Shelf title="Playlists" href={tabHref('playlists')}>{@render playlistCards()}</Shelf>{/if}
	{#if artists.length}<Shelf title="Artists" href={tabHref('artists')}>{@render artistCards()}</Shelf>{/if}
	{#if albums.length}<Shelf title="Albums" href={tabHref('albums')}>{@render albumCards()}</Shelf>{/if}
{:else if tab === 'songs'}
	{@render songTable()}
{:else if tab === 'lyrics'}
	{@render lyricsTable()}
{:else}
	<div class="grid">{@render (tab === 'playlists' ? playlistCards : tab === 'artists' ? artistCards : albumCards)()}</div>
{/if}

<style>
	.lead { display: grid; gap: var(--nt-space-px-24); }
	h2 { margin: 0 0 var(--nt-space-px-8); font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	header { display: flex; align-items: baseline; justify-content: space-between; gap: var(--nt-space-px-16); }
	header h2 { margin: 0 0 var(--nt-space-px-8); }
	header a { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); text-decoration: none; }
	header a:hover { text-decoration: underline; }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, 11rem); gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
	@media (min-width: 56rem) { .lead { grid-template-columns: minmax(0, 2fr) minmax(0, 3fr); } }
</style>
