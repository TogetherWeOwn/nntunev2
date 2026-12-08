<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { goto } from '$app/navigation';
	import { page } from '$app/state';
	import { ApiClient, ApiError } from '../api/client.js';
	import { observeAccountSession } from '../auth-fence.js';
	import Icon from '../design/Icon.svelte';
	import { saved } from '../library/saved.svelte.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import Artwork from '../player/Artwork.svelte';
	import { currentTrack } from '../player/queue.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { artistImagePath, readAlbum, type AlbumDetail } from './client.js';
	import { playTracks, shuffled, span } from './play.js';
	import RequestButton from './RequestButton.svelte';
	import TrackList from './TrackList.svelte';

	let { mbid }: { mbid: string } = $props();
	type View = { kind: 'loading' | 'signin' | 'missing' } | { kind: 'ready'; data: AlbumDetail } | { kind: 'error'; reference?: string };
	let view = $state.raw<View>({ kind: 'loading' });
	let attempt = $state(0);
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); view = { kind: 'signin' }; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);

	$effect(() => {
		const id = mbid;
		void attempt;
		void catalogueVisibility.version;
		untrack(() => void load(id));
	});

	async function load(id: string) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		view = { kind: 'loading' };
		try {
			const owner = await account.capture();
			if (!owner) return void (view = { kind: 'error' });
			const playableOnly = await catalogueVisibility.playableOnly();
			if (signal.aborted) return;
			const data = await readAlbum(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), id, signal, playableOnly);
			if (signal.aborted) return;
			view = { kind: 'ready', data };
			// A release id opens its album; shallow, so the album's own id replaces it without a second load.
			if (data.album.mbid !== id.toLowerCase()) void goto(`/album/${data.album.mbid}`, { shallow: true, replace: true, state: page.state });
		} catch (cause) {
			if (signal.aborted) return;
			if (cause instanceof ApiError && cause.status === 401) view = { kind: 'signin' };
			else if (cause instanceof ApiError && cause.status === 404) view = { kind: 'missing' };
			else if (cause instanceof TypeError && cause.message.startsWith('Invalid')) view = { kind: 'missing' };
			else view = { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	const titleSize = (title: string) => (title.length > 40 ? 'long' : title.length > 20 ? 'medium' : 'short');
</script>

<svelte:head>
	<title>{view.kind === 'ready' ? `${view.data.album.title} — NNTune` : 'Album — NNTune'}</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page album" id="main-content" aria-busy={view.kind === 'loading'}>
	{#if view.kind === 'ready'}
		{@const { album, tracks } = view.data}
		{@const open = tracks.filter((track) => track.available)}
		{@const total = tracks.reduce((sum, track) => sum + (track.duration_ms ?? 0), 0)}
		{@const isSaved = saved.has('album', album.mbid)}
		<header class="hero">
			<Artwork src={album.art_url} sizes="(max-width: 40rem) 62vw, 14.5rem" eager alt={`${album.title} cover`} class="cover" />
			<div class="head">
				<p class="kind">{album.type ?? 'Album'}</p>
				<h1 class={titleSize(album.title)}>{album.title}</h1>
				<p class="meta">
					{#if album.artist_mbid}<Artwork src={artistImagePath(album.artist_mbid, 250)} class="avatar" />{/if}
					{#if album.artist && album.artist_mbid}<a href={`/artist/${album.artist_mbid}`}>{album.artist}</a>
					{:else if album.artist}<strong>{album.artist}</strong>{/if}
					{#if album.year}<span>{album.year}</span>{/if}
					<span>{tracks.length} {tracks.length === 1 ? 'song' : 'songs'}{#if total}, {span(total)}{/if}</span>
				</p>
			</div>
		</header>
		<div class="actions">
			{#if open.length || !album.release_mbid || !catalogueVisibility.showUnavailable}
				<button type="button" class="play" disabled={!open.length} aria-label={open.length ? `Play ${album.title}` : 'Nothing to play yet'} onclick={() => playTracks(player, tracks, tracks.indexOf(open[0]!))}>
					<Icon name="play" size={24} />
				</button>
			{:else}
				<div class="pill"><RequestButton kind="release" mbid={album.release_mbid} title={album.title} label="Request album" /></div>
			{/if}
			<button type="button" class="round" aria-label="Shuffle" disabled={!open.length} onclick={() => playTracks(player, shuffled(open), 0)}><Icon name="shuffle" size={20} /></button>
			<button type="button" class="round" class:on={isSaved} aria-label="Save to library" aria-pressed={isSaved}
				onclick={() => saved.toggle({ kind: 'album', id: album.mbid, title: album.title, subtitle: album.artist ?? '', artPath: album.art_url })}>
				<Icon name={isSaved ? 'check' : 'plus'} size={20} />
			</button>
		</div>
		{#if tracks.length || catalogueVisibility.showUnavailable}
			<div><TrackList album label={`${album.title} tracks`} {tracks} {playingId} onplay={(index) => playTracks(player, tracks, index)} /></div>
		{:else}
			<p class="empty">Nothing to play from this album yet. <a href="/settings">Show songs we don’t have yet</a></p>
		{/if}
	{:else if view.kind === 'loading'}
		<div class="hero" role="status"><span class="nt-visually-hidden">Loading album</span><div class="cover skeleton"></div><div class="head"><i class="skeleton line short"></i><i class="skeleton line"></i></div></div>
		<div class="actions"><i class="skeleton play"></i></div>
		{#each { length: 6 } as _}<i class="skeleton row"></i>{/each}
	{:else}
		<section class="notice" role={view.kind === 'error' ? 'alert' : undefined}>
			{#if view.kind === 'signin'}
				<h1>Sign in to see this album</h1>
				<p>Albums are for members. <a href="/login">Sign in</a> and we will bring you back.</p>
			{:else if view.kind === 'missing'}
				<h1>We couldn’t find that album</h1>
				<p>It may have moved, or the link is out of date. <a href="/home">Back to home</a></p>
			{:else if view.kind === 'error'}
				<h1>This album didn’t load</h1>
				<p>Something went wrong on our side.</p>
				{#if view.reference}<p><ErrorReference reference={view.reference} /></p>{/if}
				<button type="button" onclick={() => attempt++}>Try again</button>
			{/if}
		</section>
	{/if}
</main>

<style>
	main.album { position: relative; isolation: isolate; max-inline-size: none; display: grid; align-content: start; gap: var(--nt-space-px-24); padding-block-start: var(--nt-space-px-24); }
	main.album::before { content: ''; position: absolute; z-index: -1; inset: 0 0 auto; block-size: 22rem; background: linear-gradient(to bottom, color-mix(in srgb, var(--nt-accent) 30%, var(--nt-bg)), var(--nt-bg)); }
	.hero { display: grid; grid-template-columns: 14.5rem 1fr; align-items: end; gap: var(--nt-space-px-24); }
	.hero :global(.cover), .cover.skeleton { inline-size: 14.5rem; aspect-ratio: 1; border-radius: var(--nt-radius-sm); object-fit: cover; box-shadow: 0 16px 24px rgb(0 0 0 / 0.3), 0 6px 8px rgb(0 0 0 / 0.2); }
	.head { display: grid; gap: var(--nt-space-px-8); min-inline-size: 0; }
	.kind, .meta { margin: 0; font-size: var(--nt-text-sm); }
	.kind { font-weight: var(--nt-weight-strong); }
	h1 { margin: 0; overflow-wrap: anywhere; font-weight: var(--nt-weight-display); letter-spacing: -0.04em; line-height: var(--nt-leading-display); line-clamp: 2; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
	h1.short { font-size: clamp(2.25rem, 1rem + 5.2vw, 5.5rem); }
	h1.medium { font-size: clamp(2rem, 1rem + 3.4vw, 3.75rem); }
	h1.long { font-size: clamp(1.75rem, 1rem + 2vw, 2.5rem); }
	.meta { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-4) var(--nt-space-px-8); }
	.meta > :global(* + *)::before { content: '·'; margin-inline-end: var(--nt-space-px-8); }
	.meta :global(.avatar) { inline-size: 1.5rem; block-size: 1.5rem; border-radius: 50%; object-fit: cover; }
	.meta :global(.avatar + *)::before { content: none; }
	.meta a { color: var(--nt-fg); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.meta a:hover { text-decoration: underline; }
	.empty { margin: 0; color: var(--nt-fg-muted); }
	.actions { display: flex; align-items: center; gap: var(--nt-space-px-16); }
	main.album .actions button { padding: 0; }
	main.album .actions button.play { inline-size: var(--nt-control-lg); block-size: var(--nt-control-lg); border: 0; border-radius: 50%; background: var(--nt-accent); color: var(--nt-accent-fg); }
	main.album .actions button.play:hover:not(:disabled) { background: var(--nt-accent); transform: scale(1.04); }
	main.album .actions button.round { inline-size: var(--nt-control-sm); min-block-size: 0; block-size: var(--nt-control-sm); border-radius: 50%; background: transparent; border-color: var(--nt-fg-muted); }
	main.album .actions button.round:hover:not(:disabled) { border-color: var(--nt-fg); background: var(--nt-surface-tint); }
	main.album .actions button.round.on { border-color: var(--nt-accent); background: var(--nt-accent); color: var(--nt-accent-fg); }
	.pill :global(.ask), .pill :global(.state) { min-block-size: var(--nt-control-lg); padding-inline: var(--nt-space-px-24); border-radius: var(--nt-radius-pill); font-size: var(--nt-text-base); }
	.pill :global(button.ask) { border: 0; background: var(--nt-accent); color: var(--nt-accent-fg); }
	.pill :global(.state) { display: inline-flex; align-items: center; border: 1px solid var(--nt-fg-muted); }
	.pill :global(.label) { position: static; inline-size: auto; block-size: auto; clip-path: none; }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); margin: 0; padding: var(--nt-space-px-64) 0; border: 0; background: none; }
	.notice h1 { font-size: var(--nt-text-3xl); line-height: var(--nt-leading-3xl); }
	.notice p { margin: 0; color: var(--nt-fg-muted); }
	.skeleton { display: block; background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.line { inline-size: 60%; block-size: 3rem; border-radius: var(--nt-radius-sm); }
	.line.short { inline-size: 5rem; block-size: 1rem; }
	.play.skeleton { inline-size: var(--nt-control-lg); block-size: var(--nt-control-lg); border-radius: 50%; }
	.row.skeleton { block-size: 3.5rem; border-radius: var(--nt-radius-md); }
	@keyframes pulse { to { opacity: 0.55; } }
	@media (max-width: 40rem) {
		.hero { grid-template-columns: 1fr; justify-items: center; }
		.hero :global(.cover), .cover.skeleton { inline-size: min(14.5rem, 62vw); }
		.head { justify-self: stretch; }
	}
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
