<script lang="ts">
	import '#lib/design/signed-in.css';
	import { onMount } from 'svelte';
	import QueuePanel from '#lib/player/QueuePanel.svelte';
	import { shellQueue } from '#lib/shell/queue-panel.svelte.js';

	onMount(() => {
		shellQueue.hosted = true;
		return () => { shellQueue.hosted = false; };
	});
</script>

<svelte:head><title>Queue — NNTune</title></svelte:head>

<main class="nt-workbench-page" id="main-content">
	<QueuePanel page />
</main>
