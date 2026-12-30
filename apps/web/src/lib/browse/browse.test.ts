import { createRawSnippet } from 'svelte';
import { render } from 'svelte/server';
import { describe, expect, it, vi } from 'vitest';
import type { ChartTrack } from '../catalogue/client.js';
import BrowseTiles from './BrowseTiles.svelte';
import type { ChartView } from './chart-view.svelte.js';
import ChartState from './ChartState.svelte';
import { chartPeriod, songRows } from './charts.js';
import { BROWSE_TILES, GENRES_ENABLED, visibleTiles } from './tiles.js';

const chartPage = vi.hoisted(() => ({ url: new URL('https://nntune.com/browse/charts/songs?period=day') }));
vi.mock('$app/state', () => ({ page: chartPage }));

const ready = createRawSnippet(() => ({ render: () => '<p>loaded rows</p>' }));
const state = (view: ChartView<number>, inline = false) => render(ChartState, { props: { view, retry: () => {}, ready, inline } as never }).body;

describe('browse tiles', () => {
	it('ships with genres off and hides the genre and mood tiles', () => {
		expect(GENRES_ENABLED).toBe(false);
		expect(visibleTiles().map((tile) => tile.title)).toEqual(['New on NNTune', 'Top songs', 'Top albums', 'New and trending']);
		expect(BROWSE_TILES.filter((tile) => tile.genres).map((tile) => tile.title)).toEqual(['Genres', 'Moods']);
	});

	it('shows the genre and mood tiles once the flag is on', () => {
		expect(visibleTiles(true)).toHaveLength(BROWSE_TILES.length);
	});

	it('links each visible tile and leaves the hidden ones out of the page', () => {
		const html = render(BrowseTiles).body;
		expect([...html.matchAll(/href="([^"]+)"/g)].map(([, href]) => href)).toEqual(
			['/library/tracks', '/browse/charts/songs', '/browse/charts/albums', '/browse/new-and-trending']
		);
		expect(html).not.toContain('Genres');
		expect(html).not.toContain('Moods');
	});
});

describe('chart states', () => {
	it('an empty chart says charts fill up and offers Find songs', () => {
		const html = state({ kind: 'ready', items: [] });
		expect(html).toContain('Charts fill up as more members listen');
		expect(html).toContain('href="/search"');
		expect(html).not.toContain('loaded rows');
	});

	it('an empty chart beside another is one line, not a full empty state', () => {
		const html = state({ kind: 'ready', items: [] }, true);
		expect(html).toContain('Charts fill up as more members listen.');
		expect(html).toContain('href="/search"');
		expect(html).not.toContain('<h2');
	});

	it('a loaded chart renders its rows, and a failed one offers a retry', () => {
		expect(state({ kind: 'ready', items: [1] })).toContain('loaded rows');
		const failed = state({ kind: 'error', reference: 'req_1' });
		expect(failed).toContain('role="alert"');
		expect(failed).toContain('Try again');
	});

	it('asks a signed-out visitor to sign in', () => {
		const html = state({ kind: 'signin' });
		expect(html).toContain('href="/login?next=%2Fbrowse%2Fcharts%2Fsongs%3Fperiod%3Dday"');
		expect(html).toContain('we will bring you back');
	});

	it('offers plain sign-in when the encoded chart URL cannot be kept', () => {
		const search = chartPage.url.search;
		try {
			chartPage.url.searchParams.set('campaign', '音'.repeat(250));
			const html = state({ kind: 'signin' });
			expect(html).toContain('href="/login"');
			expect(html).not.toContain('bring you back');
		} finally {
			chartPage.url.search = search;
		}
	});
});

describe('chart rows', () => {
	const item = (rank: number, overrides: Partial<ChartTrack['track']> = {}): ChartTrack => ({
		rank, plays: 10,
		track: { mbid: `m${rank}`, title: `Song ${rank}`, artist: 'Aurora', artist_mbid: 'a1', release_mbid: 'r1', release: 'Glass', year: null, duration_ms: 1000,
			medium_no: null, track_no: null, art_url: null, available: true, ...overrides }
	});

	it('plays the Library id when the API gave one and links the artist and album', () => {
		const [row] = songRows([item(1, { track_id: 't1' })]);
		expect(row).toMatchObject({ key: '1', id: 't1', recordingMbid: 'm1', artistMbid: 'a1', artistHref: '/artist/a1', albumHref: '/album/r1', playable: true });
	});

	it('reads the period from the query and falls back to the weekly chart', () => {
		expect(chartPeriod({ searchParams: new URLSearchParams('period=day') })).toBe('day');
		expect(chartPeriod({ searchParams: new URLSearchParams('period=year') })).toBe('week');
		expect(chartPeriod({ searchParams: new URLSearchParams() })).toBe('week');
	});
});
