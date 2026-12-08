<script module lang="ts">
	export type Tab = 'all' | 'songs' | 'artists' | 'albums';
</script>

<script lang="ts">
	import { artAt } from '../library/art.js';
	import { artistImagePath, type SearchResults } from './client.js';
	import MediaCard from './MediaCard.svelte';
	import Shelf from './Shelf.svelte';
	import TopResult from './TopResult.svelte';
	import TrackList from './TrackList.svelte';
	import type { CatalogueAlbum, CatalogueTrack } from './client.js';

	let { results, tab, tabHref, playingId, onplay }: {
		results: SearchResults; tab: Tab; tabHref: (tab: Tab) => string; playingId: string | null;
		onplay: (tracks: readonly CatalogueTrack[], index: number) => void;
	} = $props();

	const { artists, albums, tracks } = $derived(results);
	const query = $derived(results.query.toLowerCase());
	const top = $derived(
		artists.find((row) => row.name.toLowerCase() === query) ?? albums.find((row) => row.title.toLowerCase() === query) ?? artists[0] ?? albums[0]
	);
	const songs = $derived(tab === 'all' ? tracks.slice(0, 4) : tracks);
	const albumLines = (album: CatalogueAlbum) => [[album.year, album.artist].filter(Boolean).join(' · ')];
</script>

{#snippet artistCards()}
	{#each artists as artist (artist.mbid)}
		<MediaCard title={artist.name} lines={['Artist']} art={artistImagePath(artist.mbid, 250)} href={`/artist/${artist.mbid}`} round />
	{/each}
{/snippet}
{#snippet albumCards()}
	{#each albums as album (album.mbid)}
		<MediaCard title={album.title} lines={albumLines(album)} art={artAt(album.art_url, 250)} href={`/album/${album.mbid}`} />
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
				<TrackList label="Songs" tracks={songs} {playingId} onplay={(index) => onplay(songs, index)} />
			</div>
		{/if}
	</div>
	{#if artists.length}<Shelf title="Artists" href={tabHref('artists')}>{@render artistCards()}</Shelf>{/if}
	{#if albums.length}<Shelf title="Albums" href={tabHref('albums')}>{@render albumCards()}</Shelf>{/if}
{:else if tab === 'songs'}
	<TrackList label="Songs" tracks={songs} {playingId} onplay={(index) => onplay(songs, index)} />
{:else}
	<div class="grid">{@render (tab === 'artists' ? artistCards : albumCards)()}</div>
{/if}

<style>
	.lead { display: grid; gap: var(--nt-space-px-24); }
	h2 { margin: 0 0 var(--nt-space-px-8); font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, 11rem); gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
	@media (min-width: 56rem) { .lead { grid-template-columns: minmax(0, 2fr) minmax(0, 3fr); } }
</style>
