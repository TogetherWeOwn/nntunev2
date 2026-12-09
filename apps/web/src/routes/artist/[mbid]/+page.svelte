<script lang="ts">
	import { onMount } from 'svelte';
	import { page } from '$app/state';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import {
		artistImagePath, isMbid, readArtist,
		type CatalogueAlbum, type ArtistDetail
	} from '#lib/catalogue/client.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { artAt } from '#lib/library/art.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import TrackList from '#lib/catalogue/TrackList.svelte';
	import { playTracks } from '#lib/catalogue/play.js';
	import Icon from '#lib/design/Icon.svelte';
	import { saved } from '#lib/library/saved.svelte.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';

	type View =
		| { kind: 'loading' }
		| { kind: 'missing' }
		| { kind: 'signed-out' }
		| { kind: 'ready'; detail: ArtistDetail }
		| { kind: 'error'; reference?: string };
	const filters = [
		{ id: 'all', label: 'Popular releases', match: (_: CatalogueAlbum) => true },
		{ id: 'albums', label: 'Albums', match: (album: CatalogueAlbum) => album.type === 'Album' },
		{ id: 'singles', label: 'Singles and EPs', match: (album: CatalogueAlbum) => album.type === 'Single' || album.type === 'EP' }
	];

	const player = getAppPlayer();
	const mbid = $derived(page.params.mbid ?? '');
	let view = $state.raw<View>({ kind: 'loading' });
	let attempt = $state(0);
	let expanded = $state(false);
	let tab = $state('all');
	let failedImage = $state('');

	const detail = $derived(view.kind === 'ready' ? view.detail : undefined);
	const popular = $derived(detail?.top_tracks.slice(0, 10) ?? []);
	const shown = $derived(expanded ? popular : popular.slice(0, 5));
	const firstPlayable = $derived(popular.findIndex((track) => track.available));
	const tabs = $derived(filters.filter((filter) => detail?.albums.some(filter.match)));
	const current = $derived(tabs.find((filter) => filter.id === tab) ?? tabs[0]);
	const following = $derived(saved.has('artist', mbid));

	$effect(() => {
		void attempt;
		void catalogueVisibility.version;
		const id = mbid;
		expanded = false;
		tab = 'all';
		if (!isMbid(id)) return void (view = { kind: 'missing' });
		view = { kind: 'loading' };
		const abort = new AbortController();
		catalogueVisibility.playableOnly().then((playableOnly) => readArtist(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL }), id, abort.signal, playableOnly)).then(
			(loaded) => (view = { kind: 'ready', detail: loaded }),
			(cause) => {
				if (abort.signal.aborted) return;
				const status = cause instanceof ApiError ? cause.status : 0;
				view = status === 404 ? { kind: 'missing' } : status === 401 ? { kind: 'signed-out' }
					: { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
			}
		);
		return () => abort.abort();
	});

	onMount(() => subscribeLocalAuthTransition(() => attempt++));

	function country(code: string | null) {
		if (!code) return null;
		try { return new Intl.DisplayNames(undefined, { type: 'region' }).of(code) ?? code; } catch { return code; }
	}

	const toggleFollow = () => detail && saved.toggle({
		kind: 'artist', id: mbid, title: detail.artist.name, subtitle: 'Artist', artPath: artistImagePath(mbid, 250)
	});
</script>

<svelte:head>
	<title>{detail ? `${detail.artist.name} — NNTune` : 'Artist — NNTune'}</title>
</svelte:head>

<main class="artist" id="main-content" aria-busy={view.kind === 'loading'}>
	{#if view.kind === 'ready' && detail}
		{@const { artist, albums } = detail}
		<header class="hero">
			<div class="backdrop">
				{#if failedImage !== mbid}<img src={artistImagePath(mbid, 1200)} alt="" onerror={() => (failedImage = mbid)} />{/if}
			</div>
			<div class="inner nt-workbench-page">
				<p class="label">{['Artist', country(artist.country)].filter(Boolean).join(' · ')}</p>
				<h1>{artist.name}</h1>
			</div>
		</header>
		<div class="body nt-workbench-page">
			<div class="actions">
				<button type="button" class="play" aria-label={`Play ${artist.name}`} disabled={firstPlayable < 0} onclick={() => playTracks(player, popular, firstPlayable)}>
					<Icon name="play" size={24} />
				</button>
				<button type="button" class="follow" aria-pressed={following} onclick={toggleFollow}>{following ? 'Following' : 'Follow'}</button>
				{#if firstPlayable < 0}<span class="hint">Nothing to play yet</span>{/if}
			</div>
			{#if popular.length}
				<div class="block">
					<h2>Popular</h2>
					<TrackList label="Popular tracks" tracks={shown} playingId={player.selection.track?.id ?? null} onplay={(index) => playTracks(player, shown, index)} />
					{#if popular.length > 5}
						<button type="button" class="more" aria-expanded={expanded} onclick={() => (expanded = !expanded)}>{expanded ? 'Show less' : 'See more'}</button>
					{/if}
				</div>
			{/if}
			{#if current}
				<Shelf title="Discography">
					{#snippet controls()}
						{#if tabs.length > 1}
							<div class="tabs" role="group" aria-label="Filter releases">
								{#each tabs as filter (filter.id)}
									<button type="button" aria-pressed={filter === current} onclick={() => (tab = filter.id)}>{filter.label}</button>
								{/each}
							</div>
						{/if}
					{/snippet}
					{#each albums.filter(current.match) as album (album.mbid)}
						<MediaCard title={album.title} lines={[[album.year, album.type].filter(Boolean).join(' · ')]} art={artAt(album.art_url, 250)} href={`/album/${album.mbid}`} />
					{/each}
				</Shelf>
			{:else if !popular.length}
				<p class="note">
					{#if catalogueVisibility.showUnavailable}Nothing in the catalogue for this artist yet.
					{:else}Nothing to play from this artist yet. <a href="/settings">Show songs we don’t have yet</a>{/if}
				</p>
			{/if}
		</div>
	{:else if view.kind === 'loading'}
		<div class="hero skeleton" role="status"><span class="nt-visually-hidden">Loading artist…</span></div>
		<div class="body nt-workbench-page" aria-hidden="true">
			<div class="skeleton bar"></div>
			{#each { length: 5 } as _}<div class="skeleton row"></div>{/each}
		</div>
	{:else}
		<div class="body nt-workbench-page state">
			{#if view.kind === 'error'}
				<h1>Couldn’t load this artist</h1>
				<p class="note" role="alert">Something went wrong.{#if view.reference} <ErrorReference reference={view.reference} />{/if}</p>
				<button type="button" class="follow" onclick={() => attempt++}>Try again</button>
			{:else if view.kind === 'signed-out'}
				<h1>Sign in to see this artist</h1>
				<p class="note"><a href="/login">Sign in</a></p>
			{:else}
				<h1>Artist not found</h1>
				<p class="note">This artist isn’t in the catalogue. <a href="/search">Search for another</a></p>
			{/if}
		</div>
	{/if}
</main>

<style>
	.artist { --tint: color-mix(in srgb, var(--nt-accent) 26%, var(--nt-surface-pane)); min-block-size: 100%; background: linear-gradient(var(--tint), var(--nt-surface-pane) 30rem); }
	.hero { position: relative; display: flex; align-items: end; min-block-size: clamp(186px, calc(17.86vw + 79px), 336px); }
	.backdrop { position: absolute; inset: 0; overflow: hidden; background: linear-gradient(135deg, var(--tint), color-mix(in srgb, var(--nt-accent) 8%, var(--nt-surface-pane))); mask-image: linear-gradient(#000 40%, transparent); }
	.backdrop::after { content: ''; position: absolute; inset: 0; background: var(--nt-hero-scrim); }
	.backdrop img { inline-size: 100%; block-size: 100%; object-fit: cover; object-position: center 25%; }
	.inner { position: relative; z-index: 1; padding-block: var(--nt-space-px-24); }
	.label { margin: 0 0 var(--nt-space-px-4); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); }
	h1 { margin: 0; font-size: clamp(2rem, 1rem + 5vw, 6rem); font-weight: var(--nt-weight-display); letter-spacing: -0.04em; line-height: var(--nt-leading-display); overflow-wrap: anywhere; text-wrap: balance; }
	.body { display: grid; gap: var(--nt-space-px-32); padding-block: var(--nt-space-px-24) var(--nt-space-px-48); }
	.actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-16); }
	.hint { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	button.play { display: grid; place-items: center; inline-size: var(--nt-control-lg); block-size: var(--nt-control-lg); padding: 0; border: 0; border-radius: 50%; background: var(--nt-accent); color: var(--nt-accent-fg); cursor: pointer; }
	button.play:hover:enabled { transform: scale(1.04); }
	button.play:disabled { opacity: 0.3; cursor: default; }
	button.follow, .tabs button { min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-16); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); background: transparent; color: var(--nt-fg); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	button.follow:hover { border-color: var(--nt-fg); transform: scale(1.04); }
	.block { display: grid; gap: var(--nt-space-px-8); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	button.more { justify-self: start; margin-inline-start: var(--nt-space-px-16); padding: var(--nt-space-px-8) 0; border: 0; background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	button.more:hover { color: var(--nt-fg); }
	.tabs { display: flex; gap: var(--nt-space-px-8); margin-block-end: var(--nt-space-px-8); overflow-x: auto; scrollbar-width: none; }
	.tabs button { flex: none; border-color: transparent; background: var(--nt-surface-tint); }
	.tabs button:hover { background: var(--nt-surface-tint-hover); }
	.tabs button[aria-pressed='true'] { background: var(--nt-fg); color: var(--nt-bg); }
	.state { justify-items: start; padding-block-start: var(--nt-space-px-64); }
	.state h1 { font-size: var(--nt-text-3xl); }
	.note { margin: 0; color: var(--nt-fg-muted); }
	.skeleton { background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.hero.skeleton { animation: none; }
	.bar { inline-size: 3.5rem; block-size: 3.5rem; border-radius: 50%; }
	.row { block-size: 3rem; border-radius: var(--nt-radius-md); }
	@keyframes pulse { from { opacity: 0.5; } to { opacity: 1; } }
	@media (pointer: coarse) { button.follow, .tabs button { min-block-size: var(--nt-target-coarse); } }
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } button.follow:hover, button.play:hover:enabled { transform: none; } }
</style>
