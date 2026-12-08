<script lang="ts">
	import '#lib/design/signed-in.css';
	import Artwork from '#lib/player/Artwork.svelte';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { saved, type SavedItem, type SavedKind } from '#lib/library/saved.svelte.js';

	const filters: { id: SavedKind | 'all'; label: string }[] = [
		{ id: 'all', label: 'All' },
		{ id: 'playlist', label: 'Playlists' },
		{ id: 'album', label: 'Albums' },
		{ id: 'artist', label: 'Artists' }
	];
	const hrefs: Record<SavedKind, string> = { album: '/album/', artist: '/artist/', playlist: '/playlist/' };
	const kindLabel: Record<SavedKind, string> = { album: 'Album', artist: 'Artist', playlist: 'Playlist' };
	const sorts = {
		recent: { label: 'Recently saved', compare: (a: SavedItem, b: SavedItem) => b.savedAt - a.savedAt },
		title: { label: 'Title A to Z', compare: (a: SavedItem, b: SavedItem) => a.title.localeCompare(b.title) }
	};

	let filter = $state<SavedKind | 'all'>('all');
	let sort = $state<keyof typeof sorts>('recent');
	let layout = $state<'grid' | 'list'>('grid');

	const likedSongs = { key: 'liked', title: 'Liked Songs', lines: ['Playlist · Your favorites'], art: null, href: '/library/liked', round: false };
	const entries = $derived([
		...(filter === 'all' || filter === 'playlist' ? [likedSongs] : []),
		...saved.list(filter === 'all' ? undefined : filter).sort(sorts[sort].compare).map((item) => ({
			key: `${item.kind}:${item.id}`,
			title: item.title,
			lines: [item.kind === 'album' ? `Album · ${item.subtitle}` : kindLabel[item.kind]],
			art: item.artPath,
			href: hrefs[item.kind] + item.id,
			round: item.kind === 'artist'
		}))
	]);
</script>

<svelte:head><title>Your Library — NNTune</title></svelte:head>

<main class="nt-workbench-page nt-signed-page library" id="main-content">
	<h1 class="nt-workbench-title">Your Library</h1>

	<div class="controls">
		<div class="chips" role="group" aria-label="Show">
			{#each filters as { id, label }}
				<button type="button" aria-pressed={filter === id} onclick={() => (filter = id)}>{label}</button>
			{/each}
		</div>
		<label>Sort by
			<select bind:value={sort}>
				{#each Object.entries(sorts) as [id, { label }]}<option value={id}>{label}</option>{/each}
			</select>
		</label>
		<div class="chips" role="group" aria-label="Layout">
			{#each ['grid', 'list'] as const as mode}
				<button type="button" aria-pressed={layout === mode} onclick={() => (layout = mode)}>{mode === 'grid' ? 'Grid' : 'List'}</button>
			{/each}
		</div>
	</div>

	<ul class={layout}>
		{#each entries as entry (entry.key)}
			<li>
				{#if layout === 'grid'}
					<MediaCard title={entry.title} lines={entry.lines} art={entry.art} href={entry.href} round={entry.round} />
				{:else}
					<Artwork src={entry.art} alt="" class={entry.round ? 'thumb round' : 'thumb'} />
					<a href={entry.href}>{entry.title}</a>
					<span>{entry.lines[0]}</span>
				{/if}
			</li>
		{/each}
	</ul>

	{#if saved.list(filter === 'all' ? undefined : filter).length === 0}
		<p class="empty">Nothing saved here yet. <a href="/search">Search the catalogue</a> to find something to keep.</p>
	{/if}

	<nav class="tools" aria-label="Track tools">
		<h2>Track tools</h2>
		<p>Your tracks, favorites, queue and exports.</p>
		<div><a href="/library/tracks">All tracks</a><a href="/library/recent">Recent listens</a></div>
	</nav>
</main>

<style>
	.library { display: grid; gap: var(--nt-space-px-24); align-content: start; }
	.library > :global(*) { margin-block: 0; }
	.controls { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-16); }
	.controls label { display: flex; align-items: center; gap: var(--nt-space-px-8); margin-inline-start: auto; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.chips { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); }
	.chips button { min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border: 0; border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); cursor: pointer; }
	.chips button:hover { background: var(--nt-surface-tint-hover); }
	.chips button[aria-pressed='true'] { background: var(--nt-fg); color: var(--nt-bg); }
	ul { margin: 0; padding: 0; list-style: none; }
	.grid { display: grid; grid-template-columns: repeat(auto-fill, minmax(9.5rem, 1fr)); gap: var(--nt-space-px-8); margin-inline: calc(-1 * var(--nt-space-px-12)); }
	.grid :global(.card) { inline-size: auto; }
	.grid :global(.line) { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.list li { position: relative; display: grid; grid-template-columns: 3rem 1fr; column-gap: var(--nt-space-px-12); align-items: center; padding: var(--nt-space-px-8); border-radius: var(--nt-radius-pane); }
	.list li:hover, .list li:focus-within { background: var(--nt-surface-hover); }
	.list li :global(.thumb) { grid-row: span 2; inline-size: 3rem; block-size: 3rem; border-radius: var(--nt-radius-pane); object-fit: cover; }
	.list li :global(.round) { border-radius: 50%; }
	.list a { overflow: hidden; color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; text-overflow: ellipsis; white-space: nowrap; }
	.list a::after { content: ''; position: absolute; inset: 0; }
	.list span { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.empty { padding-block: var(--nt-space-px-16); color: var(--nt-fg-muted); text-align: center; }
	.tools { display: grid; gap: var(--nt-space-px-4); padding-block-start: var(--nt-space-px-24); border-block-start: 1px solid var(--nt-border); }
	.tools h2 { margin: 0; font-size: var(--nt-text-base); }
	.tools p { margin: 0; color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.tools div { display: flex; flex-wrap: wrap; gap: var(--nt-space-px-8); margin-block-start: var(--nt-space-px-8); }
	.tools a { display: inline-grid; align-items: center; min-block-size: var(--nt-control-sm); padding-inline: var(--nt-space-px-16); border-radius: var(--nt-radius-pill); background: var(--nt-surface-tint); color: var(--nt-fg); font-size: var(--nt-text-sm); text-decoration: none; }
	.tools a:hover { background: var(--nt-surface-tint-hover); }
</style>
