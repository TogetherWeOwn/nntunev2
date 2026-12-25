import { afterEach, beforeEach, expect, test, vi } from 'vitest';

import type { PlayPiece } from '../../api/client.js';
import type { Scoped, WorkletLink, WorkletStatus } from './link.js';
import { Playback } from './playback.js';

const DURATION_MS = 200_000;
const EVEN = Array.from({ length: 21 }, (_, n) => n * 10_000);
const RING_MS = 2_000;
const FRAME_MS = 93;

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

/**
 * A worklet that reports after every message and every 250 ms, and decodes a moment after each piece. `starts` holds where each piece begins. The
 * frame on that border needs both pieces, so decoding that begins at a piece begins one frame later.
 */
async function open(starts = EVEN, fetchMs = 100) {
	const requests: number[] = [];
	const status: WorkletStatus = {
		state: 'paused', fault: 0, positionMs: 0, decodedUntilMs: 0, hasInfo: false, starved: true, queued: 0, seekReady: false, seekSeq: 0, lateMs: -1, at: 0
	};
	let first = -1;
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
			if (end > target) Object.assign(status, { seekReady: true, positionMs: target });
			status.decodedUntilMs = Math.min(end, target + RING_MS);
			if (end < target + RING_MS) Object.assign(status, { starved: true, queued: 0 });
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
				Object.assign(status, { starved: false, queued: status.queued + 1 });
				setTimeout(decode, 5, msg.n);
			}
			report();
		}
	};
	const playback = new Playback({
		playId: 'play',
		session: 1,
		durationMs: DURATION_MS,
		link: link as unknown as WorkletLink,
		context: { state: 'running', currentTime: 0, resume: async () => {} } as unknown as AudioContext,
		setVolume: () => {},
		idle: () => {},
		fetchPiece: (n, signal) => {
			requests.push(n);
			return new Promise<PlayPiece>((resolve, reject) => {
				setTimeout(() => resolve({ kind: 'piece', bytes: new ArrayBuffer(8) }), fetchMs);
				signal.addEventListener('abort', () => reject(signal.reason));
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
		status.decodedUntilMs += ms;
		await vi.advanceTimersByTimeAsync(300);
	};
	return { playback, requests, jump, listen };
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

test.each([20, 180])('a second jump %i ms later into the piece on its way does not ask for it again', async (gapMs) => {
	const { playback, requests, jump } = await open();
	void playback.seek(31_000);
	await vi.advanceTimersByTimeAsync(gapMs);
	await jump(32_000);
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
	await listen(3_000);
	expect(requests).toEqual([0]);
	void playback.seek(31_000);
	await vi.advanceTimersByTimeAsync(loadMs + 1_000);
	await listen(1_900);
	expect(requests).toEqual([0, 3]);
	await listen(100);
	expect(requests).toEqual([0, 3, 4]);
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

test('a jump into the frame on a border between two pieces lands', async () => {
	const { requests, jump } = await open();
	await jump(49_500);
	await jump(50_050);
	expect(requests).toEqual([0, 4, 5]);
});
