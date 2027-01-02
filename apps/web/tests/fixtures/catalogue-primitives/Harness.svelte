<script lang="ts">
	import { onMount } from 'svelte';
	import { artAt } from '../../../src/lib/library/art.js';
	import { artistImagePath, searchCatalogue, type SearchResults } from '../../../src/lib/catalogue/client.js';
	import { listener } from '../../../src/lib/listener/index.svelte.js';
	import MediaCard from '../../../src/lib/catalogue/MediaCard.svelte';
	import Shelf from '../../../src/lib/catalogue/Shelf.svelte';
	import TrackList from '../../../src/lib/catalogue/TrackList.svelte';

	let results = $state<SearchResults>();
	let played = $state('');
	onMount(() => {
		const controller = new AbortController();
		void (async () => {
			const owner = await listener.acquire(controller.signal);
			if (!owner || controller.signal.aborted) return;
			results = await searchCatalogue(owner, '', undefined, controller.signal);
		})();
		return () => controller.abort();
	});
</script>

<main class="nt-signed-page" style="padding: 24px; display: grid; gap: 32px;">
	{#if results}
		<Shelf title="Albums and singles" href="/search">
			{#each results.albums as album, index (album.mbid)}
				<MediaCard title={album.title} lines={[`${album.year ?? ''} · ${album.artist ?? ''}`]} art={artAt(album.art_url, 250)}
					href={`/album/${album.mbid}`} available={index % 4 !== 3} onplay={() => (played = album.title)}
					request={{ kind: 'release', mbid: album.release_mbid ?? album.mbid }} />
			{/each}
		</Shelf>
		<Shelf title="Popular artists">
			{#each results.artists as artist (artist.mbid)}
				<MediaCard title={artist.name} lines={['Artist']} art={artistImagePath(artist.mbid, 250)} href={`/artist/${artist.mbid}`} round onplay={() => (played = artist.name)} />
			{/each}
		</Shelf>
		<div>
			<h2>Popular tracks</h2>
			<TrackList label="Popular tracks" tracks={results.tracks.slice(0, 8)} playingId={results.tracks[1]?.mbid} onplay={(index) => (played = results!.tracks[index].title)} />
		</div>
		<p data-testid="played">{played}</p>
	{/if}
</main>
