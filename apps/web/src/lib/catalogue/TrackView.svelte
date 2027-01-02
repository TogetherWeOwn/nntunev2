<script lang="ts">
	import '../design/signed-in.css';
	import { goto } from '$app/navigation';
	import { ownerOfItem, useListenerLoad } from '../listener/index.svelte.js';
	import { rowSelection } from '../library/playlist-rows.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import { createSongLikes } from '../library/song-likes.svelte.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import { currentTrack } from '../player/queue.js';
	import SignInPrompt from '../ui/SignInPrompt.svelte';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { formatTrackDuration } from '../trackRequests.js';
	import { shareMenuAction } from '../share/shareActions.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import TrackTable from '../ui/TrackTable.svelte';
	import { readTrack } from './client.js';
	import { openCredits } from './openCredits.js';
	import { enqueueNext, enqueueTracks, playCollection, playId, playSong, type OwnedTrack } from './play.js';
	import { radioAction, songRadio, trackSeed } from './radio-actions.js';
	import RequestButton from './RequestButton.svelte';
	import { catalogueRow, shareTrack, trackShareTarget } from './track-rows.js';
	import { openAtSharedTime } from './shared-time.js';

	let { mbid }: { mbid: string } = $props();
	const trackLoad = useListenerLoad(() => mbid, async (owner, id, signal) => {
		const [track] = await Promise.all([readTrack(owner, id, signal), catalogueVisibility.playableOnly()]);
		if (!signal.aborted && owner.ensureCurrent()) openShared = track ? openAtSharedTime(player, track, signal) : undefined;
		return track;
	}, { missingOnNull: true });
	const view = $derived.by(() => {
		const current = trackLoad.view;
		return current.kind === 'ready' && !current.data.available && !catalogueVisibility.showUnavailable ? { kind: 'hidden' as const } : current;
	});
	const songLikes = createSongLikes();

	const player = getAppPlayer();
	let openShared: ReturnType<typeof openAtSharedTime>;
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const status = $derived(player.transportStatus);

	function play(track: OwnedTrack, resume = false) {
		if (!ownerOfItem(track)?.ensureCurrent()) return;
		return openShared?.('play') ?? (resume ? playCollection(player, [track], true) : playSong(player, track));
	}

	async function change(track: OwnedTrack, run: () => void, press: 'queue' | 'radio' = 'queue') {
		const owner = ownerOfItem(track);
		if (owner?.ensureCurrent() && await openShared?.(press) !== false && owner.isCurrent()) run();
	}
</script>

<svelte:head>
	<title>{view.kind === 'ready' ? `${view.data.title} — NNTune` : 'Song — NNTune'}</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page track" id="main-content" aria-busy={view.kind === 'loading'}>
	{#if view.kind === 'ready'}
		{@const track = view.data}
		{@const current = track.available && playId(track) === playingId}
		{#snippet meta()}
			{#if track.artists && track.artists.length > 1}<span>{#each track.artists as credit (credit.mbid + credit.join_phrase)}<a href={`/artist/${credit.mbid}`}>{credit.name}</a>{credit.join_phrase}{/each}</span>
			{:else if track.artist}<span>{#if track.artist_mbid}<a href={`/artist/${track.artist_mbid}`}>{track.artist}</a>{:else}<strong>{track.artist}</strong>{/if}</span>{/if}
			{#if track.release}<span>{#if track.release_mbid}<a href={`/album/${track.release_mbid}`}>{track.release}</a>{:else}{track.release}{/if}</span>{/if}
			{#if track.year}<span>{track.year}</span>{/if}
			{#if track.duration_ms}<span>{formatTrackDuration(track.duration_ms)}</span>{/if}
		{/snippet}
		{@const song = rowSelection(track)}
		{#snippet requestSong()}<RequestButton kind="recording" mbid={song.mbid} release={song.releaseMbid} place={song.place} title={track.title} />{/snippet}
		<CollectionHeader eyebrow="Song" title={track.title} artUrl={track.art_url} {meta} />
		<ActionRow
			playing={current && (status === 'playing' || status === 'starting')} canPlay={track.available} playLabel={track.available ? `Play ${track.title}` : 'Nothing to play yet'}
			lead={track.available ? undefined : requestSong}
			onplay={() => void play(track, current)} onpause={() => player.media.pauseCurrent()}
			menu={[
				...(track.available ? [{ label: 'Add to queue', run: () => void change(track, () => void enqueueTracks(player, [track])) }] : []),
				...(track.artist_mbid ? [{ label: 'Go to artist', run: () => void goto(`/artist/${track.artist_mbid}`) }] : []),
				...(track.release_mbid ? [{ label: 'Go to album', run: () => void goto(`/album/${track.release_mbid}`) }] : []),
				{ label: 'Show credits', run: () => void openCredits(track.mbid, ownerOfItem(track)?.session) },
				...(track.available ? [{ label: 'Go to song radio', run: () => void change(track, () => radioAction(player, 'Go to song radio', [trackSeed(track)], track.title).run?.(), 'radio') }] : []),
				shareMenuAction(trackShareTarget(track))
			]}
		/>
		<TrackTable onradio={(row) => void change(track, () => songRadio(player)(row), 'radio')}
			rows={[catalogueRow(track, 0)]} label={`${track.title} song`} {playingId} playing={status === 'playing' || status === 'starting'}
			likes={(row) => (row.playable ? songLikes.controls(row.recordingMbid, row.id) : undefined)}
			onplay={() => void play(track)}
			onplaynext={() => void change(track, () => void enqueueNext(player, [track]))}
			onqueue={() => void change(track, () => void enqueueTracks(player, [track]))}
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
				<p>Songs are for members. <SignInPrompt /></p>
			{:else if view.kind === 'missing'}
				<h1>We couldn’t find that song</h1>
				<p>It may have moved, or the link is out of date. <a href="/home">Back to home</a></p>
			{:else if view.kind === 'hidden'}
				<h1>This song isn’t on NNTune yet</h1>
				<p>You’ve chosen to hide songs we don’t have. <a href="/settings">Change this in Settings</a></p>
			{:else if view.kind === 'error'}
				<h1>This song didn’t load</h1>
				<p>Something went wrong on our side.</p>
				{#if view.reference}<p><ErrorReference reference={view.reference} /></p>{/if}
				<button type="button" onclick={trackLoad.retry}>Try again</button>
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
