<script lang="ts">
	import NewReleaseCard from '#lib/catalogue/NewReleaseCard.svelte';
	import { readNewReleases, type CatalogueRelease } from '#lib/catalogue/new-releases.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { listener } from '#lib/listener/index.svelte.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

	let releases = $state.raw<CatalogueRelease[]>([]);

	$effect(() => {
		void listener.revision;
		void catalogueVisibility.version;
		releases = [];
		const abort = new AbortController();
		const { signal } = abort;
		void (async () => {
			const owner = await listener.acquire(signal);
			if (!owner || signal.aborted) return;
			const [page, playableOnly] = await Promise.all([
				readNewReleases(owner, { limit: 12 }, signal),
				catalogueVisibility.playableOnly()
			]);
			if (!signal.aborted && owner.isCurrent()) {
				releases = playableOnly ? page.items.filter((row) => row.available) : page.items;
			}
		})().catch(() => {});
		return () => abort.abort();
	});
</script>

{#if releases.length}
	<Shelf title="New releases" href="/new-releases">
		{#each releases as release (release.mbid)}<NewReleaseCard {release} />{/each}
	</Shelf>
{/if}
