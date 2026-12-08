<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, onMount, untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '../api/client.js';
	import { observeAccountSession } from '../auth-fence.js';
	import { artAt } from './art.js';
	import { readTracks, type CatalogueTrack } from '../catalogue/client.js';
	import { playTracks, shuffled, span } from '../catalogue/play.js';
	import TrackList from '../catalogue/TrackList.svelte';
	import Icon from '../design/Icon.svelte';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import Artwork from '../player/Artwork.svelte';
	import { currentTrack } from '../player/queue.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { deletePlaylist, MAX_PLAYLIST_NAME, playlistById, removeFromPlaylist, renamePlaylist } from './playlists.js';
	import { saved } from './saved.svelte.js';

	let { id }: { id: string } = $props();
	type Status = { kind: 'loading' | 'ready' | 'signin' } | { kind: 'error'; reference?: string };
	let status = $state.raw<Status>({ kind: 'loading' });
	let resolved = $state.raw<ReadonlyMap<string, CatalogueTrack | null>>(new Map());
	let attempt = $state(0);
	let abort: AbortController | undefined;
	// Availability is per member, so the cache lives and dies with this visit.
	const cache = new Map<string, CatalogueTrack | null>();
	const account = observeAccountSession(() => { abort?.abort(); status = { kind: 'signin' }; });
	onMount(() => saved.reload());
	onDestroy(() => { abort?.abort(); account.dispose(); });

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const playlist = $derived(playlistById(id));
	const trackIds = $derived(playlist?.trackIds ?? []);
	const gone = (mbid: string): CatalogueTrack => ({
		mbid, title: 'Unavailable track', artist: null, artist_mbid: null, release_mbid: null, release: null, year: null,
		duration_ms: null, medium_no: null, track_no: null, art_url: null, available: false
	});
	const rows = $derived(trackIds.map((mbid) => resolved.get(mbid) ?? gone(mbid)));
	const open = $derived(rows.filter((track) => track.available));
	const covers = $derived([...new Set(rows.flatMap((track) => (track.art_url ? [track.art_url] : [])))].slice(0, 4));
	const total = $derived(rows.reduce((sum, track) => sum + (track.duration_ms ?? 0), 0));

	$effect(() => {
		const wanted = trackIds;
		void attempt;
		untrack(() => void load(wanted));
	});

	async function load(wanted: readonly string[]) {
		abort?.abort();
		if (wanted.every((mbid) => cache.has(mbid))) {
			resolved = new Map(cache);
			return void (status = { kind: 'ready' });
		}
		const { signal } = (abort = new AbortController());
		status = { kind: 'loading' };
		try {
			const owner = await account.capture();
			if (!owner) return void (status = { kind: 'error' });
			await readTracks(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), wanted, signal, cache);
			if (signal.aborted) return;
			resolved = new Map(cache);
			status = { kind: 'ready' };
		} catch (cause) {
			if (signal.aborted) return;
			status = cause instanceof ApiError && cause.status === 401 ? { kind: 'signin' } : { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	let menuOpen = $state(false);
	let menu = $state<HTMLElement>();
	let renaming = $state(false);
	let nameInput = $state<HTMLInputElement>();
	let confirmDialog = $state<HTMLDialogElement>();
	$effect(() => { if (menuOpen) menu?.querySelector('button')?.focus(); });
	$effect(() => { if (renaming) { nameInput?.focus(); nameInput?.select(); } });

	function commitName() {
		if (renaming && nameInput) renamePlaylist(id, nameInput.value);
		renaming = false;
	}
	function ask() {
		menuOpen = false;
		confirmDialog?.showModal();
	}
	function confirmDelete() {
		confirmDialog?.close();
		deletePlaylist(id);
		void goto('/library');
	}
	const titleSize = (title: string) => (title.length > 40 ? 'long' : title.length > 20 ? 'medium' : 'short');
</script>

<svelte:head><title>{playlist ? `${playlist.title} — NNTune` : 'Playlist — NNTune'}</title></svelte:head>
<svelte:window
	onpointerdown={(event) => { if (menuOpen && !(event.target as Element).closest('.more')) menuOpen = false; }}
	onkeydown={(event) => { if (event.key === 'Escape') menuOpen = false; }}
/>

<main class="nt-workbench-page nt-signed-page playlist" id="main-content" aria-busy={status.kind === 'loading'}>
	{#if !playlist}
		<section class="notice">
			<h1>We couldn’t find that playlist</h1>
			<p>It may have been deleted, or it lives on another device. <a href="/library">Back to your library</a></p>
		</section>
	{:else}
		<header class="hero">
			{#if covers.length === 4}
				<div class="cover collage">{#each covers as src (src)}<Artwork src={artAt(src, 250)} />{/each}</div>
			{:else}
				<Artwork src={covers[0] ?? null} alt={`${playlist.title} cover`} class="cover" />
			{/if}
			<div class="head">
				<p class="kind">Playlist</p>
				<div class="title-row">
					<h1 class={titleSize(playlist.title)}>
						{#if renaming}
							<input bind:this={nameInput} aria-label="Playlist name" value={playlist.title} maxlength={MAX_PLAYLIST_NAME}
								onblur={commitName} onkeydown={(event) => { if (event.key === 'Enter') commitName(); else if (event.key === 'Escape') renaming = false; }} />
						{:else}{playlist.title}{/if}
					</h1>
					{#if !renaming}<button type="button" class="round" aria-label="Rename playlist" onclick={() => (renaming = true)}><Icon name="pencil" size={16} /></button>{/if}
				</div>
				<p class="meta">{trackIds.length} {trackIds.length === 1 ? 'song' : 'songs'}{#if total}, {span(total)}{/if}</p>
			</div>
		</header>
		<div class="actions">
			<button type="button" class="play" disabled={!open.length} aria-label={open.length ? `Play ${playlist.title}` : 'Nothing to play yet'} onclick={() => playTracks(player, rows, rows.indexOf(open[0]!))}>
				<Icon name="play" size={24} />
			</button>
			<button type="button" class="round" aria-label="Shuffle" disabled={!open.length} onclick={() => playTracks(player, shuffled(open), 0)}><Icon name="shuffle" size={20} /></button>
			<div class="more">
				<button type="button" class="round" aria-label="More options" aria-haspopup="menu" aria-expanded={menuOpen} onclick={() => (menuOpen = !menuOpen)}><Icon name="more-horizontal" size={20} /></button>
				{#if menuOpen}
					<div class="menu" role="menu" bind:this={menu}>
						<button type="button" role="menuitem" onclick={() => { menuOpen = false; renaming = true; }}><Icon name="pencil" size={16} /> Rename</button>
						<button type="button" role="menuitem" onclick={ask}><Icon name="trash-2" size={16} /> Delete</button>
					</div>
				{/if}
			</div>
		</div>
		{#if status.kind === 'loading'}
			<div role="status"><span class="nt-visually-hidden">Loading tracks</span>{#each { length: Math.min(trackIds.length, 6) } as _}<i class="skeleton row"></i>{/each}</div>
		{:else if status.kind !== 'ready'}
			<section class="notice" role={status.kind === 'error' ? 'alert' : undefined}>
				{#if status.kind === 'signin'}
					<p>Sign in to see these tracks. <a href="/login">Sign in</a> and we will bring you back.</p>
				{:else if status.kind === 'error'}
					<p>The tracks didn’t load. Something went wrong on our side.</p>
					{#if status.reference}<p><ErrorReference reference={status.reference} /></p>{/if}
					<button type="button" onclick={() => attempt++}>Try again</button>
				{/if}
			</section>
		{:else if rows.length}
			<div><TrackList label={`${playlist.title} tracks`} tracks={rows} {playingId} onplay={(index) => playTracks(player, rows, index)} onremove={(track) => removeFromPlaylist(id, track.mbid)} /></div>
		{:else}
			<section class="notice empty">
				<h2>Nothing here yet</h2>
				<p>Find songs you like and add them to this playlist.</p>
				<a class="find" href="/search">Find music</a>
			</section>
		{/if}
		<dialog bind:this={confirmDialog} aria-labelledby="delete-playlist-title">
			<h2 id="delete-playlist-title">Delete “{playlist.title}”?</h2>
			<p>The playlist is removed from this device. The songs stay in the catalogue.</p>
			<div class="buttons">
				<button type="button" class="nt-button nt-button--ghost" onclick={() => confirmDialog?.close()}>Cancel</button>
				<button type="button" class="nt-button" onclick={confirmDelete}>Delete</button>
			</div>
		</dialog>
	{/if}
</main>

<style>
	main.playlist { position: relative; isolation: isolate; max-inline-size: none; display: grid; align-content: start; gap: var(--nt-space-px-24); padding-block-start: var(--nt-space-px-24); }
	main.playlist::before { content: ''; position: absolute; z-index: -1; inset: 0 0 auto; block-size: 22rem; background: linear-gradient(to bottom, color-mix(in srgb, var(--nt-accent) 30%, var(--nt-bg)), var(--nt-bg)); }
	.hero { display: grid; grid-template-columns: 14.5rem 1fr; align-items: end; gap: var(--nt-space-px-24); }
	.hero :global(.cover), .collage { inline-size: 14.5rem; aspect-ratio: 1; border-radius: var(--nt-radius-sm); object-fit: cover; box-shadow: 0 16px 24px rgb(0 0 0 / 0.3), 0 6px 8px rgb(0 0 0 / 0.2); }
	.collage { display: grid; grid-template-columns: 1fr 1fr; overflow: hidden; }
	.collage :global(img) { inline-size: 100%; block-size: 100%; object-fit: cover; }
	.head { display: grid; gap: var(--nt-space-px-8); min-inline-size: 0; }
	.kind, .meta { margin: 0; font-size: var(--nt-text-sm); }
	.kind { font-weight: var(--nt-weight-strong); }
	.title-row { display: flex; align-items: center; gap: var(--nt-space-px-12); min-inline-size: 0; }
	h1 { margin: 0; min-inline-size: 0; overflow-wrap: anywhere; font-weight: var(--nt-weight-display); letter-spacing: -0.04em; line-height: var(--nt-leading-display); line-clamp: 2; display: -webkit-box; -webkit-line-clamp: 2; -webkit-box-orient: vertical; overflow: hidden; }
	h1.short { font-size: clamp(2.25rem, 1rem + 5.2vw, 5.5rem); }
	h1.medium { font-size: clamp(2rem, 1rem + 3.4vw, 3.75rem); }
	h1.long { font-size: clamp(1.75rem, 1rem + 2vw, 2.5rem); }
	h1 input { inline-size: 100%; font: inherit; letter-spacing: inherit; background: var(--nt-surface-tint); }
	.actions { display: flex; align-items: center; gap: var(--nt-space-px-16); }
	main.playlist :is(.actions, .title-row) button { padding: 0; }
	main.playlist button.play { inline-size: var(--nt-control-lg); block-size: var(--nt-control-lg); border: 0; border-radius: 50%; background: var(--nt-accent); color: var(--nt-accent-fg); }
	main.playlist button.play:hover:not(:disabled) { background: var(--nt-accent); transform: scale(1.04); }
	main.playlist button.round { flex: none; inline-size: var(--nt-control-sm); min-block-size: 0; block-size: var(--nt-control-sm); border-radius: 50%; background: transparent; border-color: var(--nt-fg-muted); }
	main.playlist button.round:hover:not(:disabled) { border-color: var(--nt-fg); background: var(--nt-surface-tint); }
	.more { position: relative; }
	.menu { position: absolute; z-index: 2; inset-block-start: calc(100% + var(--nt-space-px-4)); inset-inline-start: 0; display: grid; min-inline-size: 11rem; padding: var(--nt-space-px-4); border-radius: var(--nt-radius-pane); background: var(--nt-bg-raised); box-shadow: 0 16px 24px rgb(0 0 0 / 0.3), 0 6px 8px rgb(0 0 0 / 0.2); }
	main.playlist .menu button { justify-content: flex-start; padding-inline: var(--nt-space-px-12); border: 0; background: transparent; }
	main.playlist .menu button:hover { background: var(--nt-surface-tint); }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); margin: 0; padding: var(--nt-space-px-64) 0; border: 0; background: none; }
	section.notice.empty { justify-items: center; text-align: center; }
	.notice h1, .notice h2 { margin: 0; font-size: var(--nt-text-3xl); line-height: var(--nt-leading-3xl); }
	.notice p { margin: 0; color: var(--nt-fg-muted); }
	.find { padding: var(--nt-space-px-12) var(--nt-space-px-24); border-radius: var(--nt-radius-pill); background: var(--nt-fg); color: var(--nt-bg); font-weight: var(--nt-weight-strong); text-decoration: none; }
	.skeleton { display: block; background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.row.skeleton { block-size: 3.5rem; margin-block-end: var(--nt-space-px-4); border-radius: var(--nt-radius-md); }
	@keyframes pulse { to { opacity: 0.55; } }
	dialog { inline-size: min(26rem, calc(100vw - 2rem)); padding: var(--nt-space-px-24); border: 0; border-radius: var(--nt-radius-dialog); background: var(--nt-bg-raised); color: var(--nt-fg); }
	dialog::backdrop { background: var(--nt-scrim); }
	dialog h2 { margin: 0 0 var(--nt-space-px-8); font-size: var(--nt-text-2xl); line-height: var(--nt-leading-base); }
	dialog p { margin: 0 0 var(--nt-space-px-24); color: var(--nt-fg-muted); }
	.buttons { display: flex; justify-content: flex-end; gap: var(--nt-space-px-8); }
	@media (max-width: 40rem) {
		.hero { grid-template-columns: 1fr; justify-items: center; }
		.hero :global(.cover), .collage { inline-size: min(14.5rem, 62vw); }
		.head { justify-self: stretch; }
	}
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
