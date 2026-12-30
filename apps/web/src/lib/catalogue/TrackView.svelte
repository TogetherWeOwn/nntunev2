<script lang="ts">
	import '../design/signed-in.css';
	import { onDestroy, untrack } from 'svelte';
	import { PUBLIC_API_BASE_URL } from '$app/env/public';
	import { goto } from '$app/navigation';
	import { ApiClient, ApiError } from '../api/client.js';
	import { observeAccountSession, signInSettled, type AccountSession } from '../auth-fence.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import { currentTrack } from '../player/queue.js';
	import { page } from '$app/state';
	import { signInHref } from '../return-path.js';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { formatTrackDuration } from '../trackRequests.js';
	import { shareMenuAction } from '../share/shareActions.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import { openCredits } from './openCredits.js';
	import { songRadio } from './radio-actions.js';
	import TrackTable from '../ui/TrackTable.svelte';
	import { readTrack, type CatalogueTrack } from './client.js';
	import { enqueueNext, enqueueTracks, playId, playSong, resumeTrack } from './play.js';
	import RequestButton from './RequestButton.svelte';
	import { catalogueRow, shareTrack, trackShareTarget } from './track-rows.js';
	import { openAtSharedTime } from './shared-time.js';

	let { mbid }: { mbid: string } = $props();
	type View = { kind: 'loading' | 'signin' | 'missing' } | { kind: 'ready'; track: CatalogueTrack; session: AccountSession } | { kind: 'error'; reference?: string };
	let view = $state.raw<View>({ kind: 'loading' });
	let attempt = $state(0);
	let abort: AbortController | undefined;
	const account = observeAccountSession(() => { abort?.abort(); attempt++; });
	onDestroy(() => { abort?.abort(); account.dispose(); });

	const player = getAppPlayer();
	let openShared: ReturnType<typeof openAtSharedTime>;
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const status = $derived(player.transportStatus);

	$effect(() => {
		const id = mbid;
		void attempt;
		untrack(() => void load(id));
	});

	/** Another tab can change the account while this song stays open. The press then plays nothing and loads the song for the new listener. */
	function act(run: (session: AccountSession) => unknown) {
		if (view.kind !== 'ready') return;
		if (view.session.isCurrent()) void run(view.session);
		else attempt++;
	}

	function play(track: CatalogueTrack, resume = false) {
		act((session) => openShared?.('play') ?? (resume ? resumeTrack(player, session) : playSong(player, track, session)));
	}

	/** A timed link that still waits goes first, because it brings the saved queue back. */
	function change(run: (session: AccountSession) => unknown, press: 'queue' | 'radio' = 'queue') {
		act(async (session) => { if (await openShared?.(press) !== false) await run(session); });
	}

	async function load(id: string) {
		abort?.abort();
		const { signal } = (abort = new AbortController());
		view = { kind: 'loading' };
		try {
			await signInSettled(signal);
			const owner = await account.capture();
			if (signal.aborted) return;
			if (!owner) return void (view = { kind: 'error' });
			const track = await readTrack(new ApiClient({ baseUrl: PUBLIC_API_BASE_URL, session: { owner } }), id, signal);
			if (signal.aborted) return;
			openShared = track ? openAtSharedTime(player, track, owner, signal) : undefined;
			view = track ? { kind: 'ready', track, session: owner } : { kind: 'missing' };
		} catch (cause) {
			if (signal.aborted) return;
			if (cause instanceof ApiError && cause.status === 401) view = { kind: 'signin' };
			else view = { kind: 'error', reference: cause instanceof ApiError ? cause.requestId : undefined };
		}
	}
</script>

<svelte:head>
	<title>{view.kind === 'ready' ? `${view.track.title} — NNTune` : 'Song — NNTune'}</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page track" id="main-content" aria-busy={view.kind === 'loading'}>
	{#if view.kind === 'ready'}
		{@const { track } = view}
		{@const current = track.available && playId(track) === playingId}
		{#snippet meta()}
			{#if track.artists && track.artists.length > 1}<span>{#each track.artists as credit (credit.mbid + credit.join_phrase)}<a href={`/artist/${credit.mbid}`}>{credit.name}</a>{credit.join_phrase}{/each}</span>
			{:else if track.artist}<span>{#if track.artist_mbid}<a href={`/artist/${track.artist_mbid}`}>{track.artist}</a>{:else}<strong>{track.artist}</strong>{/if}</span>{/if}
			{#if track.release}<span>{#if track.release_mbid}<a href={`/album/${track.release_mbid}`}>{track.release}</a>{:else}{track.release}{/if}</span>{/if}
			{#if track.year}<span>{track.year}</span>{/if}
			{#if track.duration_ms}<span>{formatTrackDuration(track.duration_ms)}</span>{/if}
		{/snippet}
		{#snippet requestSong()}<RequestButton kind="recording" mbid={track.mbid} title={track.title} />{/snippet}
		<CollectionHeader eyebrow="Song" title={track.title} artUrl={track.art_url} {meta} />
		<ActionRow
			playing={current && (status === 'playing' || status === 'starting')} canPlay={track.available} playLabel={`Play ${track.title}`}
			lead={track.available ? undefined : requestSong}
			onplay={() => play(track, current)} onpause={() => player.media.pauseCurrent()}
			menu={[
				...(track.available ? [{ label: 'Add to queue', run: () => change((session) => enqueueTracks(player, [track], undefined, session)) }] : []),
				...(track.artist_mbid ? [{ label: 'Go to artist', run: () => void goto(`/artist/${track.artist_mbid}`) }] : []),
				...(track.release_mbid ? [{ label: 'Go to album', run: () => void goto(`/album/${track.release_mbid}`) }] : []),
				{ label: 'Show credits', run: () => void openCredits(track.mbid) },
				...(track.available ? [{ label: 'Go to song radio', run: () => change((session) => songRadio(player, session)(catalogueRow(track, 0)), 'radio') }] : []),
				shareMenuAction(trackShareTarget(track))
			]}
		/>
		<TrackTable onradio={(row) => change((session) => songRadio(player, session)(row), 'radio')}
			rows={[catalogueRow(track, 0)]} label={`${track.title} song`} {playingId} playing={status === 'playing' || status === 'starting'}
			onplay={() => play(track)}
			onplaynext={() => change((session) => enqueueNext(player, [track], session))}
			onqueue={() => change((session) => enqueueTracks(player, [track], undefined, session))}
			onshare={() => shareTrack(track)}
		/>
		<section class="credits" aria-label="Credits"><h2>Credits</h2>{#await import('./TrackCredits.svelte') then { default: Credits }}<Credits mbid={track.mbid} />{/await}</section>
	{:else if view.kind === 'loading'}
		<div class="hero" role="status"><span class="nt-visually-hidden">Loading song</span><div class="cover skeleton"></div><div class="head"><i class="skeleton line short"></i><i class="skeleton line"></i></div></div>
		<i class="skeleton play"></i>
	{:else}
		<section class="notice" role={view.kind === 'error' ? 'alert' : undefined}>
			{#if view.kind === 'signin'}
				<h1>Sign in to see this song</h1>
				<p>Songs are for members. <a href={signInHref(page.url)}>Sign in</a> and we will bring you back.</p>
			{:else if view.kind === 'missing'}
				<h1>We couldn’t find that song</h1>
				<p>It may have moved, or the link is out of date. <a href="/home">Back to home</a></p>
			{:else if view.kind === 'error'}
				<h1>This song didn’t load</h1>
				<p>Something went wrong on our side.</p>
				{#if view.reference}<p><ErrorReference reference={view.reference} /></p>{/if}
				<button type="button" onclick={() => attempt++}>Try again</button>
			{/if}
		</section>
	{/if}
</main>

<style>
	main.track { max-inline-size: none; display: grid; align-content: start; gap: var(--nt-space-px-24); }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); margin: 0; padding: var(--nt-space-px-64) 0; border: 0; background: none; }
	.credits { display: grid; gap: var(--nt-space-px-12); max-inline-size: 36rem; }
	.credits h2 { margin: 0; font-size: var(--nt-text-xl); }
	.notice h1 { font-size: var(--nt-text-3xl); line-height: var(--nt-leading-3xl); }
	.notice p { margin: 0; color: var(--nt-fg-muted); }
	.hero { display: grid; grid-template-columns: 14.5rem 1fr; align-items: end; gap: var(--nt-space-px-24); }
	.head { display: grid; gap: var(--nt-space-px-8); min-inline-size: 0; }
	.skeleton { display: block; background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.cover.skeleton { inline-size: 14.5rem; aspect-ratio: 1; border-radius: var(--nt-radius-sm); }
	.line { inline-size: 60%; block-size: 3rem; border-radius: var(--nt-radius-sm); }
	.line.short { inline-size: 5rem; block-size: 1rem; }
	.play.skeleton { inline-size: var(--nt-control-lg); block-size: var(--nt-control-lg); border-radius: 50%; }
	@keyframes pulse { to { opacity: 0.55; } }
	@media (max-width: 40rem) {
		.hero { grid-template-columns: 1fr; justify-items: center; }
		.cover.skeleton { inline-size: min(14.5rem, 62vw); }
		.head { justify-self: stretch; }
	}
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
