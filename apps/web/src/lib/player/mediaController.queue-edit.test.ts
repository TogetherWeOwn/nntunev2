import { expect, onTestFinished, test, vi } from 'vitest';
import { compileModule } from 'svelte/compiler';
import { fromStore } from 'svelte/store';
import ts from 'typescript';
import { ApiClient } from '../api/client.js';
import { validSessionBinding, type AccountSession } from '../auth-fence.js';
import { displayArtist, displayTitle } from '../library/order.js';
import { resolveStreamUrl } from '../library/stream-url.js';
import { clearMiniPlayerHint, setMiniPlayerHint } from '../shell/mini-player.js';
import { createBrowserPlaybackSession } from './browserPlaybackSession.js';
import { createDeviceConnect } from './connect.svelte.js';
import type { createPlayerController } from './controller.svelte.js';
import { createDevicesApi, type DeviceState } from './devicesApi.js';
import { createMediaController } from './mediaController.js';
import { clearQueue, currentTrack, insertTracks, moveTrack, removeTrack } from './queue.js';
import { createQueueController } from './queueController.js';
import { binding, initial, receipt, setup } from './fixtures/browserPlayback.js';

type Fixture = ReturnType<typeof setup>;
type FakeAudio = ReturnType<Fixture['attach']> & { buffered?: unknown; currentTime: number };
const wholeTrack = { length: 1, start: () => 0, end: () => 120 };
const addThird = ({ player, queue }: Fixture) => {
	queue.adoptCatalogueTracks(['third']);
	expect(player.replaceQueue(insertTracks(queue.snapshot, [{ id: 'third', title: 'third', artist: '', streamUrl: '' }]))).toBe(true);
};
const opened = ({ requests }: Fixture) => requests().filter(({ play_id }) => !play_id).map(({ track_id }) => track_id);

/** Models private_browser_receipt.rs: a new play replaces the tab's lease, and resuming a stale play_id gets 404. */
function trackLeases(fixture: Fixture) {
	let active: { tab: string; track: string; play: string } | undefined;
	let count = 0;
	const base = fixture.fetchFn.getMockImplementation()!;
	const handle: typeof fetch = async (path, init) => {
		if (String(path) !== '/v1/plays') return base(path, init);
		const body = JSON.parse(String(init?.body));
		if (body.check) {
			if (body.play_id && (!active || active.play !== body.play_id || active.track !== body.track_id || active.tab !== body.session_id)) {
				return Response.json({ code: 'not_found', message: 'Not found', retryable: false }, { status: 404 });
			}
			return base(path, init);
		}
		if (body.device) return base(path, init);
		if (body.play_id) {
			if (!active || active.play !== body.play_id || active.track !== body.track_id || active.tab !== body.session_id) {
				return Response.json({ code: 'not_found', message: 'Not found', retryable: false }, { status: 404 });
			}
			return Response.json(receipt(body.session_id, body.track_id, body.play_id));
		}
		const play = `lease-${++count}`;
		active = { tab: body.session_id, track: body.track_id, play };
		return Response.json(receipt(body.session_id, body.track_id, play));
	};
	fixture.fetchFn.mockImplementation(handle);
	return {
		delay() {
			const started = Promise.withResolvers<void>(), reply = Promise.withResolvers<Response | undefined>();
			fixture.fetchFn.mockImplementationOnce(async (...args) => {
				started.resolve();
				return (await reply.promise) ?? handle(...args);
			});
			return { started: started.promise, reply: reply.resolve };
		},
		loseAfterCommit() {
			fixture.fetchFn.mockImplementationOnce(async (path, init) => {
				await handle(path, init);
				throw new TypeError('Failed to fetch');
			});
		},
		commitWithoutReplying(tab: string, track: string) {
			active = { tab, track, play: `lease-${++count}` };
		},
		refuseNext(status = 503) {
			fixture.fetchFn.mockResolvedValueOnce(new Response(null, { status }));
		}
	};
}

function withSoloConnect(fixture: Fixture) {
	vi.stubGlobal('document', Object.assign(new EventTarget(), {
		visibilityState: 'visible', baseURI: 'https://nntune.test/', location: { origin: 'https://nntune.test' }
	}));
	vi.stubGlobal('window', new EventTarget());
	const connect = createDeviceConnect(fixture.player, ({ owner, binding }) => {
		const client = new ApiClient({
			baseUrl: '', session: { owner, binding },
			fetchFn: async (path, init) => {
				if (String(path) === '/v1/me/devices/sync') {
					const body = JSON.parse(String(init?.body)) as { device_id: string; label: string; kind: 'desktop'; state?: DeviceState };
					return Response.json({
						devices: [{ device_id: body.device_id, label: body.label, kind: body.kind, is_self: true, seen_ago_ms: 0, state: body.state ?? null, queue_rev: null }],
						commands: [], max_streams: 1, poll_hint_ms: 2_000, solo: null, handoff: null
					});
				}
				return new Response(null, { status: 404 });
			}
		});
		return Object.assign(createDevicesApi(client), { get: client.get.bind(client) });
	});
	const stop = connect.start(fixture.player.device!);
	onTestFinished(() => { stop(); vi.unstubAllGlobals(); });
	return connect;
}

/** The first song has ended, and the second one's grant is on its way. */
async function betweenSongs(before?: (fixture: Fixture) => void) {
	const fixture = setup();
	await fixture.play(0);
	before?.(fixture);
	const grant = fixture.delayGrant();
	const first = fixture.media.audio as unknown as ReturnType<Fixture['attach']>;
	first.finish();
	await grant.started;
	return { ...fixture, grant };
}

test('a sleep timer counts the song that ended once when the queue is edited before the next one opens', async () => {
	const fixture = await betweenSongs(({ media }) => media.sleepTimer.start({ kind: 'stop-after-tracks', count: 2 }, 'Sleep after 2 tracks'));
	addThird(fixture);
	fixture.grant.reply(undefined);
	await vi.waitFor(() => expect(currentTrack(fixture.queue.snapshot)?.id).toBe('second'));
	expect(opened(fixture)).toEqual(['first', 'second', 'second']);
	expect(fixture.media.sleepTimer.wouldStopAtEnd()).toBe(true);
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
});

test('an edit that leaves no next song stops as before, without another start', async () => {
	const fixture = await betweenSongs();
	expect(fixture.player.removeQueuedTrack(1)).toBe(true);
	fixture.grant.reply(undefined);
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Playback stopped. Press Play to continue.'));
	expect(opened(fixture)).toEqual(['first', 'second']);
});

test('Pause after Next and an edit keeps the song that was playing, paused', async () => {
	const fixture = setup();
	await fixture.play(0);
	const grant = fixture.delayGrant();
	fixture.media.nextFromQueue();
	await grant.started;
	addThird(fixture);
	fixture.media.pauseCurrent();
	grant.reply(undefined);
	await new Promise((resolve) => setTimeout(resolve, 50));
	expect(opened(fixture)).toEqual(['first', 'second']);
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
});

test.each([false, true])('one press of Play replays the ended song after an edit and a refused second start (connect: %s)', async (useConnect) => {
	const fixture = setup();
	const leases = trackLeases(fixture);
	if (useConnect) withSoloConnect(fixture);
	await fixture.media.playCurrent();
	const first = fixture.media.audio as unknown as FakeAudio;
	const firstGrant = leases.delay();
	first.finish();
	first.paused = true;
	await firstGrant.started;
	addThird(fixture);
	leases.refuseNext(503);
	firstGrant.reply(undefined);
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Could not start the next track. Choose a track to continue.'));

	await fixture.media.playCurrent();
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
	expect(fixture.src()).toMatch(/\/first\/[^/]+\/lease-3$/);
	expect(fixture.requests().some(({ play_id }) => play_id === 'lease-1')).toBe(false);
});

test('one press of Play replays the ended song when a dropped early grant superseded its lease and the end start is refused', async () => {
	const fixture = setup();
	const leases = trackLeases(fixture);
	await fixture.play(0);
	const first = fixture.media.audio as unknown as FakeAudio;
	first.buffered = wholeTrack;
	first.currentTime = 116.8;
	first.dispatchEvent(new Event('timeupdate'));
	await vi.waitFor(() => expect(fixture.media.transition.phase).toBe('armed'));
	first.currentTime = 60;
	first.dispatchEvent(new Event('timeupdate'));
	expect(fixture.media.transition.phase).toBe('idle');
	leases.refuseNext(503);
	first.finish();
	first.paused = true;
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Could not start the next track. Choose a track to continue.'));

	await fixture.media.playCurrent();
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
	expect(fixture.src()).toMatch(/\/first\/[^/]+\/lease-3$/);
});

test('one press of Play replays the ended song after an edit just before the end and a refused second start', async () => {
	const fixture = setup();
	const leases = trackLeases(fixture);
	await fixture.play(0);
	const first = fixture.media.audio as unknown as FakeAudio;
	first.buffered = wholeTrack;
	const early = leases.delay();
	first.currentTime = 116.8;
	first.dispatchEvent(new Event('timeupdate'));
	await early.started;
	addThird(fixture);
	first.finish();
	first.paused = true;
	leases.refuseNext(503);
	early.reply(undefined);
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Could not start the next track. Choose a track to continue.'));

	await fixture.media.playCurrent();
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
	expect(fixture.src()).toMatch(/\/first\/[^/]+\/lease-3$/);
});

test.each([false, true])('one press of Play replays the ended song after a lost next-track answer without an edit (connect: %s)', async (useConnect) => {
	const fixture = setup();
	const leases = trackLeases(fixture);
	if (useConnect) withSoloConnect(fixture);
	await fixture.media.playCurrent();
	const first = fixture.media.audio as unknown as FakeAudio;
	leases.loseAfterCommit();
	first.finish();
	first.paused = true;
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Could not start the next track. Choose a track to continue.'));

	await fixture.media.playCurrent();
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
	expect(fixture.src()).toMatch(/\/first\/[^/]+\/lease-3$/);
});

test.each(['first answer lost', 'second answer lost'] as const)('one press of Play replays the ended song after an edit and %s', async (lostWhich) => {
	const fixture = setup();
	const leases = trackLeases(fixture);
	await fixture.play(0);
	const first = fixture.media.audio as unknown as FakeAudio;
	const firstGrant = leases.delay();
	first.finish();
	first.paused = true;
	await firstGrant.started;
	addThird(fixture);
	if (lostWhich === 'first answer lost') {
		leases.commitWithoutReplying(fixture.src().split('/')[5]!, 'second');
		leases.refuseNext(503);
		firstGrant.reply(new Response(null, { status: 502 }));
	} else {
		leases.loseAfterCommit();
		firstGrant.reply(undefined);
	}
	await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Could not start the next track. Choose a track to continue.'));

	await fixture.media.playCurrent();
	await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
	expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
	expect(fixture.src()).toMatch(/\/first\/[^/]+\/lease-/);
	expect(fixture.src()).not.toMatch(/\/lease-1$/);
});

test.each(['pause', 'pick', 'clear', 'account switch'] as const)('%s wins over the Play retry after a lost answer', async (interruption) => {
	{
		const fixture = setup();
		const leases = trackLeases(fixture);
		await fixture.play(0);
		const first = fixture.media.audio as unknown as FakeAudio;
		leases.loseAfterCommit();
		first.finish();
		first.paused = true;
		await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Could not start the next track. Choose a track to continue.'));

		const check = leases.delay();
		const fresh = leases.delay();
		const playing = fixture.media.playCurrent();
		await check.started;
		check.reply(undefined);
		await expect(Promise.race([
			fresh.started.then(() => 'retrying'),
			playing.then(() => 'stopped')
		])).resolves.toBe('retrying');

		let pick: Promise<void> | undefined;
		if (interruption === 'pause') fixture.media.pauseCurrent();
		else if (interruption === 'pick') pick = fixture.play(1);
		else if (interruption === 'clear') expect(fixture.player.clearQueuedTracks()).toBe(true);
		else fixture.lifetime.abort();

		fresh.reply(undefined);
		await Promise.all([playing, pick]);

		if (interruption === 'pick') {
			expect(currentTrack(fixture.queue.snapshot)?.id).toBe('second');
			expect(fixture.src()).toMatch(/\/second\/[^/]+\/lease-/);
			expect(fixture.media.audio?.paused).toBe(false);
		} else if (interruption === 'clear' || interruption === 'account switch') {
			expect(fixture.queue.snapshot.tracks).toEqual([]);
			expect(fixture.src()).toBe('');
			expect(fixture.media.audio).toBeUndefined();
		} else {
			expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
			expect(fixture.src()).toBe('');
			expect(fixture.media.audio).toBeUndefined();
		}
	}

	{
		const fixture = setup();
		const leases = trackLeases(fixture);
		await fixture.play(0);
		const first = fixture.media.audio as unknown as FakeAudio;
		leases.loseAfterCommit();
		first.finish();
		first.paused = true;
		await vi.waitFor(() => expect(fixture.player.queueAnnouncement.text).toBe('Could not start the next track. Choose a track to continue.'));

		const check = leases.delay();
		const playing = fixture.media.playCurrent();
		await check.started;

		let pick: Promise<void> | undefined;
		if (interruption === 'pause') fixture.media.pauseCurrent();
		else if (interruption === 'pick') pick = fixture.play(1);
		else if (interruption === 'clear') expect(fixture.player.clearQueuedTracks()).toBe(true);
		else fixture.lifetime.abort();

		check.reply(undefined);
		await Promise.all([playing, pick]);

		if (interruption === 'pick') {
			expect(currentTrack(fixture.queue.snapshot)?.id).toBe('second');
			expect(fixture.media.audio?.paused).toBe(false);
			expect(opened(fixture)).toEqual(['first', 'second', 'second']);
		} else if (interruption === 'clear' || interruption === 'account switch') {
			expect(fixture.queue.snapshot.tracks).toEqual([]);
			expect(fixture.src()).toBe('');
			expect(fixture.media.audio).toBeUndefined();
			expect(opened(fixture)).toEqual(['first', 'second']);
		} else {
			expect(currentTrack(fixture.queue.snapshot)?.id).toBe('first');
			expect(fixture.media.audio?.paused).toBe(true);
			expect(opened(fixture)).toEqual(['first', 'second']);
			await fixture.media.playCurrent();
			await vi.waitFor(() => expect(fixture.media.audio?.paused).toBe(false));
			expect(fixture.src()).toMatch(/\/first\/[^/]+\/lease-3$/);
			expect(fixture.requests().filter(({ play_id }) => play_id === 'lease-1')).toHaveLength(1);
		}
	}
});

const controllerSources = import.meta.glob('./controller.svelte.ts', {
	query: '?raw', import: 'default', eager: true
}) as Record<string, string>;

type ReactiveSignal<T> = { value: T; subscribers: Set<() => void> };

function setupClientReactiveController() {
	const raw = controllerSources['./controller.svelte.ts'];
	const js = ts.transpileModule(raw, {
		compilerOptions: { target: ts.ScriptTarget.ESNext, module: ts.ModuleKind.ESNext, verbatimModuleSyntax: false }
	}).outputText;
	const compiled = compileModule(js, { filename: 'controller.svelte.ts', generate: 'client' }).js.code
		.replace(/^import\b[^\n]*;\n/gm, '')
		.replace("import('./browserPlaybackSession.js')", 'Promise.resolve({ createBrowserPlaybackSession })')
		.replace('export function createPlayerController', 'function createPlayerController');

	let activeDeps: Set<Set<() => void>> | undefined;
	const pending = new Set<() => void>();
	let scheduled = false;
	const errors: unknown[] = [];
	const flushSignals = () => {
		scheduled = false;
		const run = [...pending];
		pending.clear();
		for (const callback of run) {
			try { callback(); } catch (error) { errors.push(error); }
		}
	};
	const runtime = {
		state: <T>(value: T): ReactiveSignal<T> => ({ value, subscribers: new Set() }),
		get: <T>(signal: ReactiveSignal<T> | (() => T)): T => {
			if (typeof signal === 'function') return signal();
			activeDeps?.add(signal.subscribers);
			return signal.value;
		},
		set: <T>(signal: ReactiveSignal<T>, value: T): T => {
			if (!Object.is(signal.value, value)) {
				signal.value = value;
				for (const callback of signal.subscribers) pending.add(callback);
				if (!scheduled && pending.size) {
					scheduled = true;
					queueMicrotask(flushSignals);
				}
			}
			return value;
		},
		derived: <T>(fn: () => T) => fn
	};

	const bindings = {
		$: runtime, fromStore, displayArtist, displayTitle, resolveStreamUrl,
		clearMiniPlayerHint, setMiniPlayerHint, validSessionBinding,
		createBrowserPlaybackSession, createMediaController,
		clearQueue, currentTrack, moveTrack, removeTrack, createQueueController
	};
	const createClientController = new Function(...Object.keys(bindings), `${compiled}\nreturn createPlayerController;`)(
		...Object.values(bindings)
	) as typeof createPlayerController;

	const lifetime = new AbortController();
	const account: AccountSession = {
		generation: 'first', signal: lifetime.signal,
		isCurrent: () => !lifetime.signal.aborted,
		run: async (work) => (!lifetime.signal.aborted ? work() : undefined)
	};
	let active: { tab: string; track: string; play: string } | undefined;
	let count = 0;
	const respond: typeof fetch = async (_path, init) => {
		const body = JSON.parse(String(init?.body));
		if (body.check) return Response.json({});
		if (body.play_id) {
			if (!active || active.play !== body.play_id || active.track !== body.track_id || active.tab !== body.session_id) {
				return Response.json({ code: 'not_found', message: 'Not found', retryable: false }, { status: 404 });
			}
			return Response.json(receipt(body.session_id, body.track_id, body.play_id));
		}
		const play = `lease-${++count}`;
		active = { tab: body.session_id, track: body.track_id, play };
		return Response.json(receipt(body.session_id, body.track_id, play));
	};
	const fetchFn = vi.fn(respond);

	let mounted: { audio: FakeAudio; revision: number; deps: Set<Set<() => void>>; detach: () => void; onSignal: () => void } | undefined;
	const unmount = () => {
		if (!mounted) return;
		const previous = mounted;
		mounted = undefined;
		pending.delete(previous.onSignal);
		for (const dep of previous.deps) dep.delete(previous.onSignal);
		previous.detach();
	};
	const mountAudio = () => {
		const locator = player.streamFor(currentTrack(player.queue.snapshot));
		if (!locator) return;
		if (mounted && mounted.revision === player.mediaRevision) return;
		unmount();
		const revision = player.mediaRevision;
		const audio = Object.assign(new EventTarget(), {
			paused: true, ended: false, error: null as MediaError | null,
			isConnected: true, currentTime: 0, duration: 120, buffered: wholeTrack,
			getAttribute: () => locator,
			play: vi.fn(async () => { audio.paused = false; }),
			pause: vi.fn(() => { audio.paused = true; }),
			load: vi.fn(() => { audio.error = null; audio.currentTime = 0; }),
			finish() {
				audio.dispatchEvent(new Event('play'));
				audio.ended = true;
				audio.dispatchEvent(new Event('ended'));
			}
		}) as unknown as FakeAudio;
		const deps = new Set<Set<() => void>>();
		activeDeps = deps;
		let detach!: () => void;
		try {
			detach = player.media.attach(audio as unknown as HTMLAudioElement);
		} finally {
			activeDeps = undefined;
		}
		const onSignal = () => {
			if (!mounted || mounted.audio !== audio || player.mediaRevision !== revision) return;
			for (const dep of mounted.deps) dep.delete(onSignal);
			mounted.detach();
			const nextDeps = new Set<Set<() => void>>();
			activeDeps = nextDeps;
			try {
				const nextDetach = player.media.attach(audio as unknown as HTMLAudioElement);
				mounted.deps = nextDeps;
				mounted.detach = nextDetach;
				for (const dep of nextDeps) dep.add(onSignal);
			} finally {
				activeDeps = undefined;
			}
		};
		mounted = { audio, revision, deps, detach, onSignal };
		for (const dep of deps) dep.add(onSignal);
	};

	const player = createClientController(
		initial,
		{ flush: async () => { mountAudio(); } },
		(node, source) => node.getAttribute('src') === source,
		{ fetchFn }
	);
	onTestFinished(() => { unmount(); player.destroy(); });
	player.bindBrowserPlayback(account, binding);
	player.reconcileLibrary(initial.tracks, () => true);

	const requests = () => fetchFn.mock.calls.map(([, init]) => JSON.parse(String(init?.body))).filter(({ check }) => !check);
	return { player, fetchFn, errors, requests, flushSignals };
}

test.each(['plain Next', 'plain natural end'] as const)('%s advances without re-running the native audio attachment and keeps a current lease', async (how) => {
	const { player, errors, requests, flushSignals } = setupClientReactiveController();
	await player.media.playCurrent();
	await vi.waitFor(() => expect(player.media.audio?.paused).toBe(false));
	const first = player.media.audio as unknown as FakeAudio;

	if (how === 'plain Next') player.media.nextFromQueue();
	else first.finish();

	await vi.waitFor(() => expect(currentTrack(player.queue.snapshot)?.id).toBe('second'));
	flushSignals();
	expect(errors).toEqual([]);
	expect(player.streamFor(currentTrack(player.queue.snapshot))).toMatch(/\/second\/[^/]+\/lease-2$/);
	await vi.waitFor(() => expect(player.media.audio?.paused).toBe(false));

	player.media.pauseCurrent();
	await player.media.playCurrent();
	flushSignals();
	expect(errors).toEqual([]);
	expect(requests().at(-1)).toMatchObject({ track_id: 'second', play_id: 'lease-2' });
	expect(player.media.audio?.paused).toBe(false);
});

test('a refused early grant leaves the current audio attached and plain natural end still advances', async () => {
	const { player, fetchFn, errors, flushSignals } = setupClientReactiveController();
	await player.media.playCurrent();
	await vi.waitFor(() => expect(player.media.audio?.paused).toBe(false));
	const first = player.media.audio as unknown as FakeAudio;

	fetchFn.mockResolvedValueOnce(new Response(null, { status: 403 }));
	first.currentTime = 116.8;
	first.dispatchEvent(new Event('timeupdate'));
	await vi.waitFor(() => expect(fetchFn).toHaveBeenCalledTimes(2));
	flushSignals();
	expect(errors).toEqual([]);
	expect(player.media.audio).toBe(first);

	first.finish();
	await vi.waitFor(() => expect(currentTrack(player.queue.snapshot)?.id).toBe('second'));
	flushSignals();
	expect(errors).toEqual([]);
	expect(player.streamFor(currentTrack(player.queue.snapshot))).toMatch(/\/second\/[^/]+\/lease-2$/);
	await vi.waitFor(() => expect(player.media.audio?.paused).toBe(false));
});
