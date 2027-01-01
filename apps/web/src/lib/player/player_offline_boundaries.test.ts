import { expect, test, vi } from 'vitest';
import { readAbsoluteSeek, writeAbsoluteSeek } from './absoluteSeek.js';
import { cacheControlFor, type MediaKind } from './cacheHeaders.js';
import { createLivePlaybackSpeed } from './livePlaybackSpeed.js';
import { activeLyricIndex } from './lyrics.js';
import { createPendingShareSeek } from './pendingShareSeek.js';
import { createPlayback } from './playback.js';
import { parsePlaybackSpeed } from './playbackSpeed.js';
import { createQueueShare } from './queueShare.js';
import { createRecentlyPlayedStore } from './recentlyPlayed.js';
import { jumpMedia } from './relativeJump.js';
import { resolveTrackLinearGain } from './replayGain.js';
import { restartIsAvailable } from './restartAvailability.js';
import { createResumeStore } from './resume.js';
import { SeekController } from './seekController.js';
import { buildShareQuery, parseTimestampParam } from './shareTimestamp.js';

type TestMedia = Pick<HTMLAudioElement, 'currentTime' | 'duration' | 'seeking' | 'error' | 'seekable'>;

function media(start = 0, end = 100): TestMedia {
	return { currentTime: 10, duration: 100, seeking: false, error: null,
		seekable: { length: 1, start: () => start, end: () => end } };
}

test('an unknown cache kind cannot grant public caching', () => {
	expect(cacheControlFor('unknown' as MediaKind)).toBe('no-store');
});

test('timestamp parsing and building enforce the same numeric range', () => {
	expect(parseTimestampParam(`${'9'.repeat(310)}:00`)).toBeNull();
	expect(parseTimestampParam('9007199254740992')).toBeNull();
	expect(() => buildShareQuery('a', 1e21)).toThrow(RangeError);
	expect(parseTimestampParam('1:02:03')).toBe(3723);
});

test('lyrics activate at the exact playback second of each cue and never earlier', () => {
	const lines = [{ tMs: 117, text: 'First' }, { tMs: 1001, text: 'Second' }, { tMs: 1003, text: 'Third' }];
	const seconds = [0.11699999999999999, 0.117, 1.00075, 1.001, 1.00275, 1.003];
	expect(seconds.map((elapsed) => activeLyricIndex(lines, elapsed))).toEqual([-1, 0, 0, 1, 1, 2]);
});

test('invalid seek arguments and unusable ranges never authorize native seeking', () => {
	const audio = media();
	expect(writeAbsoluteSeek(audio, Infinity, () => true)).not.toBe('');
	expect(audio.currentTime).toBe(10);
	expect(jumpMedia(audio, 'forward', undefined, undefined, -3).kind).toBe('unavailable');
	expect(audio.currentTime).toBe(10);
	expect(readAbsoluteSeek(media(0, Infinity)).enabled).toBe(false);
	expect(jumpMedia(media(20, 20), 'forward').kind).toBe('unavailable');
	expect(jumpMedia({ ...media(), error: {} as MediaError }, 'forward').kind).toBe('unavailable');
	expect(restartIsAvailable(media(0, 0) as HTMLAudioElement)).toBe(false);
});

test.each(['success', 'failure'])('late play %s is ignored after a same-element source swap', async (outcome) => {
	let source = '/a';
	const play = vi.fn(async () => {
		source = '/b';
		if (outcome === 'failure') throw new Error('retired source failed');
	});
	const element = { play, pause: vi.fn(), load: vi.fn(), getAttribute: () => source };
	const onPlaybackStarted = vi.fn();
	const onPlaybackFailure = vi.fn();
	const playback = createPlayback({ audio: () => element, flush: async () => {}, onPlaybackStarted, onPlaybackFailure });
	await playback.play();
	expect(play).toHaveBeenCalledOnce();
	expect(onPlaybackStarted).not.toHaveBeenCalled();
	expect(onPlaybackFailure).not.toHaveBeenCalled();
});

test('a temporary storage read failure does not overwrite resume or recent history', () => {
	const getItem = vi.fn(() => { throw Error('unavailable'); });
	const storage = { getItem, setItem: vi.fn(), removeItem: vi.fn() };
	createResumeStore({ storage }).save('new', 10);
	createRecentlyPlayedStore({ storage }).record('new', 10);
	expect(storage.setItem).not.toHaveBeenCalled();
});

test('a seek deadline settles before late headers and releases the late body', async () => {
	expect(() => new SeekController('/audio', undefined, { deadlineMs: 2 ** 31 })).toThrow(RangeError);
	vi.useFakeTimers();
	try {
		let respond!: (response: Response) => void;
		const seek = new SeekController('/audio', () => new Promise((resolve) => { respond = resolve; }), { deadlineMs: 10 });
		const result = seek.seek(0, 0).catch((error: unknown) => error);
		await vi.advanceTimersByTimeAsync(10);
		expect(seek.pending).toBe(false);
		expect(await result).toMatchObject({ name: 'TimeoutError' });
		const cancel = vi.fn();
		respond(new Response(new ReadableStream({ cancel }), { status: 500 }));
		await Promise.resolve();
		expect(cancel).toHaveBeenCalledOnce();
	} finally {
		vi.useRealTimers();
	}
});
