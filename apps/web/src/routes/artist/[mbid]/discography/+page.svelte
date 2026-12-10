<script lang="ts">
	import { page } from '$app/state';
	import { artistImagePath } from '#lib/catalogue/client.js';
	import { artistView, cardId, cardLines, saveIds } from '#lib/catalogue/artist-view.svelte.js';
	import ArtistStates from '#lib/catalogue/ArtistStates.svelte';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import ReleaseChips from '#lib/catalogue/ReleaseChips.svelte';
	import { artAt } from '#lib/library/art.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
	import CollectionHeader from '#lib/ui/CollectionHeader.svelte';

	const mbid = $derived(page.params.mbid ?? '');
	const artist = artistView(() => mbid);
	const detail = $derived(artist.detail);
</script>

<svelte:head>
	<title>{detail ? `${detail.artist.name} discography — NNTune` : 'Discography — NNTune'}</title>
</svelte:head>

{#snippet meta()}
	<a href={`/artist/${mbid}`}>Back to artist</a>
	<span>{detail?.albums.length === 1 ? '1 release' : `${detail?.albums.length ?? 0} releases`}</span>
{/snippet}

<main class="nt-workbench-page discography" id="main-content" aria-busy={artist.view.kind === 'loading'}>
	{#if detail}
		<CollectionHeader eyebrow="Discography" title={detail.artist.name} artUrl={artistImagePath(mbid, 500)} round {meta} />
		{#if artist.current}
			{@const current = artist.current}
			{@const lines = cardLines(detail.albums)}
			{@const saveId = saveIds(detail.albums)}
			<section class="releases" aria-label="Releases">
				<ReleaseChips tabs={artist.tabs} {current} onpick={artist.pick} />
				<div class="grid">
					{#each detail.albums.filter(current.match) as album (cardId(album))}
						<MediaCard title={album.title} lines={lines(album)} art={artAt(album.art_url, 250)} href={`/album/${cardId(album)}`}
						save={{ kind: 'album', id: saveId(album), title: album.title, subtitle: album.artist ?? detail.artist.name, artPath: album.art_url }} />
					{/each}
				</div>
			</section>
		{:else}
			<p class="note">
				{#if catalogueVisibility.showUnavailable}Nothing in the catalogue for this artist yet.
				{:else}Nothing to play from this artist yet. <a href="/settings">Show songs we don’t have yet</a>{/if}
			</p>
		{/if}
	{:else if artist.view.kind !== 'ready'}
		<ArtistStates view={artist.view} onretry={artist.retry} />
	{/if}
</main>

<style>
	.discography { display: grid; gap: var(--nt-space-px-32); align-content: start; }
	.note { margin: 0; color: var(--nt-fg-muted); }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(9.5rem, 1fr)); gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
	.grid > :global(article) { inline-size: auto; }
</style>
