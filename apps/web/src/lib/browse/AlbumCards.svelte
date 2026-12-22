<script lang="ts">
	import MediaCard from '../catalogue/MediaCard.svelte';
	import type { ChartAlbum } from '../catalogue/client.js';
	import { artAt } from '../library/art.js';

	let { items }: { items: readonly ChartAlbum[] } = $props();
	const plays = (count: number) => `${count.toLocaleString()} ${count === 1 ? 'play' : 'plays'}`;
</script>

{#each items as { rank, plays: count, album } (album.mbid)}
	<MediaCard title={album.title} lines={[album.artist ?? 'Album', `#${rank} · ${plays(count)}`]} art={artAt(album.art_url, 250)} href={`/album/${album.mbid}`} />
{/each}
