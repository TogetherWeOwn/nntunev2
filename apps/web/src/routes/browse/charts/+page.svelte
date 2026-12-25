<script lang="ts">
	import '#lib/design/signed-in.css';
	import { page } from '$app/state';
	import AlbumCards from '#lib/browse/AlbumCards.svelte';
	import { loadChart } from '#lib/browse/chart-view.svelte.js';
	import { chartPeriod, songRows } from '#lib/browse/charts.js';
	import ChartState from '#lib/browse/ChartState.svelte';
	import PeriodToggle from '#lib/browse/PeriodToggle.svelte';
	import { readAlbumChart, readTrackChart, type ChartTrack } from '#lib/catalogue/client.js';
	import { playTracks } from '#lib/catalogue/play.js';
	import Shelf from '#lib/catalogue/Shelf.svelte';
	import { getAppPlayer } from '#lib/player/appPlayerContext.js';
	import { currentTrack } from '#lib/player/queue.js';
	import { preferences } from '#lib/settings/preferences.svelte.js';
	import { songRadio } from '#lib/catalogue/radio-actions.js';
	import TrackTable from '#lib/ui/TrackTable.svelte';

	const SONGS_SHOWN = 10;
	const period = $derived(chartPeriod(page.url));
	const songs = loadChart(() => period, readTrackChart);
	const albums = loadChart(() => period, readAlbumChart);

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const songsHref = $derived(`/browse/charts/songs?period=${period}`);
	const albumsHref = $derived(`/browse/charts/albums?period=${period}`);
</script>

<svelte:head>
	<title>Top charts — Browse — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page" id="main-content" aria-busy={songs.view.kind === 'loading' || albums.view.kind === 'loading'}>
	<h1 class="nt-workbench-title">Top charts</h1>
	<PeriodToggle {period} />

	<div role="group" aria-labelledby="top-songs" class="songs">
		<header>
			<h2 id="top-songs">Top songs</h2>
			<a href={songsHref} aria-label="Show all Top songs">Show all</a>
		</header>
		<ChartState view={songs.view} retry={songs.retry} inline>
			{#snippet ready(items)}
				{@const shown = items.filter((item): item is ChartTrack => preferences.allows(item.track)).slice(0, SONGS_SHOWN)}
				{@const tracks = shown.map(({ track }) => track)}
				{@const rows = songRows(shown)}
				<TrackTable onradio={(row) => songs.act((session) => songRadio(player, session)(row))} {rows} label="Top songs" {playingId} onplay={(row) => songs.act((session) => playTracks(player, tracks, tracks[rows.indexOf(row)], undefined, session))} />
			{/snippet}
		</ChartState>
	</div>

	<Shelf title="Top albums" href={albumsHref}>
		<ChartState view={albums.view} retry={albums.retry} inline>
			{#snippet ready(items)}<AlbumCards items={items.slice(0, 12)} />{/snippet}
		</ChartState>
	</Shelf>
</main>

<style>
	main { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	main > :global(*) { margin-block: 0; }
	header { display: flex; align-items: baseline; justify-content: space-between; gap: var(--nt-space-px-16); }
	h2 { margin: 0; font-size: var(--nt-text-2xl); font-weight: var(--nt-weight-strong); }
	header a { color: var(--nt-fg-muted); font-size: var(--nt-text-sm); font-weight: var(--nt-weight-strong); text-decoration: none; }
	header a:hover { text-decoration: underline; }
</style>
