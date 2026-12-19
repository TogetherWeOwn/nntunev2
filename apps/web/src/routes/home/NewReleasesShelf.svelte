<script lang="ts">
	import { onDestroy } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '#lib/api/client.js';
	import { observeAccountSession } from '#lib/auth-fence.js';
	import NewReleaseCard from '#lib/catalogue/NewReleaseCard.svelte';
	import { readReleaseShelf, type CatalogueRelease } from '#lib/catalogue/new-releases.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { saved } from '#lib/library/saved.svelte.js';
	import { ensureLibraryScope } from '#lib/library/scope.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

	let releases = $state.raw<CatalogueRelease[]>([]);
	const account = observeAccountSession(() => (releases = []));
	onDestroy(() => account.dispose());
	const following = $derived(saved.list('artist').slice(0, 50).map((row) => row.id).join());

	async function load(artists: string[], signal: AbortSignal) {
		await ensureLibraryScope();
		const [owner, playableOnly] = await Promise.all([account.capture(), catalogueVisibility.playableOnly()]);
		if (!owner || signal.aborted) return;
		const found = await readReleaseShelf(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), artists, playableOnly, signal);
		if (!signal.aborted && owner.isCurrent()) releases = found;
	}

	$effect(() => {
		const abort = new AbortController();
		void load(following ? following.split(',') : [], abort.signal).catch(() => {});
		return () => abort.abort();
	});
</script>

{#if releases.length}
	<Shelf title="New releases" href="/new-releases">
		{#each releases as release (release.mbid)}<NewReleaseCard {release} />{/each}
	</Shelf>
{/if}
