import { setFlagsFromString } from 'node:v8';
import { runInNewContext } from 'node:vm';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';

import { ApiClient, type PlayPiece } from '../../api/client.js';
import type { Scoped, WorkletLink, WorkletStatus } from './link.js';
import { CACHE_PIECES } from './pieceCache.js';
import { Playback } from './playback.js';
import type { PieceReader } from './types.js';

const EVEN = Array.from({ length: 21 }, (_, n) => n * 10_000);
const RING_MS = 2_000;
const FRAME_MS = 93;

/** The answer for one piece, sent by hand a part at a time. */
function arriving() {
	let body!: ReadableStreamDefaultController<Uint8Array>;
	const response = new Response(new ReadableStream<Uint8Array>({ start: (controller) => void (body = controller) }));
	return {
		response,
		part: async (byte: number) => {
			body.enqueue(Uint8Array.of(byte));
			await vi.advanceTimersByTimeAsync(20);
		},
		end: async () => {
			body.close();
			await vi.advanceTimersByTimeAsync(20);
		},
		breakOff: async () => {
			body.error(new TypeError('network error'));
			await vi.advanceTimersByTimeAsync(20);
		}
	};
}
type Arriving = ReturnType<typeof arriving>;

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

/** A worklet that reports after every message and every 250 ms. `starts` holds where each piece begins. The frame on
 * that border needs both pieces, so decoding that begins at a piece begins one frame later. `answers` holds the pieces
 * a test sends by hand, one entry for each request. The first part of a piece holds its first second. */
async function open(starts = EVEN, fetchMs = 100, answers: Record<number, Arriving[]> = {}, pieceParts = true, audioEndMs = starts.at(-1)!, shortPieces = false, refusal?: number) {
	const startOf = (n: number) => n >= 500_000 ? (n - 500_000) * 2_000 : starts[n]!;
	const requests: number[] = [];
	const sent: string[] = [];
	const pieces: WeakRef<ArrayBuffer>[] = [];
	const status: WorkletStatus = {
		state: 'paused', fault: 0, positionMs: 0, decodedUntilMs: 0, hasInfo: false, starved: true, queued: 0, seekReady: false, seekSeq: 0, lateMs: -1, at: 0
	};
	let first = -1;
	let last = -1;
	let target = 0;
	let allowLate = true;
	let finished = false;
	const report = () => {
		const sent = { ...status };
		setTimeout(() => link.handlers?.onStatus(sent), 1);
	};
	const decode = (n: number) => {
		if (status.lateMs >= 0) return;
		const start = n === 0 ? 0 : startOf(n) + FRAME_MS;
		const end = Math.min(startOf(n + 1), audioEndMs);
		status.hasInfo = true;
		if (n === first && start >= end) Object.assign(status, { starved: true, queued: 0 });
		else if (n === first && start > target && !allowLate) status.lateMs = start;
		else {
			if (end > target) status.seekReady = true;
			status.decodedUntilMs = Math.min(end, status.positionMs + RING_MS);
			if (n < 500_000 && end < status.positionMs + RING_MS) Object.assign(status, { starved: true, queued: 0 });
		}
		if (finished && status.starved && status.queued === 0 && !status.seekReady) status.state = 'ended';
		report();
	};
	const link = {
		pieceParts,
		handlers: null as WorkletLink['handlers'],
		call: async (msg: Scoped) => {
			if (msg.type !== 'seek') return { code: 0 };
			sent.push('seek');
			first = -1;
			finished = false;
			status.state = 'paused';
			target = msg.ms;
			allowLate = msg.allowLate;
			Object.assign(status, { starved: true, queued: 0, seekReady: false, seekSeq: msg.seq, lateMs: -1, positionMs: msg.ms, decodedUntilMs: msg.ms });
			const reply = new Promise((resolve) => setTimeout(resolve, 1, { code: 0 }));
			report();
			return reply;
		},
		post: (msg: Scoped) => {
			if (msg.type === 'finish') finished = true;
			if (msg.type === 'piece') {
				if (answers[msg.n]) sent.push(`${msg.n}:${msg.first ? 'first ' : ''}${[...new Uint8Array(msg.bytes)]}${msg.last ? ' last' : ''}`);
				if (first < 0) first = msg.n;
				if (msg.last) {
					last = msg.n;
					Object.assign(status, { starved: false, queued: status.queued + 1 });
					setTimeout(decode, 5, msg.n);
				} else {
					status.hasInfo = true;
					if (msg.n === first && starts[msg.n]! + FRAME_MS > target && !allowLate) status.lateMs = starts[msg.n]! + FRAME_MS;
					else if (target >= starts[msg.n]! && target < starts[msg.n]! + 1_000) status.seekReady = true;
				}
			}
			report();
		}
	};
	const playback = new Playback({
		playId: 'play',
		session: 1,
		durationMs: starts.at(-1)!,
		shortPieces,
		link: link as unknown as WorkletLink,
		context: { state: 'running', currentTime: 0, resume: async () => {} } as unknown as AudioContext,
		setVolume: () => {},
		idle: () => {},
		fetchPiece: (n, signal, read: PieceReader) => {
			requests.push(n);
			const answer = answers[n]?.shift();
			if (answer) return read(answer.response).then((bytes) => ({ kind: 'piece', bytes }));
			return new Promise<PlayPiece>((resolve, reject) => {
				const cancel = () => reject(signal.reason);
				signal.addEventListener('abort', cancel);
				setTimeout(() => {
					signal.removeEventListener('abort', cancel);
					if (n === 500_016 && refusal) {
						const client = new ApiClient({ baseUrl: '', fetchFn: async () => Response.json(
							{ code: refusal === 404 ? 'not_found' : 'forbidden', message: 'not found', retryable: false },
							{ status: refusal }
						) });
						return resolve(client.fetchPlayPiece('track', 'tab', 'play', n, signal, read));
					}
					if (n * 10_000 >= starts.at(-1)!) return resolve({ kind: 'not_found' });
					const bytes = new ArrayBuffer(8);
					pieces.push(new WeakRef(bytes));
					if (refusal && n === 0) return resolve(read(new Response(bytes, {
						headers: { 'x-nntune-short-pieces': '1' }
					})).then((bytes) => ({ kind: 'piece' as const, bytes })));
					resolve({ kind: 'piece', bytes });
				}, fetchMs);
			});
		}
	});
	setInterval(report, 250);
	const started = vi.fn();
	void playback.start().then(started);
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
		status.decodedUntilMs = Math.min(startOf(last + 1), status.positionMs + RING_MS);
		status.queued = last >= 500_000 ? 0 : last + 2 - starts.findIndex((start) => start > status.decodedUntilMs);
		await vi.advanceTimersByTimeAsync(300);
	};
	return { playback, requests, sent, pieces, started, jump, listen };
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

const BUILD_RATES = Array.from({ length: 10 }, (_, i) => (400 + 80 * i) / 8);

// Ten one-minute sections. Each piece holds 1/60 of the bytes.
function varyingBitrate(rates: number[]) {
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
	const { requests, jump } = await open(varyingBitrate(BUILD_RATES));
	await jump(290_000);
	expect(requests).toEqual([0, 29, 23, 21]);
});

test('ten jumps through a slow build use the borders learned on earlier jumps', async () => {
	const { requests, jump } = await open(varyingBitrate(BUILD_RATES));
	for (let ms = 50_000; ms <= 500_000; ms += 50_000) await jump(ms);
	expect(requests).toEqual([0, 5, 2, 3, 6, 10, 9, 14, 13, 18, 17, 23, 22, 28, 27, 33, 34, 40, 39, 46, 45]);
});

test.each([190_000, 290_000, 390_000])('a ten-minute fade reaches %i ms in at most four requests', async (ms) => {
	const starts = varyingBitrate(BUILD_RATES.toReversed());
	const { requests, jump } = await open(starts);
	await jump(ms);
	const target = starts.findIndex((start) => start > ms) - 1;
	expect(requests.slice(1)).toContain(target);
	expect(requests.slice(1).length).toBeLessThanOrEqual(4);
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

test('a jump into the end of a frame that starts in the piece before steps back to it', async () => {
	const { playback, requests, jump } = await open([0, 10_000, 20_340, 20_400]);
	const ended = vi.fn();
	playback.addEventListener('ended', ended);
	await jump(20_380);
	expect(requests).toEqual([0, 2, 1]);
	expect(ended).not.toHaveBeenCalled();
});

test('in a track of exactly 30 seconds, that jump steps back when no piece is left', async () => {
	const { requests, jump } = await open([0, 10_000, 29_960, 30_000]);
	await jump(29_980);
	expect(requests).toEqual([0, 2, 3, 1, 3]);
});

test('a jump past the end of audio that is shorter than its track ends the song', async () => {
	const { playback, requests } = await open([0, 10_000, 20_000, 29_000], 100, {}, true, 25_000);
	const [landed, ended] = [vi.fn(), vi.fn()];
	playback.addEventListener('ended', ended);
	void playback.seek(28_000).then(landed);
	await vi.advanceTimersByTimeAsync(3_000);
	expect(landed).toHaveBeenCalledOnce();
	expect(ended).toHaveBeenCalledOnce();
	expect(requests).toEqual([0, 2, 1]);
});

test('a worklet without part support gets just one complete piece after a rollback', async () => {
	const answer = arriving();
	const { started, sent } = await open(EVEN, 100, { 0: [answer] }, false);
	await answer.part(1);
	await answer.part(2);
	expect(sent).toEqual([]);
	await answer.end();
	expect(sent).toEqual(['0:first 1,2 last']);
	expect(started).toHaveBeenCalledOnce();
});

test('the player starts on the first part of a piece, before the rest arrives', async () => {
	const answer = arriving();
	const { started, requests, sent } = await open(EVEN, 100, { 0: [answer] });
	expect(started).not.toHaveBeenCalled();
	await answer.part(1);
	expect(started).toHaveBeenCalledOnce();
	await answer.part(2);
	await vi.advanceTimersByTimeAsync(1_000);
	expect(requests).toEqual([0]);
	await answer.end();
	expect(sent).toEqual(['0:first 1', '0:2', '0: last']);
});

test('a piece that breaks off is asked for again and starts over in the worklet', async () => {
	const [broken, whole] = [arriving(), arriving()];
	const { playback, requests, sent } = await open(EVEN, 100, { 0: [broken, whole] });
	await broken.part(1);
	await broken.breakOff();
	expect(requests).toEqual([0]);
	await vi.advanceTimersByTimeAsync(1_000);
	expect(requests).toEqual([0, 0]);
	await whole.part(1);
	await whole.part(2);
	await whole.end();
	expect(sent).toEqual(['0:first 1', '0:first 1', '0:2', '0: last']);
	expect(playback.state).not.toBe('error');
});

test('a second jump into the piece on its way gets the parts that already arrived', async () => {
	const answer = arriving();
	const { playback, requests, sent } = await open(EVEN, 100, { 3: [answer] });
	const landed = vi.fn();
	void playback.seek(31_000);
	await vi.advanceTimersByTimeAsync(50);
	await answer.part(1);
	void playback.seek(32_000).then(landed);
	await answer.part(2);
	await answer.end();
	expect(landed).toHaveBeenCalledOnce();
	expect(sent).toEqual(['seek', '3:first 1', 'seek', '3:first 1', '3:2', '3: last']);
	expect(requests).toEqual([0, 3]);
});

test('a jump away from a piece on its way sends no more of it, also while the first piece arrives', async () => {
	const [first, third] = [arriving(), arriving()];
	const { playback, requests, sent, jump } = await open(EVEN, 100, { 0: [first], 3: [third] });
	await first.part(1);
	void playback.seek(31_000);
	await first.part(2);
	await vi.advanceTimersByTimeAsync(500);
	await third.part(1);
	const away = jump(101_000);
	await third.part(2);
	await away;
	expect(sent).toEqual(['0:first 1', 'seek', '3:first 1', 'seek']);
	expect(requests).toEqual([0, 3, 10]);
});

test('a jump is over once its sound is ready, while the rest of the piece still arrives', async () => {
	const answer = arriving();
	const { playback, requests } = await open(EVEN.with(4, 38_000), 100, { 4: [answer] });
	const landed = vi.fn();
	void playback.seek(38_500).then(landed);
	await vi.advanceTimersByTimeAsync(1_000);
	expect(requests).toEqual([0, 3, 4]);
	expect(landed).not.toHaveBeenCalled();
	await answer.part(1);
	expect(landed).toHaveBeenCalledOnce();
});

test('a jump that lands late waits for the rest of its piece, so that piece is not asked for twice', async () => {
	const answer = arriving();
	const { playback, requests, sent } = await open(EVEN.with(5, 56_000), 100, { 5: [answer] });
	const landed = vi.fn();
	void playback.seek(52_000).then(landed);
	await vi.advanceTimersByTimeAsync(50);
	await answer.part(1);
	await vi.advanceTimersByTimeAsync(1_000);
	expect(requests).toEqual([0, 5]);
	await answer.end();
	await vi.advanceTimersByTimeAsync(2_000);
	expect(landed).toHaveBeenCalledOnce();
	expect(requests).toEqual([0, 5, 4]);
	expect(sent.filter((what) => what === 'seek')).toHaveLength(2);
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

test('a paused report that arrives after play() does not emit paused', async () => {
	let playMsg: boolean | undefined;
	const link = {
		handlers: null as WorkletLink['handlers'],
		post: (msg: Scoped) => {
			if (msg.type === 'play') playMsg = msg.playing;
		}
	};
	const base: WorkletStatus = {
		state: 'paused', fault: 0, positionMs: 0, decodedUntilMs: 0, hasInfo: true, starved: true, queued: 1, seekReady: false, seekSeq: 0, lateMs: -1, at: 0
	};
	const playback = new Playback({
		playId: 'play',
		session: 1,
		durationMs: EVEN.at(-1)!,
		link: link as unknown as WorkletLink,
		context: { state: 'running', currentTime: 0, resume: async () => {} } as unknown as AudioContext,
		setVolume: () => {},
		idle: () => {},
		fetchPiece: () => new Promise<PlayPiece>(() => {})
	});
	const states: string[] = [];
	playback.addEventListener('state', (event) => states.push((event as CustomEvent<string>).detail));

	const started = playback.start();
	link.handlers!.onStatus({ ...base, decodedUntilMs: 0 });
	await started;
	expect(playback.state).toBe('loading');

	const playing = playback.play();
	expect(playMsg).toBe(true);
	link.handlers!.onStatus({ ...base, state: 'paused', decodedUntilMs: 400 });
	expect(playback.state).toBe('buffering');
	expect(states).not.toContain('paused');

	await Promise.resolve();
	await Promise.resolve();
	link.handlers!.onStatus({ ...base, state: 'paused', decodedUntilMs: 500 });
	expect(playback.state).toBe('buffering');
	expect(states).not.toContain('paused');

	link.handlers!.onStatus({ ...base, state: 'playing', decodedUntilMs: 500 });
	await playing;
	expect(playback.state).toBe('playing');
	expect(states).toEqual(['buffering', 'playing']);

	playback.pause();
	expect(playMsg).toBe(false);
	link.handlers!.onStatus({ ...base, state: 'paused', decodedUntilMs: 500 });
	expect(playback.state).toBe('paused');
	playback.close();
});

test('a landing on the first part of a piece keeps a later replay in the cache', async () => {
	const answer = arriving();
	const starts = EVEN.slice(0, 13).with(1, 17_000).with(2, 27_000);
	const { playback, requests, jump } = await open(starts, 100, { 8: [answer] });
	const landed = vi.fn();
	void playback.seek(80_500).then(landed);
	await vi.advanceTimersByTimeAsync(50);
	await answer.part(1);
	expect(landed).toHaveBeenCalledOnce();
	await answer.end();
	await jump(11_000);
	await jump(80_500);
	expect(requests).toEqual([0, 8, 1]);
});

test('a jump that lands while its piece still arrives still waits to stay before reading ahead', async () => {
	const answer = arriving();
	const { playback, requests, listen } = await open(EVEN, 6_000, { 3: [answer] });
	const landed = vi.fn();
	void playback.seek(30_500).then(landed);
	await vi.advanceTimersByTimeAsync(50);
	await answer.part(1);
	expect(landed).toHaveBeenCalledOnce();
	await vi.advanceTimersByTimeAsync(6_000);
	await answer.end();
	await listen(1_900);
	expect(requests).toEqual([0, 3]);
	await listen(100);
	expect(requests).toEqual([0, 3, 4]);
});

function suspendedPlayback() {
	const resumed = Promise.withResolvers<void>();
	const context = { state: 'suspended', currentTime: 0, resume: () => resumed.promise };
	const commands: boolean[] = [];
	const link = {
		post(message: Scoped) {
			if (message.type === 'play') commands.push(message.playing);
		}
	} as WorkletLink;
	const playback = new Playback({
		playId: 'first', session: 1, durationMs: 120_000, link, context: context as AudioContext,
		fetchPiece: vi.fn(), setVolume: vi.fn(), idle: vi.fn()
	});
	const report = (playing: boolean) => link.handlers!.onStatus({
		state: playing ? 'playing' : 'paused', fault: 0, positionMs: 1000, decodedUntilMs: 10_000,
		hasInfo: true, starved: false, queued: 1, seekReady: false, seekSeq: 0, lateMs: -1, at: 0
	});
	report(false);
	return {
		playback, commands,
		resume() {
			context.state = 'running';
			resumed.resolve();
			commands.forEach(report);
		}
	};
}

test('a timed-out Play cannot pause a newer Play after idle suspension', async () => {
	const { playback, commands, resume } = suspendedPlayback();
	const first = playback.play().catch(() => {});
	await vi.advanceTimersByTimeAsync(150);
	playback.pause();
	await vi.advanceTimersByTimeAsync(50);
	const second = playback.play();
	await vi.advanceTimersByTimeAsync(350);
	resume();

	expect(commands).toEqual([true, false, true]);
	await Promise.all([first, second]);
	expect(playback.state).toBe('playing');
});

test('the current Play still pauses the worklet if the context fails to resume', async () => {
	const { playback, commands } = suspendedPlayback();
	const blocked = expect(playback.play()).rejects.toMatchObject({ name: 'NotAllowedError' });
	await vi.advanceTimersByTimeAsync(500);
	await blocked;
	expect(commands).toEqual([true, false]);
});

test('an older worker without the capability serves only normal pieces', async () => {
	const { requests, jump } = await open(EVEN, 100, {}, true, EVEN.at(-1)!, true);
	await jump(3_000);
	expect(requests).toEqual([0]);
	await jump(31_000);
	expect(requests).toEqual([0, 3]);
	await jump(51_000);
	expect(requests).toEqual([0, 3, 5]);
});

test.each([404, 401, 403])('a refused short successor fails without retrying a normal piece (HTTP %s)', async (status) => {
	const piece = arriving();
	const { playback, requests, listen } = await open(EVEN, 100, { 500_015: [piece] }, false, EVEN.at(-1)!, true, status);
	const landed = playback.seek(31_000);
	await piece.end();
	await vi.advanceTimersByTimeAsync(200);
	await landed;
	expect(requests).toEqual([0, 500_015]);
	await listen(500);
	await vi.advanceTimersByTimeAsync(500);
	expect(requests).toEqual([0, 500_015, 500_016]);
	expect(playback.state).toBe('error');
});
