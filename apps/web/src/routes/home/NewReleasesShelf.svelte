<script lang="ts">
	import { onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '#lib/api/client.js';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import NewReleaseCard from '#lib/catalogue/NewReleaseCard.svelte';
	import { readNewReleases, type CatalogueRelease } from '#lib/catalogue/new-releases.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

	// An extra shelf: a failed or empty read hides it and nothing else.
	let releases = $state.raw<CatalogueRelease[]>([]);
	const account = observeAccountSession(() => (releases = []));

	onMount(() => {
		const abort = new AbortController();
		void (async () => {
			const owner = await account.capture();
			if (!owner) return;
			const [page, playableOnly] = await Promise.all([
				readNewReleases(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), { limit: 12 }, abort.signal),
				catalogueVisibility.playableOnly()
			]);
			if (!abort.signal.aborted) releases = playableOnly ? page.items.filter((row) => row.available) : page.items;
		})().catch(() => {});
		return () => { abort.abort(); account.dispose(); };
	});
</script>

{#if releases.length}
	<Shelf title="New releases" href="/new-releases">
		{#each releases as release (release.mbid)}<NewReleaseCard {release} />{/each}
	</Shelf>
{/if}
