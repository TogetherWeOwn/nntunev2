<script lang="ts">
	import MixCard from './MixCard.svelte';
	import { homeMixes } from './mixes.js';
	import { loadMixesWhileMounted, mixes } from './mixes.svelte.js';
	import Shelf from './Shelf.svelte';

	loadMixesWhileMounted();
	const shown = $derived(mixes.state.kind === 'ready' ? homeMixes(mixes.state.data.mixes) : []);
</script>

<!-- Quiet while loading, signed out, failed or with no mixes: Home never waits on or apologises for this shelf. -->
{#if shown.length}
	<Shelf title="Made for you" href="/made-for-you">
		{#each shown as mix (mix.id)}<MixCard {mix} />{/each}
	</Shelf>
{/if}
