<script lang="ts">
	const panel = import('./WhatsNew.svelte');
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
