<script lang="ts">
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '#lib/api/client.js';
	import type { MixSelection } from '#lib/catalogue/mixes.svelte.js';
	import NewReleaseCard from '#lib/catalogue/NewReleaseCard.svelte';
	import { readReleaseShelf, type CatalogueRelease } from '#lib/catalogue/new-releases.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

	let releases = $state.raw<CatalogueRelease[]>([]);
	let { selection }: { selection: MixSelection } = $props();

	async function load({ owner, following }: MixSelection, signal: AbortSignal) {
		const playableOnly = await catalogueVisibility.playableOnly();
		if (signal.aborted || !owner.isCurrent()) return;
		const found = await readReleaseShelf(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), following, playableOnly, signal);
		if (!signal.aborted && owner.isCurrent()) releases = found;
	}

	$effect(() => {
		const abort = new AbortController();
		releases = [];
		void load(selection, abort.signal).catch(() => {});
		return () => abort.abort();
	});
</script>

{#if releases.length}
	<Shelf title="New releases" href="/new-releases">
		{#each releases as release (release.mbid)}<NewReleaseCard {release} />{/each}
	</Shelf>
{/if}
