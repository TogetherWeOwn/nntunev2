<script lang="ts">
	import Icon from '#lib/design/Icon.svelte';
	import Artwork from '#lib/player/Artwork.svelte';
	import { libraryArt } from '#lib/library/art.js';
	import { canonicalMetadata, findNeedle } from '#lib/library/canonical-compare.js';
	import type { LibraryItem } from '#lib/library/cache.js';
	import type { MemberAlbum } from '#lib/library/member-albums.js';
	import { displayArtist, displayTitle } from '#lib/library/order.js';

	let { albums, favorites, density, query = $bindable(''), onchangeDensity, showTracks, play, add, like }: {
		albums: MemberAlbum[];
		favorites: LibraryItem[];
		density: 'compact' | 'comfortable';
		query: string;
		onchangeDensity: (event: Event) => void;
		showTracks: () => void;
		play: (items: LibraryItem[]) => void;
		add: (ids: string[]) => void;
		like: (ids: string[]) => void;
	} = $props();

	let sort = $state('library');
	let selecting = $state(false);
	let selected = $state<string[]>([]);
	const visible = $derived.by(() => {
		const needle = findNeedle(query).canonical;
		const matches = albums.filter(({ title, artist }) =>
			canonicalMetadata(title).includes(needle) || canonicalMetadata(artist ?? '').includes(needle));
		if (sort === 'title') matches.sort((a, b) => a.title.localeCompare(b.title));
		if (sort === 'artist') matches.sort((a, b) => (a.artist ?? '').localeCompare(b.artist ?? ''));
		if (sort === 'year') matches.sort((a, b) => (b.year ?? 0) - (a.year ?? 0));
		return matches;
	});
	const byId = $derived(new Map(visible.map((album) => [album.id, album])));
	const selectedTracks = $derived(selected.flatMap((id) => byId.get(id)?.tracks.map((track) => track.id) ?? []));

	function toggle(id: string): void {
		selected = selected.includes(id) ? selected.filter((item) => item !== id) : [...selected, id];
	}
</script>

<section class="favorites" aria-labelledby="album-favorites">
	<header>
		<h2 class="nt-workbench-heading" id="album-favorites">Favorites</h2>
		<a href="/library/liked">Show favorites <Icon name="arrow-right" size={18} /></a>
	</header>
	{#if favorites.length}
		<ul class="favorite-list" role="list">
			{#each favorites.slice(0, 3) as item (item.id)}
				<li>
					<button type="button" class="favorite" onclick={() => play([item])}>
						<span class="thumb"><Artwork src={libraryArt(item, 250)} /></span>
						<span class="nt-cover-card-text"><strong>{displayTitle(item)}</strong>{#if displayArtist(item)}<small>{displayArtist(item)}</small>{/if}</span>
						<Icon name="play" size={16} />
					</button>
				</li>
			{/each}
		</ul>
	{:else}
		<p>No favorites yet.</p>
	{/if}
</section>

<section aria-labelledby="albums-heading">
	<div class="toolbar">
		<label class="filter">
			<Icon name="search" size={18} />
			<span class="nt-visually-hidden">Filter library</span>
			<input type="search" placeholder="Filter by title or artist" bind:value={query} />
		</label>
		<div class="views" role="group" aria-label="Library type">
			<button type="button" aria-pressed="true"><Icon name="library" size={15} /> Albums</button>
			<button type="button" aria-pressed="false" onclick={showTracks}><Icon name="list-music" size={15} /> Tracks</button>
		</div>
		<select class="sort" aria-label="Sort library" bind:value={sort}>
			<option value="library">Library order</option>
			<option value="title">Title A–Z</option>
			<option value="artist">Artist A–Z</option>
			<option value="year">Newest first</option>
		</select>
		<select class="density" aria-label="Density" value={density} onchange={onchangeDensity}>
			<option value="comfortable">Comfortable</option>
			<option value="compact">Compact</option>
		</select>
	</div>
	<header>
		<h2 class="nt-workbench-heading" id="albums-heading">All albums</h2>
		<div class="grid-actions">
			<span role="status">{visible.length} {visible.length === 1 ? 'album' : 'albums'}</span>
			<button class="small-button" type="button" aria-pressed={selecting} onclick={() => {
				selecting = !selecting;
				if (!selecting) selected = [];
			}}><Icon name="check" size={18} /> {selecting ? 'Done' : 'Select'}</button>
		</div>
	</header>
	{#if selecting}
		<div class="batch">
			<strong role="status">{selected.filter((id) => byId.has(id)).length} selected</strong>
			<button class="small-button" type="button" onclick={() => { selected = visible.map(({ id }) => id); }}>Select all</button>
			<button class="small-button" type="button" disabled={!selectedTracks.length} onclick={() => add(selectedTracks)}>Add to queue</button>
			<button class="small-button" type="button" disabled={!selectedTracks.length} onclick={() => like(selectedTracks)}>Like</button>
			<button class="small-button" type="button" disabled={!selectedTracks.length} onclick={() => { selected = []; }}>Clear</button>
		</div>
	{/if}
	{#if visible.length}
		<ul class="albums" data-density={density} role="list">
			{#each visible as album (album.id)}
				<li class="nt-cover-card">
					<button class="cover nt-cover-card-art" type="button" aria-label={`Play ${album.title}`} onclick={() => play(album.tracks)}>
						<Artwork src={libraryArt(album.tracks[0], 250)} />
						<span class="nt-cover-card-play"><Icon name="play" size={16} /></span>
					</button>
					{#if selecting}<label class="selection"><input type="checkbox" aria-label={`Select ${album.title}`}
						checked={selected.includes(album.id)} onchange={() => toggle(album.id)} /></label>{/if}
					<div class="nt-cover-card-text">
						<strong title={album.title}>{album.title}</strong>
						{#if album.artist}<small>{album.artist}</small>{/if}
					</div>
				</li>
			{/each}
		</ul>
	{:else}
		<p>No albums match this filter.</p>
	{/if}
</section>

<style>
	header, .grid-actions, .filter, .views, .favorite, .batch { display: flex; align-items: center; gap: .5rem; }
	header { justify-content: space-between; margin-block-end: .65rem; }
	header a { display: inline-flex; align-items: center; gap: .38rem; font-size: .82rem; font-weight: 700; text-decoration: none; }
	header a:hover { text-decoration: underline; }
	.favorites { margin-block-end: 1.5rem; }
	ul { list-style: none; margin: 0; padding: 0; }
	.favorite-list { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: .62rem; }
	.favorite {
		inline-size: 100%; min-inline-size: 0; padding: .45rem; border: 1px solid var(--nt-border);
		border-radius: .65rem; background: var(--nt-bg-raised); color: var(--nt-accent); text-align: start; font: inherit; cursor: pointer;
	}
	.thumb { flex: 0 0 2.35rem; }
	.thumb :global(img) { display: block; inline-size: 100%; aspect-ratio: 1; border-radius: .36rem; }
	.favorite .nt-cover-card-text { flex: 1; min-inline-size: 0; padding: 0; color: var(--nt-fg); }
	.toolbar { display: flex; flex-wrap: wrap; align-items: center; gap: .5rem; margin-block-end: .9rem; }
	.filter, .views, select {
		min-block-size: 2.45rem; border: 1px solid var(--nt-border); border-radius: .6rem;
		background: var(--nt-surface-pane); color: var(--nt-fg-muted);
	}
	.filter { flex: 1; min-inline-size: 11rem; padding-inline: .75rem; }
	.filter:focus-within { border-color: var(--nt-accent); }
	.filter input { min-inline-size: 0; inline-size: 100%; padding: 0; border: 0; color: var(--nt-fg); background: transparent; font: .84rem var(--nt-font); }
	.views { gap: .15rem; min-block-size: 0; padding: .2rem; }
	.views button, .small-button {
		display: inline-flex; align-items: center; justify-content: center; gap: .4rem; border: 1px solid transparent;
		border-radius: .4rem; min-block-size: 1.92rem; padding-inline: .64rem; background: transparent; color: inherit;
		font: 700 .78rem var(--nt-font); cursor: pointer; white-space: nowrap;
	}
	.views button[aria-pressed='true'] { background: var(--nt-bg-raised); border-color: var(--nt-border); color: var(--nt-accent); }
	select { min-block-size: 2.25rem; padding-inline: .48rem; font: .8rem var(--nt-font); color: var(--nt-fg); }
	.grid-actions { font-size: .78rem; font-weight: 700; color: var(--nt-fg-subtle); }
	.small-button { min-block-size: 2.36rem; border-color: var(--nt-border); border-radius: .55rem; background: var(--nt-bg-raised); color: var(--nt-fg); }
	.small-button:disabled { opacity: .45; cursor: default; }
	.batch { flex-wrap: wrap; margin-block-end: .65rem; padding: .46rem .56rem; border-radius: .58rem; background: var(--nt-accent-tint); color: var(--nt-accent); font-size: .79rem; }
	.albums { display: grid; grid-template-columns: repeat(4, minmax(0, 1fr)); gap: 1rem; }
	.albums[data-density='compact'] { --nt-card-padding: .35rem; grid-template-columns: repeat(6, minmax(0, 1fr)); gap: .6rem; }
	.cover { inline-size: 100%; padding: 0; border: 0; background: var(--nt-surface-pane); cursor: pointer; }
	.selection { position: absolute; inset: .6rem auto auto .6rem; display: grid; place-items: center; inline-size: 2rem; aspect-ratio: 1; border-radius: .45rem; background: #111827dd; }
	.selection input { inline-size: 1.06rem; block-size: 1.06rem; accent-color: var(--nt-accent); }
	@container shell (width <= 72rem) {
		.albums { grid-template-columns: repeat(3, minmax(0, 1fr)); }
		.albums[data-density='compact'] { grid-template-columns: repeat(4, minmax(0, 1fr)); }
	}
	@media (width <= 40rem) {
		header { margin-block-end: .52rem; }
		header a { font-size: .74rem; }
		.favorites { margin-block-end: .9rem; }
		.favorite-list { grid-template-columns: repeat(2, minmax(0, 1fr)); }
		.favorite { gap: .4rem; }
		.thumb { flex-basis: 1.7rem; }
		.favorite strong { font-size: .76rem; }
		.favorite small { font-size: .66rem; }
		.toolbar { display: grid; grid-template-columns: minmax(0, 1fr) minmax(7.15rem, auto); gap: .42rem; margin-block-end: .62rem; }
		.filter { min-inline-size: 0; padding-inline: .48rem; }
		.views { grid-row: 2; }
		.views button { flex: 1; }
		select { min-block-size: 2.38rem; min-inline-size: 0; }
		.albums { grid-template-columns: repeat(2, minmax(0, 1fr)); gap: .54rem; }
		.albums[data-density='compact'] { grid-template-columns: repeat(3, minmax(0, 1fr)); gap: .42rem; }
	}
</style>
