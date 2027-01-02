import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { get } from 'svelte/store';
import { SESSION_BINDING_HEADER, type AccountSession } from '../../auth-fence.js';
import { binding, initial, receipt } from '../fixtures/browserPlayback.js';
import { EngineClient } from '../engine/engineClient.js';
import type { Scoped, WorkletLink } from '../engine/link.js';
import type { EnginePlayback, EngineState, PieceFetch } from '../engine/types.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: '' }));

const SERVER_PUB = `04${'ab'.repeat(64)}`;
const ENGINE_PROTOCOL = 2;

class FakePlayback extends EventTarget implements EnginePlayback {
	state: EngineState = 'idle';
	playWanted = true;
	position = 0;
	constructor(readonly durationMs: number) { super(); }
	play = vi.fn(async () => { this.state = 'playing'; });
	pause = vi.fn(() => { this.state = 'paused'; });
	seek = vi.fn(async (ms: number) => { this.position = ms; });
	setVolume = vi.fn();
	setRate = vi.fn();
	close = vi.fn();
	positionMs = () => this.position;
	bufferedUntilMs = () => this.position + 10_000;
	emit(type: string, detail?: unknown) {
		this.dispatchEvent(detail === undefined ? new Event(type) : new CustomEvent(type, { detail }));
	}
}

const engine = vi.hoisted(() => ({
	connect: vi.fn(), updates: 0, loads: 0, begins: 0, disposed: 0, failLoad: undefined as unknown, failBegin: undefined as unknown, available: 2, serverProtocol: undefined as number | undefined, client: undefined as unknown, opened: [] as { args: Record<string, unknown>; playback: unknown }[], make: undefined as unknown as (ms: number) => unknown
}));
const unsupported = Object.assign(new Error('unsupported'), { code: 'unsupported' });
vi.mock('../engine/index.js', () => ({
	loadEngine: async () => {
		engine.loads += 1;
		if (engine.failLoad) throw engine.failLoad;
		if (engine.client) return engine.client;
		const protocol = engine.available;
		return {
			protocol,
			context: { destination: {} },
			output: { connect: engine.connect },
			async forNextTrack() {
				engine.updates += 1;
				if (engine.available === protocol) return this;
				return (await import('../engine/index.js')).loadEngine();
			},
			begin: async () => {
				const crashed = engine.failBegin;
				engine.failBegin = undefined;
				if (crashed) throw crashed;
				return { clientPub: `04${(++engine.begins).toString(16).padStart(128, '0')}` };
			},
			open: async (args: { durationMs: number; protocol?: number }) => {
				if (args.protocol !== undefined && args.protocol !== protocol) throw unsupported;
				const playback = engine.make(args.durationMs);
				engine.opened.push({ args, playback });
				return playback;
			},
			dispose: () => { engine.disposed += 1; }
		};
	}
}));

const playbacks = () => engine.opened.map(({ playback }) => playback as FakePlayback);

beforeEach(() => {
	engine.updates = engine.loads = engine.begins = engine.disposed = 0;
	engine.failLoad = engine.failBegin = engine.client = undefined;
	engine.available = ENGINE_PROTOCOL;
	engine.serverProtocol = undefined;
	engine.opened.length = 0;
	engine.make = (ms) => new FakePlayback(ms);
	vi.resetModules();
});
afterEach(() => vi.unstubAllGlobals());

async function setup(allowed: boolean, serverAnswer: (clientPub?: string) => Response | undefined | Promise<Response | undefined> = () => undefined, supportsResume = true) {
	const [{ createPlayerController }, { noteProtectedPlayer }, { EngineAudio }] = await Promise.all([
		import('../controller.svelte.js'), import('./capability.js'), import('./engineAudio.js')
	]);
	noteProtectedPlayer(binding, allowed);
	const lifetime = new AbortController();
	const account: AccountSession = { generation: 'first', signal: lifetime.signal,
		isCurrent: () => !lifetime.signal.aborted, run: async (work) => !lifetime.signal.aborted ? work() : undefined };
	const bodies: Record<string, unknown>[] = [];
	const pieces: string[] = [];
	let starts = 0;
	const fetchFn = vi.fn<typeof fetch>(async (path, init) => {
		if (init?.method === 'GET') {
			pieces.push(String(path));
			return new Response(new Uint8Array([1, 2, 3]));
		}
		expect(new Headers(init?.headers).get(SESSION_BINDING_HEADER)).toBe(binding);
		const body = JSON.parse(String(init?.body));
		bodies.push(body);
		const refused = await serverAnswer(body.client_pub);
		if (refused) return refused;
		const playId = body.play_id ?? `play-${++starts}`;
		return Response.json({ ...receipt(body.session_id, body.track_id, playId),
			...(body.client_pub && { serverPub: SERVER_PUB, protocol: engine.serverProtocol ?? body.protocol }) }, { headers: { 'x-nntune-playback-ttl': '60', ...(supportsResume && { 'x-nntune-playback-resume': '1' }) } });
	});
	const notices: string[] = [];
	const hosts: InstanceType<typeof EngineAudio>[] = [];
	const player = createPlayerController(initial, { flush: async () => {
		const { streamUrl, protectedPlay } = player.selection;
		if (!streamUrl || media.audio || !protectedPlay) return;
		const audio = new EngineAudio({ isConnected: true }, streamUrl, protectedPlay, (message) => notices.push(message));
		hosts.push(audio);
		media.attach(audio);
		audio.announce();
	} }, undefined, { fetchFn });
	const { media } = player;
	player.bindBrowserPlayback(account, binding);
	player.reconcileLibrary(initial.tracks, () => true);
	return { player, media, bodies, pieces, notices, hosts, destroy: () => { player.destroy(); lifetime.abort(); } };
}

test('an account without the capability never loads the engine and starts plays exactly as before', async () => {
	const { player, media, bodies, destroy } = await setup(false);
	await media.playCurrent();
	expect(Object.keys(bodies[0]!).sort()).toEqual(['session_id', 'track_id']);
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/first\/[^/]+\/play-1$/);
	expect(player.selection.protectedPlay).toBeUndefined();
	expect(engine.loads).toBe(0);
	destroy();
});

test('an allowed account starts on the engine and its pieces come from the piece route', async () => {
	const { player, media, bodies, pieces, hosts, destroy } = await setup(true);
	await media.playCurrent();
	expect(bodies[0]).toMatchObject({ track_id: 'first', client_pub: `04${'1'.padStart(128, '0')}` });
	expect(player.selection.streamUrl).toBe('protected:play-1');
	const [playback] = playbacks();
	expect(engine.opened[0]!.args).toMatchObject({ trackId: 'first', playId: 'play-1', serverPub: SERVER_PUB, durationMs: 120_000 });
	expect(playback!.play).toHaveBeenCalledOnce();
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('playing'));
	expect(hosts[0]!.duration).toBe(120);

	const fetchPiece = engine.opened[0]!.args.fetchPiece as PieceFetch;
	await expect(fetchPiece(2, new AbortController().signal, (response) => response.arrayBuffer())).resolves.toMatchObject({ kind: 'piece' });
	expect(pieces).toEqual([expect.stringMatching(/^\/v1\/plays\/pieces\/first\/[^/]+\/play-1\/2$/)]);
	destroy();
});

test('the engine drives the transport: stalls, seeks, volume and the end of the track', async () => {
	const { media, hosts, destroy } = await setup(true);
	await media.playCurrent();
	const [playback] = playbacks();
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('playing'));

	playback!.emit('state', 'buffering');
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('starting'));
	playback!.emit('state', 'playing');
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('playing'));

	media.seek(media.attachmentVersion, 30);
	expect(playback!.seek).toHaveBeenCalledWith(30_000);
	expect(hosts[0]!.currentTime).toBe(30);

	media.sound.setVolume(0.5);
	expect(playback!.setVolume).toHaveBeenLastCalledWith(0.5);
	media.sound.toggleMute();
	expect(playback!.setVolume).toHaveBeenLastCalledWith(0);

	media.pauseCurrent();
	expect(playback!.pause).toHaveBeenCalled();
	expect(get(media.playbackStatus)).toBe('paused');
	destroy();
});

test.each([0, 100])('Retry resumes at the last settled %i ms when a decoder fails later', async (settledMs) => {
	const { media, destroy } = await setup(true);
	await media.playCurrent();
	const first = playbacks()[0]!;
	first.position = settledMs;
	first.emit('time', settledMs);
	await Promise.resolve();
	expect(get(media.absoluteSeek)).toMatchObject({ duration: 120, elapsed: settledMs / 1000, seeking: false });

	first.position = 200;
	first.emit('error', 'decode');
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('error'));
	await media.retryCurrent();
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('playing'));
	expect(media.audio?.currentTime).toBe(settledMs / 1000);
	destroy();
});

function delaySeek(playback: FakePlayback, host: EventTarget) {
	const seek = Promise.withResolvers<void>();
	playback.seek.mockImplementationOnce(async (ms) => {
		playback.emit('state', 'buffering');
		await seek.promise;
		playback.position = ms;
	});
	const seeked = new Promise<Event>((resolve) => host.addEventListener('seeked', resolve, { once: true }));
	return async () => {
		seek.resolve();
		await seeked;
		playback.emit('state', 'playing');
		await Promise.resolve();
	};
}

test.each(['play', 'seek'])('Next plays after a seek despite a stale paused report during %s', async (phase) => {
	const { player, media, hosts, destroy } = await setup(true);
	const first = new FakePlayback(120_000);
	engine.make = vi.fn(engine.make).mockReturnValueOnce(first);
	if (phase === 'play') {
		first.play.mockImplementationOnce(async () => {
			first.emit('state', 'paused');
			await Promise.resolve();
			first.emit('state', 'playing');
		});
	}
	await media.playCurrent();

	const finishSeek = delaySeek(first, hosts[0]!);
	media.seek(media.attachmentVersion, 30);
	await Promise.resolve();
	expect(hosts[0]!.seeking).toBe(true);
	if (phase === 'seek') first.emit('state', 'paused');
	await finishSeek();

	expect(hosts[0]!.paused).toBe(false);
	expect(player.transportStatus).toBe('playing');
	media.nextFromQueue('system');
	await vi.waitFor(() => expect(player.selection.track?.id).toBe('second'));
	expect(playbacks()[1]!.play).toHaveBeenCalledOnce();
	expect(player.transportStatus).toBe('playing');
	destroy();
});

test.each(['before', 'during'])('Pause %s a protected seek keeps Next paused after a late playing report', async (phase) => {
	const { player, media, hosts, destroy } = await setup(true);
	await media.playCurrent();
	const first = playbacks()[0]!;
	const finishSeek = delaySeek(first, hosts[0]!);
	if (phase === 'before') media.pauseCurrent();
	media.seek(media.attachmentVersion, 30);
	await Promise.resolve();
	expect(hosts[0]!.seeking).toBe(true);
	if (phase === 'during') media.pauseCurrent();
	await finishSeek();

	expect(first.pause).toHaveBeenCalledOnce();
	expect(hosts[0]!.paused).toBe(true);
	expect(player.transportStatus).toBe('paused');
	media.nextFromQueue('system');
	expect(player.selection.track?.id).toBe('second');
	expect(playbacks()).toHaveLength(1);
	destroy();
});

test('another device taking over stops the play with a notice, and Retry renews it with a fresh key', async () => {
	const { player, media, bodies, notices, hosts, destroy } = await setup(true);
	await media.playCurrent();
	const [first] = playbacks();
	first!.position = 41_000;
	first!.emit('error', 'superseded');
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('error'));
	expect(notices).toEqual(['Playing on another device.']);

	await media.retryCurrent();
	expect(bodies[1]).toMatchObject({ play_id: 'play-1', client_pub: `04${'2'.padStart(128, '0')}` });
	const [, second] = playbacks();
	expect(engine.opened[1]!.args).toMatchObject({ playId: 'play-1' });
	expect(first!.close).toHaveBeenCalled();
	expect(second!.seek).toHaveBeenCalledWith(41_000);
	expect(media.audio?.currentTime).toBe(41);
	expect(second!.play).toHaveBeenCalled();
	expect(player.selection.streamUrl).toBe('protected:play-1');
	expect(hosts).toHaveLength(1);
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('playing'));
	destroy();
});

test('a failed speaker connection falls back before requesting a protected grant', async () => {
	engine.connect.mockImplementationOnce(() => { throw new Error('no output'); });
	const { player, media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	expect(engine.disposed).toBe(1);
	expect(bodies[0]).not.toHaveProperty('client_pub');
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/first\//);
	destroy();
});

test('a failed replacement connection keeps the original engine and grant protocol', async () => {
	const { player, media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	engine.available = 3;
	engine.connect.mockImplementationOnce(() => { throw new Error('no output'); });
	await media.playSelected(player.queue.snapshot, 1, player.queue.sourceForQueuedPlay('second')!);
	expect(engine.disposed).toBe(1);
	expect(bodies.map(body => body.protocol)).toEqual([2, 2]);
	expect(player.selection.streamUrl).toBe('protected:play-2');
	destroy();
});

test('a browser that cannot run the engine plays on the old player and is not asked again', async () => {
	engine.failLoad = unsupported;
	const { player, media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	expect(Object.keys(bodies[0]!).sort()).toEqual(['session_id', 'track_id']);
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/first\//);

	await media.playSelected(player.queue.snapshot, 1, player.queue.sourceForQueuedPlay('second')!);
	expect(bodies).toHaveLength(2);
	expect(bodies[1]).not.toHaveProperty('client_pub');
	expect(engine.loads).toBe(1);
	destroy();
});

test('an engine that fails after the start reuses that play on the old player', async () => {
	engine.make = () => { throw unsupported; };
	const { player, media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	expect(bodies).toHaveLength(1);
	expect(bodies[0]).toHaveProperty('client_pub');
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/first\/[^/]+\/play-1$/);
	destroy();
});

test('a server speaking another protocol than the engine is answered on the old player', async () => {
	engine.serverProtocol = ENGINE_PROTOCOL + 1;
	const { player, media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	expect(bodies).toHaveLength(1);
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/first\/[^/]+\/play-1$/);
	expect(player.selection.protectedPlay).toBeUndefined();
	destroy();
});

test.each([[2, 3], [3, 2]])('web %i to %i pins renewals and switches on the next track', async (before, after) => {
	engine.available = before;
	const { player, media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	engine.available = after;
	playbacks()[0]!.emit('error', 'superseded');
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('error'));
	await media.retryCurrent();
	expect(engine.updates).toBe(0);
	await media.playSelected(player.queue.snapshot, 1, player.queue.sourceForQueuedPlay('second')!);
	expect(bodies.map((body) => body.protocol)).toEqual([before, before, after]);
	expect(engine.disposed).toBe(1);
	expect(player.selection.streamUrl).toBe('protected:play-2');
	destroy();
});

test('a crashed engine is dropped, the play goes to the old player, and the next play gets a new engine', async () => {
	engine.failBegin = Object.assign(new Error('worklet_failed'), { code: 'worklet_failed' });
	const { player, media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	expect(Object.keys(bodies[0]!).sort()).toEqual(['session_id', 'track_id']);
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/first\//);
	expect(engine.disposed).toBe(1);

	await media.playSelected(player.queue.snapshot, 1, player.queue.sourceForQueuedPlay('second')!);
	expect(engine.loads).toBe(2);
	expect(bodies[1]).toHaveProperty('client_pub');
	expect(player.selection.streamUrl).toBe('protected:play-2');
	destroy();
});

test('a renewal after the engine crashed shows the error, and the next Retry builds a new engine and plays', async () => {
	const { player, media, bodies, hosts, destroy } = await setup(true);
	await media.playCurrent();
	const [first] = playbacks();
	engine.failBegin = Object.assign(new Error('worklet_failed'), { code: 'worklet_failed' });
	first!.emit('error', 'worklet_failed');
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('error'));

	await media.retryCurrent();
	expect(get(media.playbackStatus)).toBe('error');
	expect(bodies).toHaveLength(1);
	expect(engine.disposed).toBe(1);

	await media.retryCurrent();
	expect(engine.loads).toBe(2);
	expect(bodies[1]).toMatchObject({ play_id: 'play-1', client_pub: expect.any(String) });
	expect(playbacks()).toHaveLength(2);
	expect(player.selection.streamUrl).toBe('protected:play-1');
	expect(hosts).toHaveLength(1);
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('playing'));
	destroy();
});

test('a play still waiting on its first piece does not hold the next selection', async () => {
	const { player, media, bodies, destroy } = await setup(true);
	engine.make = (ms) => {
		const playback = new FakePlayback(ms);
		playback.state = 'buffering';
		playback.play = vi.fn(() => new Promise<void>(() => {}));
		return playback;
	};
	void media.playCurrent();
	await vi.waitFor(() => expect(playbacks()).toHaveLength(1));
	engine.make = (ms) => new FakePlayback(ms);
	await media.playSelected(player.queue.snapshot, 1, player.queue.sourceForQueuedPlay('second')!);
	expect(bodies).toHaveLength(2);
	expect(player.selection.streamUrl).toBe('protected:play-2');
	destroy();
});

test('a stream the engine cannot play is answered on the old player, and the next track still tries the engine', async () => {
	engine.make = () => { throw unsupported; };
	const { player, media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/first\//);
	engine.make = (ms) => new FakePlayback(ms);
	await media.playSelected(player.queue.snapshot, 1, player.queue.sourceForQueuedPlay('second')!);
	expect(bodies[1]).toHaveProperty('client_pub');
	expect(player.selection.streamUrl).toBe('protected:play-2');
	destroy();
});

test('a start the server answers "not found" for is asked again without a key', async () => {
	const { player, media, bodies, destroy } = await setup(true, (clientPub) => clientPub ? new Response(null, { status: 404 }) : undefined);
	await media.playCurrent();
	expect(bodies.map((body) => 'client_pub' in body)).toEqual([true, false]);
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/first\//);
	destroy();
});

test('the session read grants the capability only for an exact true', async () => {
	const { readSessionBinding } = await import('../../library/session-verification.js');
	const { protectedPlayerAllowed } = await import('./capability.js');
	const owner: AccountSession = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async (work) => work() };
	for (const [flag, expected] of [[true, true], ['true', false], [1, false], [undefined, false]] as const) {
		vi.stubGlobal('fetch', vi.fn(async () => Response.json({ session_binding: binding, protected_player: flag })));
		await readSessionBinding(owner.signal, owner);
		expect(protectedPlayerAllowed(binding), String(flag)).toBe(expected);
	}
});

test('the protected host answers to the player test id and carries no audio element', async () => {
	const { render } = await import('svelte/server');
	const view = (await import('./ProtectedAudio.svelte')).default;
	const { body } = render(view, { props: { mediaRevision: 0, streamUrl: 'protected:play-1', attachNativeAudio: () => () => {}, notice: () => {},
		play: { playId: 'play-1', view, playback: new FakePlayback(1), startPending: false, follow: () => () => {}, replace() {}, close() {} } } });
	expect(body).toContain('data-testid="audio-player"');
	expect(body).not.toContain('<audio');
});

/** The real engine client, with a first Play that waits for the browser to let its audio context run. */
async function pickDuringResume(serverAnswer?: (start: number) => Response | undefined | Promise<Response | undefined>, upgrade = false, settled = false) {
	const waiting = Promise.withResolvers<void>(), running = Promise.withResolvers<void>();
	const answers = new Map<number, Promise<{ code: number }>>();
	const context = { state: settled ? 'running' : 'suspended', currentTime: 0, destination: {},
		resume: () => { waiting.resolve(); return settled ? Promise.resolve() : running.promise; }, suspend: async () => {},
		close: async () => { if (!settled) running.reject(new DOMException('The context was closed.', 'InvalidStateError')); } };
	function client(first: boolean, own: object, successor?: unknown): object {
		const link = {
			handlers: null as WorkletLink['handlers'],
			call: async (message: { session?: number }) => (first ? answers.get(message.session!) : undefined) ?? { code: 0 },
			post(message: Scoped) {
				if (message.type !== 'piece' && message.type !== 'play') return;
				const playing = message.type === 'play' && message.playing;
				if (!settled && first && message.type === 'play' && message.session === 1) return;
				queueMicrotask(() => link.handlers?.onStatus({ state: playing ? 'playing' : 'paused', fault: 0, hasInfo: true, positionMs: 0,
					decodedUntilMs: 1000, starved: false, queued: 1, seekReady: false, seekSeq: 0, lateMs: -1, at: 0 }));
			}
		};
		return Object.assign(Object.create(EngineClient.prototype), { sessions: 0, protocol: ENGINE_PROTOCOL, context: own, ownsContext: true, link,
			output: { connect() {} }, async forNextTrack() { return successor ?? this; }, begin: async () => ({ clientPub: SERVER_PUB }),
			node: { disconnect() {} }, volume: { gain: { setTargetAtTime() {} }, disconnect() {} } });
	}
	engine.client = client(true, context, upgrade && client(false, { ...context, state: 'running', resume: async () => {}, close: async () => {} }) || undefined);
	let starts = 0;
	const page = await setup(true, () => serverAnswer?.(++starts));
	const { media, player } = page;
	const playing = media.playCurrent();
	if (settled) await playing;
	else {
		await waiting.promise;
		await new Promise((done) => setTimeout(done));
	}
	const [first] = page.hosts;
	expect(first!.paused).toBe(false);
	const pick = (index: number, ready = true) => {
		if (ready) context.state = 'running';
		return media.playSelected(player.queue.snapshot, index, player.queue.sourceForQueuedPlay(['first', 'second'][index]!)!);
	};
	return { ...page, first: first!, pick, answers, context };
}

test('a song chosen while the first Play waits for the browser is selected and plays', async () => {
	const { player, bodies, pick, destroy } = await pickDuringResume();
	await pick(1);
	expect([bodies.length, player.selection.track!.id, player.transportStatus]).toEqual([2, 'second', 'playing']);
	destroy();
});

test.each(['plays', 'is refused'])('the first Play times out while a chosen song is still requested, which then %s', async (end) => {
	const answer = Promise.withResolvers<Response | undefined>();
	const { player, first, bodies, pick, context, destroy } = await pickDuringResume((start) => start === 2 ? answer.promise : undefined);
	const chosen = pick(1, false);
	await vi.waitFor(() => expect(bodies).toHaveLength(2));
	await new Promise((done) => setTimeout(done, 600));
	expect(first.paused).toBe(false);
	context.state = 'running';
	answer.resolve(end === 'plays' ? undefined : new Response(null, { status: 409 }));
	await chosen;
	if (end === 'plays') expect([player.selection.track!.id, player.transportStatus]).toEqual(['second', 'playing']);
	else {
		expect(player.queueAnnouncement.text).toBe('Could not start playback.');
		await vi.waitFor(() => expect([first.paused, player.transportStatus]).toEqual([true, 'paused']));
		expect(player.selection.track!.id).toBe('first');
	}
	destroy();
});

test('a Play refused with no other start under way shows it at once', async () => {
	const { player, first, destroy } = await pickDuringResume();
	await vi.waitFor(() => expect([first.paused, player.transportStatus]).toEqual([true, 'paused']));
	destroy();
});

test('a song that starts on a newer engine while the first Play still waits is selected and plays', async () => {
	const { player, bodies, pick, destroy } = await pickDuringResume(undefined, true);
	await pick(1);
	expect([bodies.length, player.selection.track!.id, player.transportStatus]).toEqual([2, 'second', 'playing']);
	destroy();
});

test('the first Play ends paused when the song that opened on a newer engine is dropped', async () => {
	const { player, first, pick, destroy } = await pickDuringResume((start) => start === 2
		? Response.json({ ...receipt('another-tab', 'second', 'play-2'), serverPub: SERVER_PUB, protocol: ENGINE_PROTOCOL }) : undefined, true);
	await pick(1);
	expect(player.queueAnnouncement.text).toBe('Could not start playback.');
	await vi.waitFor(() => expect([first.paused, player.transportStatus]).toEqual([true, 'paused']));
	expect(player.selection.track!.id).toBe('first');
	destroy();
});

test('a second choice made while the first one opens is the one that plays', async () => {
	const { player, media, bodies, pick, answers, destroy } = await pickDuringResume();
	const opening = Promise.withResolvers<{ code: number }>();
	answers.set(2, opening.promise);
	const dropped = pick(1);
	await vi.waitFor(() => expect(bodies).toHaveLength(2));
	await new Promise((done) => setTimeout(done));
	const last = Promise.withResolvers<{ code: number }>();
	answers.set(3, last.promise);
	const chosen = pick(1);
	opening.resolve({ code: 0 });
	await dropped;
	await new Promise((done) => setTimeout(done, 20));
	last.resolve({ code: 0 });
	await chosen;
	expect([bodies.length, player.selection.track!.id, get(media.playbackStatus), player.selection.streamUrl]).toEqual([3, 'second', 'playing', 'protected:play-3']);
	destroy();
});

test('a chosen song that the engine cannot play commits on the old player', async () => {
	const { player, pick, answers, destroy } = await pickDuringResume();
	answers.set(2, Promise.resolve({ code: 3 }));
	await pick(1);
	expect(player.selection.streamUrl).toMatch(/^\/v1\/plays\/media\/second\//);
	destroy();
});

test.each(['engine', 'receipt'])('the first Play ends paused, after the failure is told, when the chosen song fails at the %s', async (at) => {
	const { player, first, pick, answers, destroy } = await pickDuringResume((start) => at === 'receipt' && start === 2
		? Response.json({ ...receipt('another-tab', 'second', 'play-2'), serverPub: SERVER_PUB, protocol: ENGINE_PROTOCOL }) : undefined);
	if (at === 'engine') answers.set(2, Promise.resolve({ code: 1 }));
	await pick(1);
	expect(player.queueAnnouncement.text).toBe('Could not start playback.');
	await vi.waitFor(() => expect([first.paused, player.transportStatus]).toEqual([true, 'paused']));
	expect(player.selection.track!.id).toBe('first');
	destroy();
});


test.each(['engine refusal', 'invalid receipt', 'accepted'])('a choice after settled playback handles %s', async (outcome) => {
	const { player, media, first, pick, answers, destroy } = await pickDuringResume((start) => outcome === 'invalid receipt' && start === 2
		? Response.json({ ...receipt('another-tab', 'second', 'play-2'), serverPub: SERVER_PUB, protocol: ENGINE_PROTOCOL }) : undefined, false, true);
	try {
		expect(player.transportStatus).toBe('playing');
		const activity: string[] = [];
		first.addEventListener('pause', () => {
			if (player.selection.track?.id === 'first') activity.push('pause');
		});
		if (outcome === 'engine refusal') answers.set(2, Promise.resolve({ code: 1 }));
		await pick(1);
		if (outcome === 'accepted') {
			expect([player.selection.track!.id, player.transportStatus, activity]).toEqual(['second', 'playing', []]);
			return;
		}
		expect(player.queueAnnouncement.text).toBe('Could not start playback.');
		await vi.waitFor(() => expect([first.paused, player.transportStatus, activity]).toEqual([true, 'paused', ['pause']]));
		expect(player.selection.track!.id).toBe('first');
		await media.playCurrent();
		expect([player.selection.track!.id, player.transportStatus]).toEqual(['first', 'playing']);
	} finally {
		destroy();
	}
});

test('Play after Pause confirms ownership once and keeps the buffered decoder in place', async () => {
	const { media, bodies, destroy } = await setup(true);
	await media.playCurrent();
	const playback = playbacks()[0]!;
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('playing'));
	playback.position = 11_000;
	playback.emit('timeupdate');
	media.pauseCurrent();
	await Promise.resolve();
	await media.playCurrent();
	await vi.waitFor(() => expect(bodies).toHaveLength(2));
	expect(bodies[1]).toMatchObject({ play_id: 'play-1', protocol: ENGINE_PROTOCOL });
	expect(bodies[1]).not.toHaveProperty('client_pub');
	expect(engine.opened).toHaveLength(1);
	expect(playback.close).not.toHaveBeenCalled();
	expect(playback.seek).not.toHaveBeenCalled();
	expect(playback.play).toHaveBeenCalledTimes(2);
	destroy();
});

test('a TTL-only API gets full protected renewal immediately on resume', async () => {
	const { media, bodies, destroy } = await setup(true, undefined, false);
	await media.playCurrent();
	media.pauseCurrent();
	await Promise.resolve();
	await media.playCurrent();
	await vi.waitFor(() => expect(get(media.playbackStatus)).toBe('playing'));
	expect(bodies).toHaveLength(2);
	expect(bodies[1]).toMatchObject({ play_id: 'play-1', protocol: ENGINE_PROTOCOL, client_pub: expect.any(String) });
	expect(playbacks()[1]!.play).toHaveBeenCalledOnce();
	destroy();
});

test.each([401, 403, 404, 429])('resume refusal %i never retries with a fresh key', async (status) => {
	const { media, bodies, destroy } = await setup(true, (key) => key ? undefined : new Response(null, { status }));
	await media.playCurrent();
	media.pauseCurrent();
	await Promise.resolve();
	await media.playCurrent();
	expect(bodies).toHaveLength(2);
	expect(bodies[1]).not.toHaveProperty('client_pub');
	expect(engine.opened).toHaveLength(1);
	expect(media.audio?.paused).toBe(true);
	destroy();
});

test('a refused protected resume leaves buffered audio paused', async () => {
	const { media, destroy } = await setup(true, (key) => key ? undefined : new Response(null, { status: 403 }));
	await media.playCurrent();
	const playback = playbacks()[0]!;
	media.pauseCurrent();
	await Promise.resolve();
	await media.playCurrent();
	expect(playback.play).toHaveBeenCalledOnce();
	expect(media.audio?.paused).toBe(true);
	destroy();
});

test('a protected resume after key expiry opens a fresh decoder', async () => {
	const { media, destroy } = await setup(true);
	await media.playCurrent();
	media.pauseCurrent();
	await Promise.resolve();
	const clock = vi.spyOn(Date, 'now').mockReturnValue(Date.now() + 61_000);
	try {
		await media.playCurrent();
		expect(engine.opened).toHaveLength(2);
		expect(playbacks()[1]!.play).toHaveBeenCalledOnce();
	} finally {
		clock.mockRestore();
		destroy();
	}
});

test.each([false, true])('same-turn Pause and Play carry through Next during a seek (stale pause: %s)', async (stale) => {
	const { player, media, hosts, destroy } = await setup(true);
	await media.playCurrent();
	const first = playbacks()[0]!;
	const seek = Promise.withResolvers<void>();
	first.seek.mockImplementationOnce(() => seek.promise);
	media.seek(media.attachmentVersion, 30);
	await Promise.resolve();
	expect(hosts[0]!.seeking).toBe(true);
	media.pauseCurrent();
	const resume = media.playCurrent();
	if (stale) first.emit('state', 'paused');
	await resume;
	media.nextFromQueue('system');
	await vi.waitFor(() => expect(player.selection.track?.id).toBe('second'));
	seek.resolve();
	first.emit('state', 'playing');
	await Promise.resolve();
	expect(playbacks()).toHaveLength(2);
	expect(playbacks()[1]!.play).toHaveBeenCalledOnce();
	expect(player.transportStatus).toBe('playing');
	destroy();
});
