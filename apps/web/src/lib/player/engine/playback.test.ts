import { setFlagsFromString } from 'node:v8';
import { runInNewContext } from 'node:vm';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';

import type { PlayPiece } from '../../api/client.js';
import type { Scoped, WorkletLink, WorkletStatus } from './link.js';
import { CACHE_PIECES } from './pieceCache.js';
import { Playback } from './playback.js';

const EVEN = Array.from({ length: 21 }, (_, n) => n * 10_000);
const RING_MS = 2_000;
const FRAME_MS = 93;

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

/**
 * A worklet that reports after every message and every 250 ms. `starts` holds where each piece begins. The frame on
 * that border needs both pieces, so decoding that begins at a piece begins one frame later.
 */
async function open(starts = EVEN, fetchMs = 100) {
	const requests: number[] = [];
	const pieces: WeakRef<ArrayBuffer>[] = [];
	const status: WorkletStatus = {
		state: 'paused', fault: 0, positionMs: 0, decodedUntilMs: 0, hasInfo: false, starved: true, queued: 0, seekReady: false, seekSeq: 0, lateMs: -1, at: 0
	};
	let first = -1;
	let last = -1;
	let target = 0;
	let allowLate = true;
	const report = () => {
		const sent = { ...status };
		setTimeout(() => link.handlers?.onStatus(sent), 1);
	};
	const decode = (n: number) => {
		if (status.lateMs >= 0) return;
		const start = n === 0 ? 0 : starts[n]! + FRAME_MS;
		const end = starts[n + 1]!;
		status.hasInfo = true;
		if (n === first && start > target && !allowLate) status.lateMs = start;
		else {
			if (end > target) status.seekReady = true;
			status.decodedUntilMs = Math.min(end, status.positionMs + RING_MS);
			if (end < status.positionMs + RING_MS) Object.assign(status, { starved: true, queued: 0 });
		}
		report();
	};
	const link = {
		handlers: null as WorkletLink['handlers'],
		call: async (msg: Scoped) => {
			if (msg.type !== 'seek') return { code: 0 };
			first = -1;
			target = msg.ms;
			allowLate = msg.allowLate;
			Object.assign(status, { starved: true, queued: 0, seekReady: false, seekSeq: msg.seq, lateMs: -1, positionMs: msg.ms, decodedUntilMs: msg.ms });
			const reply = new Promise((resolve) => setTimeout(resolve, 1, { code: 0 }));
			report();
			return reply;
		},
		post: (msg: Scoped) => {
			if (msg.type === 'piece') {
				if (first < 0) first = msg.n;
				last = msg.n;
				Object.assign(status, { starved: false, queued: status.queued + 1 });
				setTimeout(decode, 5, msg.n);
			}
			report();
		}
	};
	const playback = new Playback({
		playId: 'play',
		session: 1,
		durationMs: starts.at(-1)!,
		link: link as unknown as WorkletLink,
		context: { state: 'running', currentTime: 0, resume: async () => {} } as unknown as AudioContext,
		setVolume: () => {},
		idle: () => {},
		fetchPiece: (n, signal) => {
			requests.push(n);
			return new Promise<PlayPiece>((resolve, reject) => {
				const cancel = () => reject(signal.reason);
				signal.addEventListener('abort', cancel);
				setTimeout(() => {
					signal.removeEventListener('abort', cancel);
					const bytes = new ArrayBuffer(8);
					pieces.push(new WeakRef(bytes));
					resolve({ kind: 'piece', bytes });
				}, fetchMs);
			});
		}
	});
	setInterval(report, 250);
	void playback.start();
	await vi.advanceTimersByTimeAsync(1_000 + fetchMs);
	const jump = async (ms: number) => {
		const landed = vi.fn();
		void playback.seek(ms).then(landed);
		await vi.advanceTimersByTimeAsync(2_000);
		expect(landed).toHaveBeenCalledOnce();
		expect(playback.positionMs()).toBe(ms);
	};
	const listen = async (ms: number) => {
		status.positionMs += ms;
		status.decodedUntilMs = Math.min(starts[last + 1]!, status.positionMs + RING_MS);
		status.queued = last + 2 - starts.findIndex((start) => start > status.decodedUntilMs);
		await vi.advanceTimersByTimeAsync(300);
	};
	return { playback, requests, pieces, jump, listen };
}

test('a report sent before the first piece arrives does not ask for the second one', async () => {
	const { requests } = await open(EVEN, 0);
	expect(requests).toEqual([0]);
});

test('a drag asks for the piece where it starts and the piece where it rests', async () => {
	const { playback, requests } = await open();
	for (let ms = 31_000; ms <= 151_000; ms += 10_000) {
		void playback.seek(ms);
		await vi.advanceTimersByTimeAsync(50);
	}
	await vi.advanceTimersByTimeAsync(2_000);
	expect(requests).toEqual([0, 3, 15]);
	expect(playback.positionMs()).toBe(151_000);
});

test.each([20, 180])('a second jump %i ms later into the piece on its way takes that one without a wait', async (gapMs) => {
	const { playback, requests } = await open();
	const landed = vi.fn();
	void playback.seek(31_000);
	await vi.advanceTimersByTimeAsync(gapMs);
	void playback.seek(32_000).then(landed);
	await vi.advanceTimersByTimeAsync(150);
	expect(landed).toHaveBeenCalledOnce();
	expect(requests).toEqual([0, 3]);
});

test('a drag to exactly 30 seconds in a 41-second track keeps piece 3 in flight', async () => {
	const { playback, requests, jump } = await open([0, 10_000, 20_000, 30_000 - FRAME_MS, 40_000, 41_000]);
	void playback.seek(31_000);
	await vi.advanceTimersByTimeAsync(50);
	await jump(30_000);
	expect(requests).toEqual([0, 3]);
});

test('a jump asks for one piece while that piece still holds enough audio', async () => {
	const { requests, jump } = await open();
	await jump(31_000);
	expect(requests).toEqual([0, 3]);
});

test.each([
	{ loadMs: 6_000, rate: 1 },
	{ loadMs: 3_000, rate: 2 }
])('a listener who stays after a jump gets the next piece $loadMs ms earlier at speed $rate', async ({ loadMs, rate }) => {
	const { playback, requests, listen } = await open(EVEN, loadMs);
	playback.setRate(rate);
	await listen(1_900);
	expect(requests).toEqual([0]);
	void playback.seek(31_000);
	await vi.advanceTimersByTimeAsync(loadMs + 1_000);
	await listen(1_900);
	expect(requests).toEqual([0, 3]);
	await listen(100);
	expect(requests).toEqual([0, 3, 4]);
});

test('a listener who stays after a slow start gets the next piece earlier', async () => {
	const { requests, listen } = await open(EVEN, 6_000);
	await listen(1_900);
	expect(requests).toEqual([0]);
	await listen(100);
	expect(requests).toEqual([0, 1]);
});

test('a fast start asks for one piece until read-ahead reaches the next', async () => {
	const { requests, listen } = await open(EVEN, 500);
	expect(requests).toEqual([0]);
	await listen(4_400);
	expect(requests).toEqual([0]);
	await listen(100);
	expect(requests).toEqual([0, 1]);
});

test('a jump reads on when its place lies past the end of the first piece', async () => {
	const starts = EVEN.with(4, 38_000);
	const { requests, jump } = await open(starts);
	await jump(39_000);
	expect(requests).toEqual([0, 3, 4]);
});

test('a jump that lands late steps back, and the next jump starts from the right piece', async () => {
	const starts = EVEN.with(5, 56_000).with(6, 65_000);
	const { requests, jump } = await open(starts);
	await jump(52_000);
	expect(requests).toEqual([0, 5, 4]);
	await jump(64_000);
	expect(requests).toEqual([0, 5, 4, 6]);
});

function slowBuild() {
	// Ten one-minute sections, from 400 to 1120 kbps. Each piece holds 1/60 of the bytes.
	const rates = Array.from({ length: 10 }, (_, i) => (400 + 80 * i) / 8);
	const pieceBytes = rates.reduce((sum, bytesPerMs) => sum + bytesPerMs * 60_000, 0) / 60;
	const starts = [0];
	let bytes = 0;
	for (const [minute, bytesPerMs] of rates.entries()) {
		const end = bytes + bytesPerMs * 60_000;
		while (starts.length * pieceBytes <= end) {
			const offset = (starts.length * pieceBytes - bytes) / bytesPerMs;
			starts.push(minute * 60_000 + Math.round(offset));
		}
		bytes = end;
	}
	return starts;
}

test('a jump into a ten-minute slow build skips the pieces between late guesses', async () => {
	const { requests, jump } = await open(slowBuild());
	await jump(290_000);
	expect(requests).toEqual([0, 29, 23, 21]);
});

test('ten jumps through a slow build use the borders learned on earlier jumps', async () => {
	const { requests, jump } = await open(slowBuild());
	for (let ms = 50_000; ms <= 500_000; ms += 50_000) await jump(ms);
	expect(requests).toEqual([0, 5, 2, 3, 6, 10, 9, 14, 13, 18, 17, 23, 22, 28, 27, 33, 34, 40, 39, 46, 45]);
});

test('learning a long first piece keeps nearby jumps and distant replays in the cache', async () => {
	const starts = EVEN.slice(0, 13).with(1, 17_000).with(2, 27_000);
	const { requests, jump } = await open(starts);
	await jump(81_000);
	await jump(11_000);
	await jump(21_000);
	expect(requests).toEqual([0, 8, 1]);
	await jump(81_000);
	expect(requests).toEqual([0, 8, 1]);
});

test('a jump between two landings in the same piece stays in the cache', async () => {
	const { requests, jump } = await open(EVEN.slice(0, 13).with(1, 17_000).with(2, 27_000));
	await jump(84_000);
	await jump(81_000);
	await jump(11_000);
	await jump(82_000);
	expect(requests).toEqual([0, 8, 1]);
});

test('after stepping back, the next download starts in time to outlast the cached piece', async () => {
	const starts = [0, 17_500, 27_500, 36_250, 45_000, 53_750, 62_500, 71_250, 80_000];
	const loadMs = 8_200;
	const { playback, requests, listen } = await open(starts, loadMs);
	void playback.seek(62_000);
	await vi.advanceTimersByTimeAsync(2 * loadMs + 50);
	await listen(500);
	expect(requests).toEqual([0, 6, 5, 7]);
});

test('a jump into the frame on a border between two pieces lands', async () => {
	const { requests, jump } = await open();
	await jump(49_500);
	await jump(50_050);
	expect(requests).toEqual([0, 4, 5]);
});

test('listening on without a jump holds no more pieces than the cache keeps', async () => {
	const { playback, pieces, listen } = await open();
	for (let i = 0; i < 40; i++) await listen(4_000);
	expect(pieces.length).toBeGreaterThan(2 * CACHE_PIECES);
	vi.useRealTimers();
	await new Promise((resolve) => setTimeout(resolve));
	setFlagsFromString('--expose-gc');
	runInNewContext('gc')();
	expect(pieces.filter((piece) => piece.deref()).length).toBeLessThanOrEqual(CACHE_PIECES);
	expect(playback.positionMs()).toBe(160_000);
});
