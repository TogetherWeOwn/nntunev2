<script lang="ts">
	import { onMount } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError } from '#lib/api/client.js';
	import { AUTH_LOCK, captureAuthFence, type AccountSession } from '#lib/auth-fence.js';
	import { subscribeLocalAuthTransition } from '#lib/auth-transition.js';
	import { readDaylist, type Daylist } from '#lib/catalogue/daylist.js';
	import { enqueueNext, enqueueTracks, isHiddenTrack, playAll, playId, playTracks, shuffled } from '#lib/catalogue/play.js';
	import { catalogueRow, shareTrack } from '#lib/catalogue/track-rows.js';
	import Icon from '#lib/design/Icon.svelte';
	import { latest } from '#lib/latest.js';
	import { memberPlaylists } from '#lib/library/member-playlists.svelte.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import { hidden } from '#lib/settings/hidden.svelte.js';
	import ErrorReference from '#lib/shell/ErrorReference.svelte';
	import ActionRow from '#lib/ui/ActionRow.svelte';
	import CollectionHeader from '#lib/ui/CollectionHeader.svelte';
	import EmptyState from '#lib/ui/EmptyState.svelte';
	import { songRadio } from '#lib/catalogue/radio-actions.js';
	import TrackTable from '#lib/ui/TrackTable.svelte';

	type View =
		| { kind: 'loading' }
		| { kind: 'signed-out' }
		| { kind: 'ready'; daylist: Daylist; session?: AccountSession }
		| { kind: 'error'; reference?: string };
	const STALE_MS = 10 * 60_000;

	const player = getAppPlayer();
	let view = $state.raw<View>({ kind: 'loading' });
	let attempt = $state(0);
	let loadedAt = 0;
	let abort: AbortController | undefined;
	let savedAs = $state.raw<{ slot: string; id: string } | null>(null);

	const daylist = $derived(view.kind === 'ready' ? view.daylist : undefined);
	const playlistId = $derived(daylist && savedAs?.slot === daylist.slot ? savedAs.id : null);
	const tracks = $derived((daylist?.tracks ?? []).filter((track) => !isHiddenTrack(track)));
	const rows = $derived(tracks.map((track, index) => catalogueRow(track, index)));
	const inList = $derived(!!tracks.some((track) => playId(track) === player.selection.track?.id));
	const playing = $derived(inList && (player.transportStatus === 'playing' || player.transportStatus === 'starting'));

	async function load(quiet: boolean) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		if (!quiet) view = { kind: 'loading' };
		let session: AccountSession | undefined;
		try {
			// A sign-in in any tab holds this lock, so this waits for the account it leaves.
			await navigator.locks?.request(AUTH_LOCK, { mode: 'shared', signal }, () => {});
			session = await captureAuthFence();
			if (signal.aborted) return;
			void hidden.load();
			const api = new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, ...(session && { session: { owner: session } }) });
			const loaded = await readDaylist(api, -new Date().getTimezoneOffset(), signal);
			if (signal.aborted) return;
			loadedAt = Date.now();
			view = { kind: 'ready', daylist: loaded, session };
		} catch (cause) {
			if (signal.aborted) return;
			if (session?.isCurrent() === false) return void attempt++;
			const status = cause instanceof ApiError ? cause.status : 0;
			if (status === 401) view = { kind: 'signed-out' };
			else if (!quiet) view = { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}

	$effect(() => {
		void attempt;
		void load(false);
		return () => abort?.abort();
	});

	onMount(() => subscribeLocalAuthTransition(() => attempt++));

	function refreshIfStale() {
		if (view.kind === 'ready' && document.visibilityState === 'visible' && Date.now() - loadedAt > STALE_MS) void load(true);
	}

	/** Another tab can change the account while this list stays open. Its songs then play for nobody, and the new listener's list loads. */
	function act(run: (session?: AccountSession) => unknown) {
		if (view.kind !== 'ready') return;
		if (view.session?.isCurrent() === false) attempt++;
		else void run(view.session);
	}

	const claimSave = latest();
	async function saveAsPlaylist(list: Daylist) {
		const isLatest = claimSave();
		const day = new Date().toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
		const row = await memberPlaylists.create({ name: `${list.title}, ${day}`, tracks: tracks.map((track) => track.mbid) });
		if (row && isLatest()) savedAs = { slot: list.slot, id: row.id };
	}
</script>

<svelte:head>
	<title>Daylist — NNTune</title>
</svelte:head>
<svelte:window onfocus={refreshIfStale} />
<svelte:document onvisibilitychange={refreshIfStale} />

<main class="nt-workbench-page daylist" id="main-content" aria-busy={view.kind === 'loading'}>
	{#if daylist && tracks.length}
		<CollectionHeader eyebrow="Daylist" title={daylist.title}>
			{#snippet cover()}
				<div class="tile"><Icon name={daylist.part === 'morning' || daylist.part === 'afternoon' ? 'sun' : 'moon'} size={72} /></div>
			{/snippet}
			{#snippet meta()}
				{#if daylist.subtitle}<span>{daylist.subtitle}</span>{/if}
				<span>{tracks.length} {tracks.length === 1 ? 'song' : 'songs'}</span>
			{/snippet}
		</CollectionHeader>
		<ActionRow
			{playing} playLabel={`Play ${daylist.title}`}
			onplay={() => act((session) => (inList ? player.media.playCurrent() : playAll(player, tracks, undefined, session)))} onpause={() => player.media.pauseCurrent()}
			onshuffle={() => act((session) => playAll(player, shuffled(tracks), undefined, session))}
			saved={playlistId !== null} saveLabel={playlistId ? 'Saved as a playlist' : 'Save as playlist'} onsave={() => !playlistId && saveAsPlaylist(daylist)}
			menu={[{ label: 'Add to queue', run: () => act((session) => enqueueTracks(player, tracks, undefined, session)) }]}
		/>
		{#if playlistId}<p class="saved" role="status"><Icon name="check" size={16} />Saved <a href={`/playlist/${playlistId}`}>View playlist</a></p>{/if}
		<TrackTable onradio={(row) => act((session) => songRadio(player, session)(row))} rows={rows} label={`${daylist.title} songs`} playingId={player.selection.track?.id ?? null} {playing}
			onplay={(row) => act((session) => playTracks(player, tracks, tracks[rows.indexOf(row)], undefined, session))}
			onplaynext={(row) => act((session) => enqueueNext(player, [tracks[rows.indexOf(row)]!], session))}
			onqueue={(row) => act((session) => enqueueTracks(player, [tracks[rows.indexOf(row)]!], undefined, session))}
			onshare={(row) => shareTrack(tracks[rows.indexOf(row)])} />
	{:else if daylist}
		<h1 class="nt-visually-hidden">Daylist</h1>
		{#if daylist.reason === 'tailored_off'}
			<EmptyState icon="clock" title="Your Daylist is off" hint="Turn on Tailored recommendations in Privacy to get one." action={{ label: 'Open Privacy', href: '/account/privacy' }} />
		{:else}
			<EmptyState icon="clock" title="Your Daylist is on its way" hint="Listen to a few songs and come back." action={{ label: 'Find songs', href: '/search' }} />
		{/if}
	{:else if view.kind === 'loading'}
		<div class="skeleton head" role="status"><span class="nt-visually-hidden">Loading your Daylist…</span></div>
		<div class="actions" aria-hidden="true"><i class="skeleton play"></i></div>
		<div aria-hidden="true">{#each { length: 6 } as _}<i class="skeleton row"></i>{/each}</div>
	{:else}
		<div class="state">
			{#if view.kind === 'error'}
				<h1>Couldn’t load your Daylist</h1>
				<p class="note" role="alert">Something went wrong.{#if view.reference} <ErrorReference reference={view.reference} />{/if}</p>
				<button type="button" class="pill" onclick={() => attempt++}>Try again</button>
			{:else}
				<h1>Sign in to see your Daylist</h1>
				<p class="note"><a href="/login">Sign in</a></p>
			{/if}
		</div>
	{/if}
</main>

<style>
	.daylist { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	.tile { display: grid; place-items: center; background: linear-gradient(135deg, var(--nt-accent), color-mix(in srgb, var(--nt-accent) 35%, var(--nt-shell-pane))); color: var(--nt-accent-fg); }
	.actions { display: flex; flex-wrap: wrap; align-items: center; gap: var(--nt-space-px-16); }
	button.pill { min-block-size: var(--nt-control-sm); padding: 0 var(--nt-space-px-16); border: 1px solid var(--nt-fg-muted); border-radius: var(--nt-radius-pill); background: transparent; color: var(--nt-fg); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); }
	button.pill:hover { border-color: var(--nt-fg); transform: scale(1.04); }
	.saved { display: inline-flex; align-items: center; gap: var(--nt-space-px-8); color: var(--nt-fg-muted); font-size: var(--nt-text-sm); }
	.saved a { color: var(--nt-fg); font-weight: var(--nt-weight-strong); }
	.state { display: grid; justify-items: start; gap: var(--nt-space-px-12); padding-block-start: var(--nt-space-px-48); }
	.state h1 { margin: 0; font-size: var(--nt-text-3xl); font-weight: var(--nt-weight-display); }
	.note { margin: 0; color: var(--nt-fg-muted); }
	.skeleton { display: block; background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.head { block-size: 14.5rem; border-radius: var(--nt-radius-sm); }
	.skeleton.play { inline-size: var(--nt-control-lg); block-size: var(--nt-control-lg); border-radius: 50%; }
	.skeleton.row { block-size: 3.5rem; margin-block-end: var(--nt-space-px-4); border-radius: var(--nt-radius-md); }
	@keyframes pulse { from { opacity: 0.5; } to { opacity: 1; } }
	@media (pointer: coarse) { button.pill { min-block-size: var(--nt-target-coarse); } }
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } button.pill:hover { transform: none; } }
</style>
