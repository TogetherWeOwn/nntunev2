<script lang="ts">
	import '#lib/design/signed-in.css';
	import { page } from '$app/state';
	import AlbumCards from '#lib/browse/AlbumCards.svelte';
	import { loadChart } from '#lib/browse/chart-view.svelte.js';
	import { chartPeriod } from '#lib/browse/charts.js';
	import ChartState from '#lib/browse/ChartState.svelte';
	import PeriodToggle from '#lib/browse/PeriodToggle.svelte';
	import { readAlbumChart } from '#lib/catalogue/client.js';

	const period = $derived(chartPeriod(page.url));
	const chart = loadChart(() => period, readAlbumChart);
</script>

<svelte:head>
	<title>Top albums — Browse — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page" id="main-content" aria-busy={chart.view.kind === 'loading'}>
	<h1 class="nt-workbench-title">Top albums</h1>
	<PeriodToggle {period} all />
	<ChartState view={chart.view} retry={chart.retry}>
		{#snippet ready(items)}
			<div class="grid"><AlbumCards {items} /></div>
		{/snippet}
	</ChartState>
</main>

<style>
	main { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	main > :global(*) { margin-block: 0; }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(11rem, 1fr)); justify-items: start; gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
</style>
