<script lang="ts" generics="T extends CatalogueRelease = CatalogueRelease">
	import { artAt } from '../library/art.js';
	import MediaCard from './MediaCard.svelte';
	import { releaseLine, type CatalogueRelease } from './new-releases.js';

	let { release, onplay }: { release: T; onplay?: (release: T) => void } = $props();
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
