<script lang="ts">
	import '../design/signed-in.css';
	import { page } from '$app/state';
	import { readTrackChart, readTrending, type ChartTrack } from '../catalogue/client.js';
	import { playAll, playTracks } from '../catalogue/play.js';
	import Icon from '../design/Icon.svelte';
	import { getAppPlayer } from '../player/appPlayerContext.js';
	import { currentTrack } from '../player/queue.js';
	import { preferences } from '../settings/preferences.svelte.js';
	import ActionRow from '../ui/ActionRow.svelte';
	import CollectionHeader from '../ui/CollectionHeader.svelte';
	import { songRadio } from '../catalogue/radio-actions.js';
	import TrackTable from '../ui/TrackTable.svelte';
	import { rowsSummary } from '../ui/track-table.js';
	import { loadChart } from './chart-view.svelte.js';
	import { chartPeriod, songRows } from './charts.js';
	import ChartState from './ChartState.svelte';
	import PeriodToggle from './PeriodToggle.svelte';

	let { title, icon, trending = false }: { title: string; icon: 'list-music' | 'timer'; trending?: boolean } = $props();

	const period = $derived(chartPeriod(page.url));
	const chart = loadChart(
		() => (trending ? 'trending' : period),
		(client, key, signal) => (key === 'trending' ? readTrending(client, signal) : readTrackChart(client, key, signal))
	);

	const player = getAppPlayer();
	const queueStore = player.queue;
	const playingId = $derived(currentTrack($queueStore)?.id ?? null);
	const loaded = $derived(chart.view.kind === 'ready' ? chart.view.items.filter((item): item is ChartTrack => preferences.allows(item.track)) : []);
	const rows = $derived(songRows(loaded));
	const tracks = $derived(loaded.map(({ track }) => track));
</script>

<svelte:head>
	<title>{title} — Browse — NNTune</title>
</svelte:head>

<main class="nt-workbench-page nt-signed-page" id="main-content" aria-busy={chart.view.kind === 'loading'}>
	<CollectionHeader eyebrow="Chart" {title} tint="var(--nt-accent)">
		{#snippet cover()}<div class="cover"><Icon name={icon} size={96} /></div>{/snippet}
		{#snippet meta()}
			{#if !trending}<span>{period === 'day' ? 'Today' : 'This week'}</span>{/if}
			{#if rows.length}<span>{rowsSummary(rows)}</span>{/if}
		{/snippet}
	</CollectionHeader>
	{#if !trending}<PeriodToggle {period} all />{/if}
	<ChartState view={chart.view} retry={chart.retry}>
		{#snippet ready()}
			<ActionRow playLabel={`Play ${title}`} onplay={() => chart.act((session) => playAll(player, tracks, undefined, session))} />
			<TrackTable onradio={(row) => chart.act((session) => songRadio(player, session)(row))} {rows} label={title} {playingId} onplay={(row) => chart.act((session) => playTracks(player, tracks, tracks[rows.indexOf(row)], undefined, session))} />
		{/snippet}
	</ChartState>
</main>

<style>
	main { display: grid; align-content: start; gap: var(--nt-space-px-24); }
	.cover { display: grid; place-items: center; background: linear-gradient(135deg, var(--nt-accent), color-mix(in oklab, var(--nt-accent) 45%, var(--nt-shell-pane))); color: var(--nt-accent-fg); }
</style>
