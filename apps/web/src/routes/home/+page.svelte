<script lang="ts">
	import { page } from '$app/state';
	import HomeView from './HomeView.svelte';
	import { shelfId } from './links.js';
	import ShelfView from './ShelfView.svelte';

	const shelf = $derived(shelfId(page.url.searchParams.get('shelf')));
</script>

{#if shelf}<ShelfView {shelf} />{:else}<HomeView />{/if}
