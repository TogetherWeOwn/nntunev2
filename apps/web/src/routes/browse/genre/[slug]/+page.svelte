<script lang="ts">
	import '#lib/design/signed-in.css';
	import { page } from '$app/state';
	import { GENRES_ENABLED } from '#lib/browse/tiles.js';
	import EmptyState from '#lib/ui/EmptyState.svelte';
</script>

<svelte:head>
	<title>Browse — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page" id="main-content">
	{#if GENRES_ENABLED}
		<h1 class="nt-workbench-title">{page.params.slug}</h1>
	{:else}
		<h1 class="nt-visually-hidden">Browse</h1>
		<EmptyState icon="search" title="This isn’t available yet" hint="Browsing by genre or mood is not open." action={{ label: 'Back to Browse', href: '/browse' }} />
	{/if}
</main>
