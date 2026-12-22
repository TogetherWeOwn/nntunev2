<script lang="ts">
	const body = import('#lib/catalogue/MixPage.svelte');
</script>

{#await body then { default: MixPage }}<MixPage />{/await}
