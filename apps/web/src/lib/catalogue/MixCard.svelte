<script lang="ts">
	import type { Mix } from './mixes-client.js';
	import MediaCard from './MediaCard.svelte';
	import MixCover from './MixCover.svelte';
	import { mixHref, mixLine } from './mixes.js';

	let { mix, onplay }: { mix: Mix; onplay?: () => void } = $props();
</script>

<MediaCard title={mix.title} lines={mixLine(mix)} href={mixHref(mix)} {onplay}>
	{#snippet cover()}<MixCover {mix} />{/snippet}
</MediaCard>
