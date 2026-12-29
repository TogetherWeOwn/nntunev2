import { setImmediate as nextTurn } from 'node:timers/promises';
import { expect, onTestFinished, test, vi } from 'vitest';
import { EngineClient } from '../engine/engineClient.js';
import type { Scoped, WorkletLink, WorkletStatus } from '../engine/link.js';
import { Playback } from '../engine/playback.js';
import { EngineAudio } from './engineAudio.js';
import { createProtectedPlay } from './play.js';

const startPlay = (audio: EngineAudio) => audio.play().then(() => 'started', (error: DOMException) => error.name);
const outcome = (starting: Promise<string>) => Promise.race([starting, Promise.resolve('pending')]);

function engine(state: AudioContextState = 'running') {
	const commands: boolean[] = [];
	const context = { state, currentTime: 0, resume: async () => {} } as AudioContext;
	const link = {
		post(message: Scoped) {
			if (message.type === 'play') commands.push(message.playing);
		},
		handlers: null,
		call: async () => ({ code: 0 })
	} as unknown as WorkletLink;
	const playback = new Playback({
		playId: 'play', session: 1, durationMs: 120_000, link, context,
		fetchPiece: async () => ({ kind: 'piece', bytes: new ArrayBuffer(1) }),
		setVolume: () => {}, idle: () => {}
	});
	const report = (state: WorkletStatus['state']) => link.handlers!.onStatus({
		state, fault: 0, positionMs: 0, decodedUntilMs: 10_000, hasInfo: true,
		starved: false, queued: 1, seekReady: false, seekSeq: 0, lateMs: -1, at: 0
	});
	return { playback, report, commands, link, context };
}

function setup(first = engine()) {
	const play = createProtectedPlay('play', () => ({}), first.playback, () => {});
	const audio = new EngineAudio({ isConnected: true }, 'protected:play', play, () => {});
	onTestFinished(() => audio.destroy());
	const events: string[] = [];
	for (const type of ['play', 'waiting', 'playing', 'pause', 'ended']) audio.addEventListener(type, () => events.push(type));
	return { audio, play, events };
}

test.each(['immediate', 'buffered'])('Pause works after renewal during Play with %s playback', async (start) => {
	const { audio, play, events } = setup();
	const next = engine();
	const starting = startPlay(audio);
	await Promise.resolve();
	play.replace(next.playback);
	if (start === 'buffered') next.report('buffering');
	next.report('playing');
	const result = await starting;
	expect({ result, engine: next.playback.state, paused: audio.paused, events }).toEqual({
		result: 'started', engine: 'playing', paused: false,
		events: start === 'buffered' ? ['play', 'waiting', 'playing'] : ['play', 'playing']
	});
	audio.pause();
	expect(audio.paused).toBe(true);
	expect(next.commands).toEqual([true, false]);
});

async function openDuringStart(state: AudioContextState = 'running', first = engine()) {
	const { audio, play, events } = setup(first);
	const { link, commands, report } = first;
	const client = Object.assign(Object.create(EngineClient.prototype), {
		active: first.playback, sessions: 1, link, context: { ...first.context, state },
		node: { disconnect() {} }, volume: { gain: { setTargetAtTime() {} }, disconnect() {} }
	}) as EngineClient;
	onTestFinished(() => client.dispose());
	const starting = startPlay(audio);
	report('buffering');
	await nextTurn();
	function renew() {
		const reply = Promise.withResolvers<{ code: number }>();
		link.call = () => reply.promise;
		const opening = client.open({
			trackId: 'track', playId: 'play', serverPub: `04${'00'.repeat(64)}`, durationMs: 120_000,
			fetchPiece: async () => ({ kind: 'piece', bytes: new ArrayBuffer(1) })
		});
		return {
			async finishOpen() {
				reply.resolve({ code: 0 });
				await nextTurn();
				report('paused');
				play.replace(await opening);
			},
			async failOpen() {
				const error = new Error('worklet failed');
				reply.reject(error);
				await expect(opening).rejects.toBe(error);
				await nextTurn();
			}
		};
	}
	const renewal = renew();
	await nextTurn();
	return { audio, play, events, starting, commands, report, renew, ...renewal };
}

test('a failed open rejects the buffering Play and pauses once', async () => {
	const { audio, events, starting, failOpen } = await openDuringStart();
	expect(await outcome(starting)).toBe('pending');
	await failOpen();
	const result = await outcome(starting);
	expect({ result, paused: audio.paused, events }).toEqual({
		result: 'NotAllowedError', paused: true, events: ['play', 'waiting', 'pause']
	});
});

test('a renewal that fails while the song plays shows it paused', async () => {
	const { audio, events, starting, finishOpen, report, renew } = await openDuringStart();
	await finishOpen();
	report('playing');
	expect(await starting).toBe('started');
	await renew().failOpen();
	expect(audio.paused).toBe(true);
	expect(events).toEqual(['play', 'waiting', 'playing', 'pause']);
});

test('closing the protected play during open settles Play and leaves the replacement silent', async () => {
	const { audio, play, starting, finishOpen, commands } = await openDuringStart();
	expect(await outcome(starting)).toBe('pending');
	play.close();
	await finishOpen();
	expect(await outcome(starting)).toBe('NotAllowedError');
	expect(audio.paused).toBe(true);
	expect(commands).toEqual([true]);
});

test('a failed open cannot undo Pause or reject Play twice', async () => {
	const { audio, events, starting, failOpen } = await openDuringStart();
	audio.pause();
	await failOpen();
	expect(await starting).toBe('AbortError');
	expect(audio.paused).toBe(true);
	expect(events).toEqual(['play', 'waiting', 'pause']);
});

test('a superseded open failing cannot cancel Play on the newer renewal', async () => {
	const { audio, events, starting, failOpen, renew, report } = await openDuringStart();
	const newer = renew();
	await failOpen();
	await newer.finishOpen();
	report('playing');
	expect(await starting).toBe('started');
	expect(audio.paused).toBe(false);
	expect(events).toEqual(['play', 'waiting', 'playing']);
});

test('a second Play during a failed renewal receives the refusal', async () => {
	const { audio, events, starting, failOpen } = await openDuringStart();
	const second = startPlay(audio);
	await failOpen();
	expect(await starting).toBe('AbortError');
	expect(await outcome(second)).toBe('NotAllowedError');
	expect(audio.paused).toBe(true);
	expect(events).toEqual(['play', 'waiting', 'pause']);
});

test('a suspended start timing out after close cannot pause a late renewal', async () => {
	vi.useFakeTimers({ toFake: ['setTimeout'] });
	onTestFinished(() => { vi.useRealTimers(); });
	const first = engine('suspended');
	const resume = Promise.withResolvers<void>();
	first.context.resume = () => resume.promise;
	const { audio, events, starting, finishOpen, report } = await openDuringStart('running', first);
	await vi.advanceTimersByTimeAsync(500);
	expect(audio.paused).toBe(false);
	resume.resolve();
	await finishOpen();
	report('playing');
	expect(await starting).toBe('started');
	expect(events).toEqual(['play', 'waiting', 'playing']);
});

test('Play survives the gap between EngineClient closing the buffering playback and replacement', async () => {
	const { audio, events, starting, finishOpen, commands, report } = await openDuringStart();
	expect(await outcome(starting)).toBe('pending');
	await finishOpen();
	expect(commands).toEqual([true, true]);
	report('buffering');
	report('playing');
	expect(await starting).toBe('started');
	expect(events).toEqual(['play', 'waiting', 'playing']);
	expect(audio.paused).toBe(false);
	audio.pause();
	expect(commands).toEqual([true, true, false]);
});

test('a refusal after the gap rejects Play and silences the replacement', async () => {
	const { audio, events, starting, finishOpen, commands } = await openDuringStart('suspended');
	await finishOpen();
	expect(await starting).toBe('NotAllowedError');
	expect(commands).toEqual([true, true, false]);
	expect(audio.paused).toBe(true);
	expect(events).toEqual(['play', 'waiting', 'pause']);
});

test.each(['Pause', 'Destroy'])('%s while EngineClient opens the replacement keeps it silent', async (action) => {
	const { audio, events, starting, finishOpen, commands } = await openDuringStart();
	if (action === 'Pause') audio.pause();
	else audio.destroy();
	await finishOpen();
	expect(await starting).toBe('AbortError');
	expect(commands).toEqual([true]);
	expect(events).toEqual(action === 'Pause' ? ['play', 'waiting', 'pause'] : ['play', 'waiting']);
});

test('a second Play while opening replaces the pending request', async () => {
	const { audio, starting, finishOpen, commands, report } = await openDuringStart();
	const second = startPlay(audio);
	await nextTurn();
	await finishOpen();
	expect(await starting).toBe('AbortError');
	expect(commands).toEqual([true, true]);
	report('playing');
	expect(await second).toBe('started');
	expect(audio.paused).toBe(false);
});

test('a replacement that ends during start does not announce playing after ended', async () => {
	const { audio, events, starting, finishOpen, report } = await openDuringStart();
	await finishOpen();
	report('ended');
	expect(await starting).toBe('started');
	expect(audio.ended).toBe(true);
	expect(audio.paused).toBe(true);
	expect(events).toEqual(['play', 'waiting', 'pause', 'ended']);
});

test('Pause while the replacement is still starting cancels Play', async () => {
	const { audio, play, events } = setup();
	const next = engine();
	const starting = startPlay(audio);
	play.replace(next.playback);
	await nextTurn();
	audio.pause();
	expect(await starting).toBe('AbortError');
	expect(audio.paused).toBe(true);
	expect(next.commands).toEqual([true, false]);
	expect(events).toEqual(['play', 'pause']);
});

test('a refused replacement rejects the pending Play and pauses once', async () => {
	const { audio, play, events } = setup();
	const next = engine('suspended');
	const starting = audio.play();
	play.replace(next.playback);
	await expect(starting).rejects.toMatchObject({ name: 'NotAllowedError' });
	expect(audio.paused).toBe(true);
	expect(events).toEqual(['play', 'pause']);
});
