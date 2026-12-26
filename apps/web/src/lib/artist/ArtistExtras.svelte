<script lang="ts">
	import { artistImagePath, readArtistExtras, readArtistPick, readArtistSection, type ArtistAbout as About, type CatalogueAlbum, type CatalogueArtist } from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { playTracks, type OwnedTrack } from '#lib/catalogue/play.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import Icon from '#lib/design/Icon.svelte';
	import { artAt } from '#lib/library/art.js';
	import { listener } from '#lib/listener/index.svelte.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import Artwork from '#lib/player/Artwork.svelte';
	import ArtistAbout from './ArtistAbout.svelte';

	const SHELF = 6;
	let { mbid }: { mbid: string } = $props();
	const player = getAppPlayer();
	const pickId = $props.id();
	let about = $state.raw<About | null>(null);
	let pick = $state.raw<OwnedTrack | null>(null);
	let fans = $state.raw<CatalogueArtist[]>([]);
	let appearsOn = $state.raw<CatalogueAlbum[]>([]);

	$effect(() => {
		const id = mbid;
		void listener.revision;
		[about, pick, fans, appearsOn] = [null, null, [], []];
		const abort = new AbortController();
		const { signal } = abort;
		const ignore = () => {};
		void listener.acquire(signal).then((owner) => {
			if (!owner || signal.aborted) return;
			readArtistExtras(owner, id, signal).then((loaded) => { if (!signal.aborted && owner.isCurrent()) about = loaded; }, ignore);
			readArtistPick(owner, id, signal).then((loaded) => { if (!signal.aborted && owner.isCurrent()) pick = loaded; }, ignore);
			readArtistSection(owner, id, 'fans-also-like', signal).then((found) => {
				if (!signal.aborted && owner.isCurrent() && found.section === 'fans-also-like') fans = found.items;
			}, ignore);
			readArtistSection(owner, id, 'appears-on', signal).then((found) => {
				if (!signal.aborted && owner.isCurrent() && found.section === 'appears-on') appearsOn = found.items;
			}, ignore);
		});
		return () => abort.abort();
	});
</script>

{#if pick}
	{@const picked = pick}
	<section class="pick" aria-labelledby={pickId}>
		<h2 id={pickId}>Artist pick</h2>
		<div class="card">
			<Artwork src={artAt(picked.art_url, 250)} sizes="5rem" alt="" class="art" />
			<div class="text">
				<span class="title">{picked.title}</span>
				{#if picked.release}<a href={`/album/${picked.release_mbid ?? ''}`}>{picked.release}</a>{/if}
			</div>
			<button type="button" class="play" aria-label={`Play ${picked.title}`} onclick={() => void playTracks(player, [picked], picked)}><Icon name="play" size={20} /></button>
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
