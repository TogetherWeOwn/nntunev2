<script lang="ts">
	// The panel's data code (catalogue, requests, library) loads after the shell instead of
	// riding in the root layout's preload list, which every first load downloads.
	const panel = import('./WhatsNew.svelte');
	// The phone top bar trims to search; its member pages reach What's new through the home shelf and /new-releases.
	let wide = $state(false);
	$effect(() => {
		const query = matchMedia('(min-width: 800px)');
		const update = () => (wide = query.matches);
		update();
		query.addEventListener('change', update);
		return () => query.removeEventListener('change', update);
	});
</script>

{#if wide}{#await panel then { default: WhatsNew }}<WhatsNew />{/await}{/if}
