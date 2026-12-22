<script lang="ts">
	import '#lib/design/signed-in.css';
	import BrowseTiles from '#lib/browse/BrowseTiles.svelte';
</script>

<svelte:head>
	<title>Browse — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page" id="main-content">
	<h1 class="nt-workbench-title">Browse</h1>
	<BrowseTiles />
</main>

<style>
	main { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	main > :global(*) { margin-block: 0; }
</style>
