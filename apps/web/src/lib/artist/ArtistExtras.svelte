<script lang="ts">
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient } from '#lib/api/client.js';
	import { artistImagePath, readArtistExtras, readArtistPick, readArtistSection, type ArtistAbout as About, type CatalogueAlbum, type CatalogueArtist, type CatalogueTrack } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { playTracks } from '#lib/catalogue/play.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import Icon from '#lib/design/Icon.svelte';
	import { artAt } from '#lib/library/art.js';
	import Artwork from '#lib/player/Artwork.svelte';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import ArtistAbout from './ArtistAbout.svelte';

	const SHELF = 6;
	let { mbid }: { mbid: string } = $props();
	const player = getAppPlayer();
	const pickId = $props.id();
	let about = $state.raw<About | null>(null);
	let pick = $state.raw<CatalogueTrack | null>(null);
	let fans = $state.raw<CatalogueArtist[]>([]);
	let appearsOn = $state.raw<CatalogueAlbum[]>([]);

	// Each part is its own request and adds to the page: one that fails or is slow leaves only itself out.
	$effect(() => {
		const id = mbid;
		[about, pick, fans, appearsOn] = [null, null, [], []];
		const abort = new AbortController();
		const [client, signal, ignore] = [new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }), abort.signal, () => {}];
		readArtistExtras(client, id, signal).then((loaded) => (about = loaded), ignore);
		readArtistPick(client, id, signal).then((loaded) => (pick = loaded), ignore);
		readArtistSection(client, id, 'fans-also-like', signal).then((found) => {
			if (found.section === 'fans-also-like') fans = found.items;
		}, ignore);
		readArtistSection(client, id, 'appears-on', signal).then((found) => {
			if (found.section === 'appears-on') appearsOn = found.items;
		}, ignore);
		return () => abort.abort();
	});
</script>

{#if pick}
	<section class="pick" aria-labelledby={pickId}>
		<h2 id={pickId}>Artist pick</h2>
		<div class="card">
			<Artwork src={artAt(pick.art_url, 250)} sizes="5rem" alt="" class="art" />
			<div class="text">
				<span class="title">{pick.title}</span>
				{#if pick.release}<a href={`/album/${pick.release_mbid ?? ''}`}>{pick.release}</a>{/if}
			</div>
			<button type="button" class="play" aria-label={`Play ${pick.title}`} onclick={() => pick && playTracks(player, [pick], 0)}><Icon name="play" size={20} /></button>
		</div>
	</section>
{/if}
{#if fans.length}
	<Shelf title="Fans also like" href={fans.length > SHELF ? `/artist/${mbid}/fans-also-like` : undefined}>
		{#each fans.slice(0, SHELF) as artist (artist.mbid)}
			<MediaCard round title={artist.name} lines={['Artist']} art={artistImagePath(artist.mbid, 250)} href={`/artist/${artist.mbid}`} />
		{/each}
	</Shelf>
{/if}
{#if appearsOn.length}
	<Shelf title="Appears on" href={appearsOn.length > SHELF ? `/artist/${mbid}/appears-on` : undefined}>
		{#each appearsOn.slice(0, SHELF) as album (album.mbid)}
			<MediaCard title={album.title} lines={[[album.year, album.type].filter(Boolean).join(' · '), album.artist ?? ''].filter(Boolean)} art={artAt(album.art_url, 250)} href={`/album/${album.mbid}`} />
		{/each}
	</Shelf>
{/if}
{#if about}<ArtistAbout {about} />{/if}

<style>
	.pick { display: grid; gap: var(--nt-space-px-8); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	.card { display: flex; align-items: center; gap: var(--nt-space-px-16); max-inline-size: 28rem; padding: var(--nt-space-px-12); border-radius: var(--nt-radius-pane); background: var(--nt-surface-tint); }
	.card :global(.art) { flex: none; inline-size: 5rem; block-size: 5rem; object-fit: cover; border-radius: var(--nt-radius-md); }
	.text { display: grid; flex: 1; min-inline-size: 0; }
	.title { overflow: hidden; font-weight: var(--nt-weight-strong); text-overflow: ellipsis; white-space: nowrap; }
	.text a { overflow: hidden; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); text-decoration: none; text-overflow: ellipsis; white-space: nowrap; }
	.text a:hover { text-decoration: underline; }
	button.play { display: grid; flex: none; place-items: center; inline-size: var(--nt-control); block-size: var(--nt-control); padding: 0; border: 0; border-radius: 50%; background: var(--nt-accent); color: var(--nt-accent-fg); cursor: pointer; }
	button.play:hover { transform: scale(1.04); }
	@media (prefers-reduced-motion: reduce) { button.play:hover { transform: none; } }
</style>
