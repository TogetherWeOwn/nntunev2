import { render } from 'svelte/server';
import { expect, onTestFinished, test, vi } from 'vitest';
import { ApiClient } from '../../api/client.js';
import PaywallModal, { followFullscreen } from '../../billing/PaywallModal.svelte';
import { canReplacePaywall, matchesPaywallScope } from '../../billing/paywall-bus.js';
import { onPaywall, paywallFromResponse, type PaywallModel } from '../../billing/planLimit.js';
import { loadEngine } from '../engine/index.js';
import { WorkletLink, type Scoped, type WorkletStatus } from '../engine/link.js';
import { Playback } from '../engine/playback.js';
import type { EnginePlayback } from '../engine/types.js';
import { createProtectedStarter } from './start.js';

vi.mock('../engine/index.js', () => ({ loadEngine: vi.fn() }));

const piece = () => new Response(new Uint8Array([1, 2, 3]));
const refused = (seconds: number) => Response.json({ code: 'piece_budget_exhausted', retryable: true }, {
	status: 429, headers: { 'Retry-After': String(seconds) }
});

async function playUntilRefused(replies = [piece(), refused(1), refused(2), piece()], started: (playback: EnginePlayback) => void = () => {}) {
	vi.useFakeTimers();
	onTestFinished(() => { vi.useRealTimers(); });
	let current: PaywallModel | null = null;
	onTestFinished(onPaywall((model) => {
		if (canReplacePaywall(model, current)) current = model;
	}, (scope) => {
		if (matchesPaywallScope(current, scope)) current = null;
	}));

	function status(state: WorkletStatus['state'], positionMs: number, decodedUntilMs = 10_000, queued = 0) {
		link.handlers?.onStatus({
			state, positionMs, decodedUntilMs, hasInfo: true, starved: state === 'buffering',
			fault: 0, queued, seekReady: false, seekSeq: 0, lateMs: -1, at: 0
		});
	}
	function postMessage(message: Scoped) {
		if (message.type === 'piece' && message.n === 0) queueMicrotask(() => status('paused', 0, 10_000, 1));
		if (message.type === 'play' && message.playing) status('playing', 5_000);
	}
	const link = new WorkletLink({ port: { postMessage } } as AudioWorkletNode);
	const context = { state: 'running', currentTime: 0, resume: async () => {} } as AudioContext;
	vi.mocked(loadEngine).mockResolvedValue({
		protocol: 2, context, output: { connect() {} } as unknown as AudioNode, dispose() {},
		async forNextTrack() { return this; },
		begin: async () => ({ clientPub: 'client' }),
		async open(args) {
			const playback = new Playback({ ...args, link, context, session: 1, setVolume() {}, idle() {} });
			await playback.start();
			return playback;
		}
	});

	const api = new ApiClient({ baseUrl: '', fetchFn: async () => replies.shift()! });
	const starter = createProtectedStarter((...args) => api.fetchPlayPiece(...args));
	onTestFinished(() => starter.dispose());
	const start = await starter.start({ trackId: 'track', playbackSessionId: 'tab' }, async () => ({
		status: 200, headers: new Headers(),
		data: { playId: 'play', durationMs: 30_000, serverPub: `04${'ab'.repeat(64)}`, protocol: 2 }
	}));
	const playback = start!.play!.playback;
	await playback.play();
	started(playback);
	await vi.advanceTimersByTimeAsync(0);
	return { playback, status, paywall: () => current };
}

test('a piece refusal leaves controls reachable while buffered audio plays, until the piece arrives', async () => {
	const { playback, paywall } = await playUntilRefused();
	expect.soft(paywall()).toMatchObject({ code: 'piece_budget_exhausted', retryAfterSeconds: 1, nonModal: true });
	await vi.advanceTimersByTimeAsync(1000);
	expect(paywall()).toMatchObject({ retryAfterSeconds: 2, nonModal: true });
	await vi.advanceTimersByTimeAsync(2000);
	expect(playback.state).toBe('playing');
	expect(paywall()).toBeNull();
});

test('the buffered notice keeps its actions in the fullscreen player across entry and exit', async () => {
	const { paywall } = await playUntilRefused();
	const { body } = render(PaywallModal, { props: { model: paywall()!, onclose() {} } });
	expect(body).toContain('role="status"');
	expect(body).toContain('Try again in 1 second.');
	expect(body).toContain('href="/pricing"');
	expect(body).toContain('Not now');
	expect(body).not.toContain('>Retry<');

	let location = 'page';
	const player = { append() { location = 'player'; } };
	const doc = Object.assign(new EventTarget(), { fullscreenElement: player as typeof player | null });
	const home = { append() { location = 'page'; } };
	const notice = { ownerDocument: doc, parentElement: home, remove() { location = 'removed'; } } as unknown as HTMLElement;
	const detach = followFullscreen(notice);
	expect(location).toBe('player');
	doc.fullscreenElement = null;
	doc.dispatchEvent(new Event('fullscreenchange'));
	expect(location).toBe('page');
	doc.fullscreenElement = player;
	doc.dispatchEvent(new Event('fullscreenchange'));
	expect(location).toBe('player');
	detach();
	doc.dispatchEvent(new Event('fullscreenchange'));
	expect(location).toBe('removed');
});

test('a refusal after the buffer drains opens a dialog until playback recovers', async () => {
	const { playback, status, paywall } = await playUntilRefused();
	status('buffering', 9938.12, 9938.14);
	await vi.advanceTimersByTimeAsync(1000);
	expect(paywall()).toMatchObject({ code: 'piece_budget_exhausted', retryAfterSeconds: 2 });
	expect(paywall()).not.toMatchObject({ nonModal: true });
	await vi.advanceTimersByTimeAsync(2000);
	status('playing', 10_000, 20_000);
	expect(playback.state).toBe('playing');
	expect(paywall()).toBeNull();
});

test('a pause during the retry wait allows the next refusal to open a dialog', async () => {
	const { playback, status, paywall } = await playUntilRefused();
	playback.pause();
	expect(playback.state).toBe('paused');
	status('paused', 5_000);
	await vi.advanceTimersByTimeAsync(1000);
	expect(paywall()).toMatchObject({ code: 'piece_budget_exhausted', retryAfterSeconds: 2 });
	expect(paywall()).not.toMatchObject({ nonModal: true });
});

test('an exhausted-buffer refusal and recovery preserve another action’s visible prompt', async () => {
	const { playback, status, paywall } = await playUntilRefused();
	const actionPrompt = paywallFromResponse({
		status: 402, headers: new Headers(), body: { code: 'subscription_required' }
	});
	status('buffering', 10_000);
	await vi.advanceTimersByTimeAsync(1000);
	expect(paywall()).toBe(actionPrompt);
	await vi.advanceTimersByTimeAsync(2000);
	status('playing', 10_000, 20_000);
	expect(playback.state).toBe('playing');
	expect(paywall()).toBe(actionPrompt);
});

test('a successful piece retry leaves an unrelated dialog open', async () => {
	const { playback, status, paywall } = await playUntilRefused();
	status('buffering', 10_000);
	await vi.advanceTimersByTimeAsync(1000);
	paywallFromResponse({ status: 402, headers: new Headers(), body: { code: 'subscription_required' } });
	await vi.advanceTimersByTimeAsync(2000);
	status('playing', 10_000, 20_000);
	expect(playback.state).toBe('playing');
	expect(paywall()).toMatchObject({ status: 402, code: 'subscription_required' });
	expect(paywall()).not.toMatchObject({ nonModal: true });
});

test('a refusal after Pause, before the engine has stopped, opens a dialog with Retry', async () => {
	const { playback, status, paywall } = await playUntilRefused([piece(), refused(1), piece()], (started) => {
		started.pause();
		expect(started.state).toBe('playing');
	});
	expect(paywall()).toMatchObject({ code: 'piece_budget_exhausted' });
	expect(paywall()).not.toMatchObject({ nonModal: true });
	status('paused', 5_000);
	await vi.advanceTimersByTimeAsync(2000);
	expect([playback.state, playback.bufferedUntilMs(), paywall()?.nonModal]).toEqual(['paused', 20_000, undefined]);
	expect(paywall()).not.toBeNull();
});

test('a notice closes when its piece arrives after Pause', async () => {
	const { playback, status, paywall } = await playUntilRefused([piece(), refused(1), piece()]);
	expect(paywall()).toMatchObject({ nonModal: true });
	playback.pause();
	status('paused', 5_000);
	await vi.advanceTimersByTimeAsync(2000);
	expect([playback.state, playback.bufferedUntilMs()]).toEqual(['paused', 20_000]);
	expect(paywall()).toBeNull();
});

test('the song before cannot close the prompt of a song that opens on a newer engine', async () => {
	let current: PaywallModel | null = null;
	onTestFinished(onPaywall((model) => { current = model; }, () => { current = null; }));
	const opened: Record<string, EnginePlayback & EventTarget> = {};
	let newer: object | undefined;
	const engine = (hold?: Promise<void>) => ({
		protocol: 2, context: {}, output: { connect() {} }, dispose() {}, begin: async () => ({ clientPub: 'client' }),
		async forNextTrack() { return newer ?? this; },
		async open({ playId, fetchPiece }: Parameters<Awaited<ReturnType<typeof loadEngine>>['open']>[0]) {
			if (hold) {
				await fetchPiece(0, new AbortController().signal, (response) => response.arrayBuffer());
				await hold;
			}
			return opened[playId] = Object.assign(new EventTarget(), { close() {} }) as EnginePlayback;
		}
	});
	vi.mocked(loadEngine).mockResolvedValue(engine() as unknown as Awaited<ReturnType<typeof loadEngine>>);
	const api = new ApiClient({ baseUrl: '', fetchFn: async () => refused(1) });
	const starter = createProtectedStarter((...args) => api.fetchPlayPiece(...args));
	onTestFinished(() => starter.dispose());
	const start = (playId: string) => starter.start({ trackId: playId, playbackSessionId: 'tab' }, async () => ({
		status: 200, headers: new Headers(), data: { playId, durationMs: 30_000, serverPub: `04${'ab'.repeat(64)}`, protocol: 2 }
	}));
	const play = (playId: string) => opened[playId]!.dispatchEvent(new CustomEvent('state', { detail: 'playing' }));
	await start('before');
	const opening = Promise.withResolvers<void>();
	newer = engine(opening.promise);
	const next = start('next');
	await vi.waitFor(() => expect(current).toMatchObject({ code: 'piece_budget_exhausted' }));
	play('before');
	opened.before!.dispatchEvent(new Event('piece'));
	expect(current).not.toBeNull();
	opening.resolve();
	await next;
	play('next');
	expect(current).toBeNull();
});
