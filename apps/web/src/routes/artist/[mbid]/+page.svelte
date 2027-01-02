<script lang="ts">
	import { page } from '$app/state';
	import { artistImagePath, readArtist } from '#lib/catalogue/client.js';
	import { togglePublicSave } from '#lib/catalogue/public-save.js';
	import { artistView, cardId, cardLines, saveIds } from '#lib/catalogue/artist-view.svelte.js';
	import ArtistStates from '#lib/catalogue/ArtistStates.svelte';
	import LatestRelease from '#lib/catalogue/LatestRelease.svelte';
	import { latestRelease } from '#lib/catalogue/new-releases.js';
	import MediaCard from '#lib/catalogue/MediaCard.svelte';
	import { artAt } from '#lib/library/art.js';
	import ArtistExtras from '#lib/artist/ArtistExtras.svelte';
	import ReleaseChips from '#lib/catalogue/ReleaseChips.svelte';
	import RequestButton from '#lib/catalogue/RequestButton.svelte';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { enqueueTracks, playAll, playTracks } from '#lib/catalogue/play.js';
	import { artistSeed, radioAction, songRadio } from '#lib/catalogue/radio-actions.js';
	import { catalogueRow, shareTrack } from '#lib/catalogue/track-rows.js';
	import { formatCount } from '#lib/format.js';
	import { rowSelection } from '#lib/library/playlist-rows.js';
	import { saved } from '#lib/library/saved.svelte.js';
	import { ownerOfItem } from '#lib/listener/index.svelte.js';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import { catalogueVisibility } from '#lib/settings/catalogue-visibility.svelte.js';
	import { preferences } from '#lib/settings/preferences.svelte.js';
	import { shareMenuAction } from '#lib/share/shareActions.js';
	import ActionRow from '#lib/ui/ActionRow.svelte';
	import CollectionHeader from '#lib/ui/CollectionHeader.svelte';
	import TrackTable from '#lib/ui/TrackTable.svelte';
	import type { TrackRow } from '#lib/ui/track-table.js';

	const player = getAppPlayer();
	const mbid = $derived(page.params.mbid ?? '');
	const artist = artistView(() => mbid);
	let expanded = $state(false);

	const detail = $derived(artist.detail);
	const popular = $derived(detail?.top_tracks.filter(preferences.allows).slice(0, 10) ?? []);
	const shown = $derived(expanded ? popular : popular.slice(0, 5));
	const rows = $derived(shown.map((track, index) => catalogueRow(track, index)));
	const firstPlayable = $derived(popular.findIndex((track) => track.available));
	const following = $derived(saved.has('artist', mbid));

	const trackOf = (row: TrackRow) => shown[rows.findIndex((entry) => entry.key === row.key)];

	function queue(row: TrackRow) {
		const track = trackOf(row);
		if (track) void enqueueTracks(player, [track]);
	}

	$effect(() => {
		void mbid;
		expanded = false;
	});

	function country(code: string | null) {
		if (!code) return null;
		try { return new Intl.DisplayNames(undefined, { type: 'region' }).of(code) ?? code; } catch { return code; }
	}

	const listeners = $derived(detail?.artist.monthly_listeners);
	const facts = $derived([
		detail?.artist.type, country(detail?.artist.country ?? null),
		listeners === undefined ? null : `${formatCount(listeners)} monthly listeners`
	].filter((part): part is string => !!part));

	const toggleFollow = () => {
		const current = detail;
		if (!current) return;
		void togglePublicSave({
			owner: ownerOfItem(current),
			wasSaved: following,
			target: { kind: 'artist', id: mbid, title: current.artist.name, subtitle: 'Artist', artPath: artistImagePath(mbid, 250) },
			revalidate: async (nextOwner) => {
				const playableOnly = await catalogueVisibility.playableOnly();
				if (!nextOwner.isCurrent()) return null;
				const fresh = await readArtist(nextOwner, mbid, nextOwner.signal, playableOnly);
				if (!nextOwner.isCurrent()) return null;
				return { kind: 'artist', id: mbid, title: fresh.artist.name, subtitle: 'Artist', artPath: artistImagePath(mbid, 250) };
			}
		});
	};
</script>

<svelte:head>
	<title>{detail ? `${detail.artist.name} — NNTune` : 'Artist — NNTune'}</title>
</svelte:head>

{#snippet meta()}
	{#each facts as fact (fact)}<span>{fact}</span>{/each}
{/snippet}

{#snippet request(row: TrackRow)}
	{@const track = trackOf(row)}
	{@const song = track && rowSelection(track)}
	{#if song}<RequestButton kind="recording" mbid={song.mbid} release={song.releaseMbid} place={song.place} title={row.title} />{/if}
{/snippet}

<main class="nt-workbench-page artist" id="main-content" aria-busy={artist.view.kind === 'loading'}>
	{#if artist.view.kind === 'ready' && detail}
		{@const { artist: head, albums } = detail}
		{@const artistArt = artistImagePath(mbid, 500)}
		<CollectionHeader eyebrow="Artist" title={head.name} artUrl={artistArt} round meta={facts.length ? meta : undefined} />
		<div class="actions">
			<ActionRow playLabel={`Play ${head.name}`} canPlay={firstPlayable >= 0} onplay={() => void playAll(player, popular)}
				saved={following} saveLabel={following ? 'Following' : 'Follow'} onsave={toggleFollow}
				menu={[...(firstPlayable >= 0 ? [radioAction(player, 'Go to artist radio', [artistSeed(head)], head.name)] : []), shareMenuAction({ kind: 'artist', id: mbid, title: head.name, ...(artistArt && { artUrl: artistArt }) })]} />
			{#if firstPlayable < 0}<p class="hint">Nothing to play yet</p>{/if}
		</div>
		{#if popular.length}
			<section class="block">
				<h2>Popular</h2>
				<TrackTable onradio={songRadio(player)} {rows} label="Popular tracks" playingId={player.selection.track?.id ?? null} {request}
					onplay={(row) => void playTracks(player, shown, trackOf(row), row.id)}
					onqueue={queue}
					onshare={(row) => shareTrack(trackOf(row))} />
				{#if popular.length > 5}
					<button type="button" class="more" aria-expanded={expanded} onclick={() => (expanded = !expanded)}>{expanded ? 'Show less' : 'See more'}</button>
				{/if}
			</section>
		{/if}
		{@const latest = latestRelease(albums)}
		{#if latest}<LatestRelease album={latest} />{/if}
		{#if artist.current}
			{@const current = artist.current}
			<Shelf title="Discography" href={`/artist/${mbid}/discography`}>
				{#snippet controls()}<ReleaseChips tabs={artist.tabs} {current} onpick={artist.pick} />{/snippet}
				{@const lines = cardLines(albums)}
				{#each albums.filter(current.match) as album (cardId(album))}
					<MediaCard title={album.title} lines={lines(album)} art={artAt(album.art_url, 250)} href={`/album/${cardId(album)}`}
						save={{ kind: 'album', ...saveIds(album), title: album.title, subtitle: album.artist ?? head.name, artPath: album.art_url }} />
				{/each}
			</Shelf>
		{:else if !popular.length}
			<p class="note">
				{#if catalogueVisibility.showUnavailable}Nothing in the catalogue for this artist yet.
				{:else}Nothing to play from this artist yet. <a href="/settings">Show songs we don’t have yet</a>{/if}
			</p>
		{/if}
		<ArtistExtras {mbid} />
	{:else if artist.view.kind !== 'ready'}
		<ArtistStates view={artist.view} onretry={artist.retry} />
	{/if}
</main>

<style>
	.artist { display: grid; gap: var(--nt-space-px-32); align-content: start; }
	.actions { display: grid; gap: var(--nt-space-px-8); margin-block: calc(-1 * var(--nt-space-px-8)) 0; }
	.hint, .note { margin: 0; color: var(--nt-fg-muted); }
	.hint { font-size: var(--nt-text-sm); }
	.block { display: grid; gap: var(--nt-space-px-8); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	button.more { justify-self: start; margin-inline-start: var(--nt-space-px-16); padding: var(--nt-space-px-8) 0; border: 0; background: none; color: var(--nt-fg-muted); font: inherit; font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); cursor: pointer; }
	button.more:hover { color: var(--nt-fg); }
</style>
