<script lang="ts">
	import type { Mix } from './mixes-client.js';
	import MediaCard from './MediaCard.svelte';
	import MixCover from './MixCover.svelte';
	import { mixHref, mixLine } from './mixes.js';

	/** `onplay` is left out where the page has no player (Home loads without one), so the card only opens the mix. */
	let { mix, onplay }: { mix: Mix; onplay?: () => void } = $props();
</script>

<MediaCard title={mix.title} lines={mixLine(mix)} href={mixHref(mix)} {onplay}>
	{#snippet cover()}<MixCover {mix} />{/snippet}
</MediaCard>
