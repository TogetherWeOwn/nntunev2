import { getAppPlayer } from '#lib/player/appPlayerContext.js';
import { createPlayerController } from '#lib/player/controller.svelte.js';
import { createCurrentTrackFavorite } from '#lib/player/currentTrackFavorite.svelte.js';
import type { TrackLyrics } from '#lib/player/LyricsPanel.svelte';
import { activeLyricIndex, parseTrackLyrics } from '#lib/player/lyrics.js';
import { createQueue, nextTrack, type Track } from '#lib/player/queue.js';
import { clearMiniPlayerHint } from '#lib/shell/mini-player.js';
import { render } from 'svelte/server';
import { afterEach, expect, it, vi } from 'vitest';
import NowPlaying from './+page.svelte';

vi.mock('$app/navigation', () => ({ afterNavigate: vi.fn() }));
vi.mock('$app/state', () => ({ page: { state: {} } }));
vi.mock('#lib/player/appPlayerContext.js', () => ({ getAppPlayer: vi.fn() }));

const tracks: Track[] = ['first', 'second'].map((id) => ({
	id,
	title: 'Same Title',
	artist: 'Fixture Band',
	streamUrl: `/fixture/${id}`
}));

afterEach(() => {
	vi.mocked(getAppPlayer).mockReset();
	clearMiniPlayerHint();
});

function draw() {
	const player = createPlayerController(createQueue(tracks), { flush: async () => {} });
	vi.mocked(getAppPlayer).mockReturnValue(Object.assign(player, {
		currentFavorite: createCurrentTrackFavorite(player.queue), connect: {} as never
	}));
	return { player, body: (lyrics?: TrackLyrics) => render(NowPlaying, { props: { lyrics } }).body };
}

function supplied(trackId: string, ...texts: string[]): TrackLyrics {
	return {
		trackId,
		result: { source: 'embedded', cues: texts.map((text, index) => ({ atMs: index * 500, text })) }
	};
}

const lyricSummary = /<summary\b[^>]*>(?:<!--[^>]*-->|<svg\b[^>]*aria-hidden="true"[^>]*>.*?<\/svg>|\s)*Lyrics<\/summary>/s;

function expectNoLyrics(body: string) {
	expect(body).not.toMatch(lyricSummary);
}

it('omits Lyrics without a matching non-empty result', () => {
	const { body } = draw();
	expect(body()).toContain('Same Title');
	expectNoLyrics(body());
	expectNoLyrics(body(supplied('first')));
	expectNoLyrics(body(supplied('first', '', ' ')));
	const mismatched = body(supplied('second', 'Not selected yet'));
	expectNoLyrics(mismatched);
	expect(mismatched).not.toContain('Not selected yet');
});

it('renders supplied lines in order as text in a closed native disclosure', () => {
	const { body } = draw();
	const html = body(
		supplied('first', 'Paper moon', '', '<em>Blue signal\nNorth window</em>', 'Last mirror')
	);
	const panels = [...html.matchAll(/<details\b([^>]*)>(.*?)<\/details>/gs)]
		.filter(([, , panel]) => lyricSummary.test(panel));
	expect(panels).toHaveLength(1);
	const [, attributes, content] = panels[0];
	expect(attributes).not.toMatch(/\sopen\b/);
	const list = content.match(/<ol\b[^>]*>(.*?)<\/ol>/s)?.[1] ?? '';
	const lines = [...list.matchAll(/<li\b([^>]*)>(.*?)<\/li>/gs)];
	expect(lines.map(([, , text]) => text)).toEqual([
		'Paper moon',
		expect.stringMatching(/^&lt;em(?:>|&gt;)Blue signal\nNorth window&lt;\/em(?:>|&gt;)$/),
		'Last mirror'
	]);
	expect(html).not.toContain('<em>');
	const current = lines.filter(([, attrs]) => /\saria-current="true"/.test(attrs));
	expect(current.map(([, , text]) => text)).toEqual(['Paper moon']);
});

it('drops stale text when the queue advances or clears and accepts the new selected result', () => {
	const { body, player } = draw();
	const first = supplied('first', 'Old line');
	const second = supplied('second', 'New line');
	expect(body(first)).toContain('Old line');

	expect(player.commitQueue(nextTrack(player.queue.snapshot), 'select')).toBe(true);
	const stale = body(first);
	expectNoLyrics(stale);
	expect(stale).not.toContain('Old line');
	expect(body(second)).toContain('New line');

	expect(player.commitQueue(createQueue([]), 'clear')).toBe(true);
	const empty = body(second);
	expectNoLyrics(empty);
	expect(empty).not.toContain('New line');
});

it('uses the camelCase lyrics contract and clears the highlight at an empty cue', () => {
	const id = '11111111-2222-4333-8444-555555555555';
	const result = {
		trackId: id, source: 'lrclib', synced: true, instrumental: false, plain: 'First\nLast',
		lines: [{ tMs: 500, text: 'First' }, { tMs: 1000, text: '' }, { tMs: 1500, text: 'Last' }]
	};
	const parsed = parseTrackLyrics(id, result);
	expect(parsed?.lines).toEqual(result.lines);
	expect([0, 500, 1010, 1510].map((time) => activeLyricIndex(parsed?.lines ?? [], time))).toEqual([-1, 0, 1, 2]);
	expect(parseTrackLyrics('11111111-2222-4333-8444-555555555556', result)).toBeNull();
	expect(parseTrackLyrics(id, { ...result, trackId: undefined, track_id: id })).toBeNull();
});
