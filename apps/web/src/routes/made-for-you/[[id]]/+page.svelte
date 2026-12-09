<script lang="ts">
	// Loaded on demand so this route adds only its own file to the /login first-load manifest.
	const body = import('#lib/catalogue/MixPage.svelte');
</script>

{#await body then { default: MixPage }}<MixPage />{/await}
