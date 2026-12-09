<script lang="ts">
	import '#lib/design/signed-in.css';
	import Icon from '#lib/design/Icon.svelte';
	import Artwork from '#lib/player/Artwork.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { likedCount } from '#lib/library/liked-count.svelte.js';
	import { saved, type SavedItem, type SavedKind } from '#lib/library/saved.svelte.js';
	import { onMount } from 'svelte';

	const filters: { id: SavedKind | 'all'; label: string }[] = [
		{ id: 'all', label: 'All' },
		{ id: 'playlist', label: 'Playlists' },
		{ id: 'album', label: 'Albums' },
		{ id: 'artist', label: 'Artists' }
	];
	const hrefs: Record<SavedKind, string> = { album: '/album/', artist: '/artist/', playlist: '/playlist/' };
	const kindLabel: Record<SavedKind, string> = { album: 'Album', artist: 'Artist', playlist: 'Playlist' };
	// Pinned items lead under every sort, the most recently pinned first.
	const pinnedFirst = (a: SavedItem, b: SavedItem) => (b.pinnedAt ?? 0) - (a.pinnedAt ?? 0);
	const sorts = {
		recent: { label: 'Recently saved', compare: (a: SavedItem, b: SavedItem) => pinnedFirst(a, b) || b.savedAt - a.savedAt },
		title: { label: 'Title A to Z', compare: (a: SavedItem, b: SavedItem) => pinnedFirst(a, b) || a.title.localeCompare(b.title) }
	};

	let filter = $state<SavedKind | 'all'>('all');
	let sort = $state<keyof typeof sorts>('recent');
	let layout = $state<'grid' | 'list'>('grid');

	onMount(() => {
		saved.acquire();
		void likedCount.refresh();
	});

	const likedSongs = $derived({ key: 'liked', kind: null, id: '', pinned: false, title: 'Liked Songs', lines: [likedCount.count === undefined ? 'Playlist' : `Playlist · ${likedCount.count} ${likedCount.count === 1 ? 'song' : 'songs'}`], art: null, href: '/library/liked', round: false });
	const entries = $derived([
		...(filter === 'all' || filter === 'playlist' ? [likedSongs] : []),
		...saved.list(filter === 'all' ? undefined : filter).sort(sorts[sort].compare).map((item) => ({
			key: `${item.kind}:${item.id}`,
			kind: item.kind,
			id: item.id,
			pinned: !!item.pinnedAt,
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
				{#if entry.key === 'liked'}
					{#if layout === 'grid'}
						<div class="liked-card">
							<span class="heart-tile"><Icon name="heart-filled" size={48} /></span>
							<a href={entry.href}>{entry.title}</a><span class="line">{entry.lines[0]}</span>
						</div>
					{:else}
						<span class="thumb heart-tile"><Icon name="heart-filled" size={24} /></span>
						<a href={entry.href}>{entry.title}</a>
						<span>{entry.lines[0]}</span>
					{/if}
				{:else if layout === 'grid'}
					<MediaCard title={entry.title} lines={entry.lines} art={entry.art} href={entry.href} round={entry.round}
						pin={entry.kind ? { kind: entry.kind, id: entry.id } : undefined} />
				{:else}
					<Artwork src={entry.art} alt="" class={entry.round ? 'thumb round' : 'thumb'} />
					<a href={entry.href}>{entry.title}</a>
					<span>{entry.lines[0]}</span>
					{#if entry.kind}
						<button type="button" class="pin" class:on={entry.pinned} aria-pressed={entry.pinned} aria-label={`${entry.pinned ? 'Unpin' : 'Pin'} ${entry.title}${entry.pinned ? '' : ' to top'}`}
							onclick={() => saved.pin(entry.kind, entry.id, !entry.pinned)}><Icon name="pin" size={16} /></button>
					{/if}
				{/if}
			</li>
		{/each}
	</ul>

	{#if saved.list(filter === 'all' ? undefined : filter).length === 0}
		<EmptyState icon="library" title="Save something to start your library" hint="Albums, artists and playlists you save show up here." action={{ label: 'Find music', href: '/search' }} />
	{/if}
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
	.grid :global(.card) { grid-template-columns: minmax(0, 1fr); inline-size: auto; }
	.grid :global(.card .image) { display: block; }
	.grid :global(.line) { display: block; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
	.list li { position: relative; display: grid; grid-template-columns: 3rem 1fr; column-gap: var(--nt-space-px-12); align-items: center; padding: var(--nt-space-px-8); border-radius: var(--nt-radius-pane); }
	.list li:hover, .list li:focus-within { background: var(--nt-surface-hover); }
	.list li :global(.thumb) { grid-row: span 2; inline-size: 3rem; block-size: 3rem; border-radius: var(--nt-radius-pane); object-fit: cover; }
	.list li :global(.round) { border-radius: 50%; }
	.list a { overflow: hidden; color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; text-overflow: ellipsis; white-space: nowrap; }
	.list a::after { content: ''; position: absolute; inset: 0; }
	.list span { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.list .pin { position: absolute; z-index: 1; inset-block-start: 50%; inset-inline-end: var(--nt-space-px-8); display: grid; place-items: center; inline-size: var(--nt-control-sm); block-size: var(--nt-control-sm); padding: 0; border: 0; border-radius: 50%; background: none; color: var(--nt-fg-muted); cursor: pointer; opacity: 0; transform: translateY(-50%); }
	.list .pin.on { color: var(--nt-accent); opacity: 1; }
	.list li:hover .pin, .list li:focus-within .pin { opacity: 1; }
	@media (hover: none) { .list .pin { opacity: 1; } }
	.heart-tile { display: grid; place-items: center; background: linear-gradient(135deg, #5b3df5, var(--nt-accent)); color: #fff; }
	.liked-card { position: relative; display: grid; align-content: start; gap: var(--nt-space-px-4); padding: var(--nt-space-px-12); border-radius: var(--nt-radius-pane); }
	.liked-card:hover, .liked-card:focus-within { background: var(--nt-surface-hover); }
	.liked-card a { color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.liked-card a::after { content: ''; position: absolute; inset: 0; }
	.liked-card .heart-tile { margin-block-end: var(--nt-space-px-8); aspect-ratio: 1; border-radius: var(--nt-radius-pane); box-shadow: 0 8px 24px rgb(0 0 0 / 0.35); }
	.liked-card .line { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
</style>
