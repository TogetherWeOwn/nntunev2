<script lang="ts">
	import { artAt } from '../library/art.js';
	import MediaCard from './MediaCard.svelte';
	import { releaseLine, type CatalogueRelease } from './new-releases.js';

	/** A new release as a shared card: plays when it can, otherwise offers Request. */
	let { release, onplay }: { release: CatalogueRelease; onplay?: (release: CatalogueRelease) => void } = $props();
</script>

<MediaCard
	title={release.title}
	lines={[releaseLine(release)]}
	art={artAt(release.art_url, 250)}
	href={`/album/${release.mbid}`}
	available={release.available}
	onplay={onplay && (() => onplay(release))}
	request={release.release_mbid ? { kind: 'release', mbid: release.release_mbid } : undefined}
/>
