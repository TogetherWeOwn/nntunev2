<script lang="ts">
	import '../design/signed-in.css';
	import { createSongLikes } from '../library/song-likes.svelte.js';
	import { untrack } from 'svelte';
	import { goto } from '$app/navigation';
	import { memberPlaylists } from '../library/member-playlists.svelte.js';
	import { playlistHref } from '../library/playlist-menu.js';
	import { deriveOwned, listener, ownerOf, type Owned } from '../listener/index.svelte.js';
	import { rowSelection, savedSongs } from '../library/playlist-rows.js';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import { currentTrack } from '../player/queue.js';
	import { catalogueVisibility } from '../settings/catalogue-visibility.svelte.js';
	import SignInPrompt from '../ui/SignInPrompt.svelte';
	import ErrorReference from '../shell/ErrorReference.svelte';
	import { pushToast } from '../shell/toasts.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import TrackTable from '../ui/TrackTable.svelte';
	import { rowsSummary, type TrackRow } from '../ui/track-table.js';
	import MixCover from './MixCover.svelte';
	import { mixPlaylistName, mixTint } from './mixes.js';
	import { loadMixesWhileMounted, mixes } from './mixes.svelte.js';
	import { playAll, playTracks, shuffled, creditFields, type OwnedTrack } from './play.js';
	import { songRadio } from './radio-actions.js';
	import RequestButton from './RequestButton.svelte';

	let { id }: { id: string } = $props();

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const view = $derived(mixes.state);
	const mix = $derived(view.kind === 'ready' ? view.data.mixes.find((entry) => entry.id === id) : undefined);

	loadMixesWhileMounted();
	const songLikes = createSongLikes();
	$effect(() => {
		void listener.revision;
		untrack(() => void memberPlaylists.load());
	});

	const row = (track: OwnedTrack): Owned<TrackRow> => deriveOwned(track, {
		key: track.mbid, recordingMbid: track.mbid, ...rowSelection(track), title: track.title, ...creditFields(track),
		album: track.release, ...(track.release_mbid && { albumHref: `/album/${track.release_mbid}` }),
		artUrl: track.art_url, durationMs: track.duration_ms, playable: track.available
	});
	const rows = $derived(mix?.tracks.map(row) ?? []);
	const missingRows = $derived(catalogueVisibility.showUnavailable ? (mix?.missing.map(row) ?? []) : []);
	const savedAs = $derived(mix ? memberPlaylists.playlists.find((entry) => entry.name === mixPlaylistName(mix)) : undefined);
	const isSaved = $derived(!!savedAs);
	const tint = $derived(mix && `color-mix(in srgb, var(--nt-accent) ${mixTint(mix.id).strength}%, var(--nt-bg))`);

	async function toggleSaved() {
		if (!mix) return;
		const owner = ownerOf(mix.tracks);
		if (!owner?.ensureCurrent()) return;
		if (savedAs) return void goto(playlistHref(savedAs.id));
		const name = mixPlaylistName(mix);
		await memberPlaylists.create({ name, tracks: savedSongs(mix.tracks) }, () => pushToast(`Saved ${name} to Your Library`));
	}
	const menuLabel = $derived(isSaved ? 'Open saved playlist' : 'Save to Your Library');
</script>

<svelte:head><title>{mix ? `${mix.title} — NNTune` : 'Made For You — NNTune'}</title></svelte:head>

<main class="nt-workbench-page nt-signed-page mix" id="main-content" aria-busy={view.kind === 'loading' || view.kind === 'idle'}>
	{#if mix}
		<CollectionHeader eyebrow="Made for you" title={mix.title} {tint}>
			{#snippet cover()}<MixCover {mix} sizes="14.5rem" />{/snippet}
			{#snippet meta()}
				{#if mix.subtitle}<span>{mix.subtitle}</span>{/if}
				<span>{rowsSummary(rows)}</span>
			{/snippet}
		</CollectionHeader>
		<ActionRow
			playLabel={`Play ${mix.title}`}
			onplay={() => void playAll(player, mix.tracks)}
			onshuffle={() => void playAll(player, shuffled(mix.tracks))}
			saved={isSaved} onsave={toggleSaved}
			menu={[{ label: menuLabel, run: toggleSaved }, { label: 'All Made For You mixes', run: () => void goto('/made-for-you') }]}
		/>
		<TrackTable onradio={songRadio(player)} {rows} label={`${mix.title} tracks`} {playingId}
			likes={(picked) => songLikes.controls(picked.key, picked.id)}
			onplay={(picked) => void playTracks(player, mix.tracks, mix.tracks.find((track) => track.mbid === picked.key), picked.id)} />
		{#if missingRows.length}
			<section class="missing" aria-labelledby="mix-missing">
				<h2 id="mix-missing">Not on NNTune yet</h2>
				<p>Ask for these and we’ll try to add them.</p>
				<TrackTable onradio={songRadio(player)} rows={missingRows} label="Not on NNTune yet" onplay={() => {}}>
					{#snippet request(picked)}<RequestButton kind="recording" mbid={picked.key} release={picked.releaseMbid} place={picked.place} title={picked.title} />{/snippet}
				</TrackTable>
			</section>
		{/if}
	{:else if view.kind === 'idle' || view.kind === 'loading'}
		<div class="loading" role="status"><span class="nt-visually-hidden">Loading mix</span><i class="skeleton cover"></i>{#each { length: 6 } as _}<i class="skeleton row"></i>{/each}</div>
	{:else}
		<section class="notice" role={view.kind === 'error' ? 'alert' : undefined}>
			{#if view.kind === 'signin'}
				<h1>Sign in to see this mix</h1>
				<p>Mixes are made from your listening. <SignInPrompt /></p>
			{:else if view.kind === 'error'}
				<h1>This mix didn’t load</h1>
				<p>Something went wrong on our side.</p>
				{#if view.reference}<p><ErrorReference reference={view.reference} /></p>{/if}
				<button type="button" onclick={() => void mixes.load(true)}>Try again</button>
			{:else}
				<h1>We couldn’t find that mix</h1>
				<p>Mixes refresh as you listen. <a href="/made-for-you">Back to Made For You</a></p>
			{/if}
		</section>
	{/if}
</main>

<style>
	main.mix { max-inline-size: none; display: grid; align-content: start; gap: var(--nt-space-px-24); padding-block-start: var(--nt-space-px-24); }
	.missing { display: grid; gap: var(--nt-space-px-4); margin-block-start: var(--nt-space-px-16); }
	.missing h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	.missing p { margin: 0 0 var(--nt-space-px-8); color: var(--nt-fg-muted); }
	section.notice { display: grid; justify-items: start; gap: var(--nt-space-px-12); margin: 0; padding: var(--nt-space-px-64) 0; border: 0; background: none; }
	.notice h1 { margin: 0; font-size: var(--nt-text-3xl); line-height: var(--nt-leading-3xl); }
	.notice p { margin: 0; color: var(--nt-fg-muted); }
	.loading { display: grid; gap: var(--nt-space-px-4); }
	.skeleton { display: block; background: var(--nt-surface-tint); animation: pulse 1.4s ease-in-out infinite alternate; }
	.cover.skeleton { inline-size: 14.5rem; aspect-ratio: 1; margin-block-end: var(--nt-space-px-24); border-radius: var(--nt-radius-sm); }
	.row.skeleton { block-size: 3.5rem; border-radius: var(--nt-radius-md); }
	@keyframes pulse { to { opacity: 0.55; } }
	@media (prefers-reduced-motion: reduce) { .skeleton { animation: none; } }
</style>
