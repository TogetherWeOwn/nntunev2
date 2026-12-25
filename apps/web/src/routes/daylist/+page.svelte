<script lang="ts">
	import { onMount, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { ApiClient, ApiError, holdOwner } from '#lib/api/client.js';
	import { AUTH_LOCK, captureAuthFence, subscribeAuthFenceInvalidation, type AccountSession } from '#lib/auth-fence.js';
	import { readDaylist, type Daylist } from '#lib/catalogue/daylist.js';
	import { enqueueNext, enqueueTracks, isHiddenTrack, playAll, playId, playTracks, shuffled } from '#lib/catalogue/play.js';
	import { catalogueRow, shareTrack } from '#lib/catalogue/track-rows.js';
	import Icon from '#lib/design/Icon.svelte';
	import { latest } from '#lib/latest.js';
	import { memberPlaylists } from '#lib/library/member-playlists.svelte.js';
	import { savedSongs } from '#lib/library/playlist-rows.js';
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
		| { kind: 'signed-out' | 'unsupported' }
		| { kind: 'ready'; daylist: Daylist; session: AccountSession }
		| { kind: 'error'; reference?: string };
	const STALE_MS = 10 * 60_000;
	const RECHECK_MS = 3000;

	const player = getAppPlayer();
	let view = $state.raw<View>({ kind: 'loading' });
	let attempt = $state(0);
	let loadedAt = 0;
	let abort: AbortController | undefined;
	let confirming: AbortController | undefined;
	let savedAs = $state.raw<{ session: AccountSession; slot: string; id: string } | null>(null);

	const daylist = $derived(view.kind === 'ready' ? view.daylist : undefined);
	/** The library knows it after a reload or a new sign-in. `savedAs` stands in where the API does not say which Daylist a playlist came from. */
	const made = $derived(view.kind === 'ready' && savedAs?.session === view.session && savedAs.slot === view.daylist.slot ? savedAs.id : undefined);
	const found = $derived(view.kind === 'ready' ? memberPlaylists.playlists.find((row) => row.id === made || (daylist?.slot && row.daylist === daylist.slot))?.id ?? null : null);
	/** Known only from its own page, or in doubt since another save, so it can be gone. Save is offered until a read confirms it. */
	const unconfirmed = $derived(found && (memberPlaylists.isUnsettled(daylist?.slot ?? '') || (found !== made && !memberPlaylists.isListed(found))) ? found : null);
	const playlistId = $derived(unconfirmed ? null : found);
	const tracks = $derived((daylist?.tracks ?? []).filter((track) => !isHiddenTrack(track)));
	const rows = $derived(tracks.map((track, index) => catalogueRow(track, index)));
	const inList = $derived(!!tracks.some((track) => playId(track) === player.selection.track?.id));
	const playing = $derived(inList && (player.transportStatus === 'playing' || player.transportStatus === 'starting'));

	async function load(quiet: boolean) {
		abort?.abort();
		if (!navigator.locks) return void (view = { kind: 'unsupported' });
		const { signal } = (abort = new AbortController());
		if (!quiet) view = { kind: 'loading' };
		let session: AccountSession | undefined;
		try {
			// A slow browser can miss the account at first.
			for (let tries = 0; !session && tries < 3; tries++) {
				// A sign-in or sign-out in any tab holds this lock, so this waits for the account it leaves.
				await navigator.locks.request(AUTH_LOCK, { mode: 'shared', signal }, () => {});
				session = await captureAuthFence();
				if (signal.aborted) return;
			}
			if (!session) throw new Error('No account session');
			void hidden.load();
			void memberPlaylists.load();
			const loaded = await readDaylist(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner: session } }), -new Date().getTimezoneOffset(), signal);
			if (signal.aborted) return;
			loadedAt = Date.now();
			memberPlaylists.recheck(loaded.slot);
			session.signal.addEventListener('abort', () => attempt++, { signal });
			view = { kind: 'ready', daylist: loaded, session };
		} catch (cause) {
			if (signal.aborted) return;
			if (session?.isCurrent() === false) return void attempt++;
			const status = cause instanceof ApiError ? cause.status : 0;
			if (status === 401) view = { kind: 'signed-out' };
			else if (!quiet) view = { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
			// Only this browser was asked so far, and its storage can come back. The server is asked once it does.
			if (!session) setTimeout(() => signal.aborted || void load(true), RECHECK_MS);
		}
	}

	$effect(() => {
		void attempt;
		void load(false);
		return () => abort?.abort();
	});

	$effect(() => {
		if (!unconfirmed || view.kind !== 'ready') return;
		const id = unconfirmed, { session, daylist: { slot } } = view, asked = (confirming = new AbortController());
		void untrack(() => memberPlaylists.read(id, asked.signal)).then((reply) => {
			if (reply?.own && !asked.signal.aborted) savedAs = { session, slot, id };
		}, () => {});
		return () => asked.abort();
	});

	onMount(() => {
		const lifetime = new AbortController();
		subscribeAuthFenceInvalidation(() => attempt++, lifetime.signal);
		return () => lifetime.abort();
	});

	function refreshIfStale() {
		if (view.kind === 'ready' && document.visibilityState === 'visible' && Date.now() - loadedAt > STALE_MS) void load(true);
	}

	/** Another tab can change the account before this one hears of it. */
	function act(run: (session: AccountSession) => unknown) {
		if (view.kind === 'ready' && view.session.isCurrent()) void run(view.session);
		else attempt++;
	}

	const claimSave = latest();
	async function saveAsPlaylist(list: Daylist, session: AccountSession) {
		const isLatest = claimSave();
		confirming?.abort();
		const day = new Date().toLocaleDateString('en-GB', { day: 'numeric', month: 'short' });
		const playlist = { name: `${list.title}, ${day}`, tracks: savedSongs(tracks), daylist: list.slot };
		// `create` sends after it has read the account, so the lock makes a sign-in in another tab wait for the answer.
		const sent = await holdOwner(session, () => (isLatest() ? memberPlaylists.create(playlist) : undefined));
		if (!isLatest()) return;
		if (!sent) return void (session.isCurrent() ? memberPlaylists.notSent(list.slot) : attempt++);
		const row = await sent.reply;
		if (row && isLatest()) savedAs = { session, slot: list.slot, id: row.id };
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
			saved={playlistId !== null} saveLabel={playlistId ? 'Saved as a playlist' : 'Save as playlist'} onsave={() => act((session) => !playlistId && saveAsPlaylist(daylist, session))}
			menu={[{ label: 'Add to queue', run: () => act((session) => enqueueTracks(player, tracks, undefined, session)) }]}
		/>
		{#if playlistId}<p class="saved" role="status"><Icon name="check" size={16} />Saved <a href={`/playlist/${playlistId}`}>View playlist</a></p>{/if}
		<TrackTable session={view.kind === 'ready' ? view.session : undefined} onstale={() => attempt++} rows={rows} label={`${daylist.title} songs`} playingId={player.selection.track?.id ?? null} {playing}
			onplay={(row) => act((session) => playTracks(player, tracks, tracks[rows.indexOf(row)], undefined, session))}
			onplaynext={(row) => act((session) => enqueueNext(player, [tracks[rows.indexOf(row)]!], session))}
			onqueue={(row) => act((session) => enqueueTracks(player, [tracks[rows.indexOf(row)]!], undefined, session))}
			onradio={(row) => act((session) => songRadio(player, session)(row))}
			onshare={(row) => act((session) => shareTrack(tracks[rows.indexOf(row)], session))} />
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
			{:else if view.kind === 'unsupported'}
				<h1>This browser can’t show your Daylist</h1>
				<p class="note" role="status">Your Daylist needs a browser with Web Locks support. Update this browser or open NNTune in another one.</p>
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
