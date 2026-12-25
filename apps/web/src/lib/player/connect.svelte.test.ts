import { expect, onTestFinished, test, vi } from 'vitest';
import { ApiClient } from '../api/client.js';
import { createDevicesApi, type DeviceSync, type MemberDevice } from './devicesApi.js';
import { createDeviceConnect } from './connect.svelte.js';
import { currentTrack } from './queue.js';
import { binding, initial, setup } from './fixtures/browserPlayback.js';
import { createPlayerController } from './controller.svelte.js';

const [T1, T2] = ['11111111-1111-4111-8111-111111111111', '22222222-2222-4222-8222-222222222222'];
const [M1, P1, P2] = ['33333333-3333-4333-8333-333333333333', '44444444-4444-4444-8444-444444444444', '55555555-5555-4555-8555-555555555555'];
const catalogue = (mbid: string) => ({ mbid, title: `Song ${mbid[0]}`, artist: 'Fixture Band', available: true, duration_ms: 120_000 });

const other = (state: MemberDevice['state']): MemberDevice => ({
	device_id: 'phone-1', label: 'Safari on iPhone', kind: 'phone', is_self: false, state, seen_ago_ms: 0
});
const playing = (track_id: string, position_ms = 10_000) => other({ track_id, position_ms, paused: false, volume: 70, state_ago_ms: 1000 });

function connected(bound = true) {
	vi.useFakeTimers();
	vi.stubGlobal('document', Object.assign(new EventTarget(), { visibilityState: 'visible', baseURI: 'https://nntune.test/', location: { origin: 'https://nntune.test' } }));
	vi.stubGlobal('window', new EventTarget());
	onTestFinished(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });
	const fixture = setup(60, bound);
	if (!bound) fixture.player.registerDevice(fixture.account, binding);
	const syncs: Record<string, any>[] = [];
	const sent: { device: string; body: Record<string, any> }[] = [];
	const reply: DeviceSync & { status?: number } = { devices: [], commands: [], poll_hint_ms: 15_000, handoff: null };
	// Handoff replies wait for these, in order.
	const held: Promise<void>[] = [];
	let seq = 0;
	const fetchFn: typeof fetch = async (input, init) => {
		const path = String(input);
		const body = init?.body ? JSON.parse(String(init.body)) : undefined;
		if (path === '/v1/me/devices/sync') {
			syncs.push(body);
			const { status, ...rest } = reply;
			if (status) return Response.json({ code: 'rate_limited', message: 'Slow down', retryable: true }, { status, headers: { 'retry-after': '1' } });
			reply.commands = [];
			return Response.json(rest);
		}
		const command = /^\/v1\/me\/devices\/([^/]+)\/commands$/.exec(path);
		if (command) { sent.push({ device: command[1]!, body }); return Response.json({ ok: true }, { status: 202 }); }
		const handoff = /^\/v1\/me\/devices\/([^/]+)\/handoff$/.exec(path);
		if (handoff) { sent.push({ device: handoff[1]!, body: { kind: 'handoff', ...body } }); await held.shift(); return Response.json({ seq: ++seq }); }
		const track = /^\/v1\/tracks\/(.+)$/.exec(path);
		if (track) return [P1, P2].includes(track[1]!) ? new Response(null, { status: 404 }) : Response.json({ ...catalogue(track[1]!), ...(track[1] === M1 && { track_id: P1 }) });
		return new Response(null, { status: 404 });
	};
	const connect = createDeviceConnect(fixture.player, ({ owner, binding }) => {
		const client = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding } });
		return { ...createDevicesApi(client), get: client.get.bind(client) };
	});
	const end = connect.start(fixture.player.device!);
	onTestFinished(end);
	const tick = (ms: number) => vi.advanceTimersByTimeAsync(ms);
	return { ...fixture, connect, syncs, sent, reply, tick, end, held };
}

test('it reports this player, then polls at the pace the server asks for', async () => {
	const { player, connect, syncs, reply, tick } = connected();
	await tick(1);
	expect(syncs).toHaveLength(1);
	expect(syncs[0]).toMatchObject({ device_id: player.device!.id, kind: 'desktop', state: { track_id: 'first', paused: true } });
	reply.devices = [playing(T1)];
	reply.poll_hint_ms = 2_000;
	await tick(15_000);
	expect(syncs).toHaveLength(2);
	expect(connect.remote?.label).toBe('Safari on iPhone');
	await tick(2_000);
	expect(syncs).toHaveLength(3);
});

test('a route that is off ends the loop instead of polling forever', async () => {
	const { syncs, reply, tick } = connected();
	reply.status = 404;
	await tick(1);
	await tick(120_000);
	expect(syncs).toHaveLength(1);
});

test('a throttled sync keeps the last view and asks again after a second', async () => {
	const { connect, syncs, reply, tick } = connected();
	reply.devices = [playing('first')];
	reply.poll_hint_ms = 2_000;
	await tick(1);
	reply.status = 429;
	await tick(2_000);
	expect(syncs).toHaveLength(2);
	expect(connect.remote?.device_id).toBe('phone-1');
	reply.status = undefined;
	await vi.waitFor(() => expect(syncs).toHaveLength(3), { timeout: 3_000 });
});

test('a play, pause or skip sent from another player runs here', async () => {
	const { queue, reply, tick } = connected();
	await tick(1);
	reply.commands = [{ id: 1, kind: 'next' }];
	await tick(15_000);
	expect(currentTrack(queue.snapshot)?.id).toBe('second');
});

test('a transfer starts the track through the normal play path and puts it where the other player stopped', async () => {
	const { player, queue, media, fetchFn, reply, tick } = connected();
	await tick(1);
	reply.commands = [{ id: 1, kind: 'transfer', args: { track_id: T1, position_ms: 42_000, paused: false, queue: [T1, T2] } }];
	await tick(15_000);
	await vi.waitFor(() => expect(media.audio?.paused).toBe(false));
	expect(queue.snapshot.tracks.map(({ id }) => id)).toEqual([T1, T2]);
	expect(JSON.parse(String(fetchFn.mock.calls.at(-1)![1]!.body))).toMatchObject({ track_id: T1, session_id: player.device!.id });
	expect(media.audio?.currentTime).toBe(42);
});

test('a transfer names the recording and the edition, and keeps two editions of one recording apart', async () => {
	const { queue, media, fetchFn, syncs, reply, tick } = connected();
	await tick(1);
	reply.commands = [{ id: 1, kind: 'transfer', args: { track_id: `${M1}_${P1}`, position_ms: 0, paused: false, queue: [`${M1}_${P1}`, `${M1}_${P2}`] } }];
	await tick(15_000);
	await vi.waitFor(() => expect(media.audio?.paused).toBe(false));
	expect(queue.snapshot.tracks.map(({ id }) => id)).toEqual([P1, P2]);
	expect(JSON.parse(String(fetchFn.mock.calls.at(-1)![1]!.body))).toMatchObject({ track_id: P1 });
	await tick(15_000);
	expect(syncs.at(-1)).toMatchObject({ state: { track_id: `${M1}_${P1}` } });
});

test('the queue a move hands over names each queued edition under its own id', async () => {
	const { player, syncs, reply, tick } = connected();
	const entry = (id: string) => ({ id, recordingMbid: M1, title: 'Song', artist: 'Fixture Band', streamUrl: '' });
	player.replaceQueue({ tracks: [entry(P1), entry(P2)], currentIndex: 0 });
	reply.devices = [{ ...other(null), device_id: player.device!.id, is_self: true, queue_rev: null }, other(null)];
	await tick(1);
	await tick(500);
	expect(syncs.at(-1)).toMatchObject({ state: { track_id: `${M1}_${P1}` }, queue: { ids: [`${M1}_${P1}`, `${M1}_${P2}`] } });
});

test('a browser that will not start audio is offered a tap', async () => {
	const { connect, media, reply, tick } = connected();
	await tick(1);
	reply.commands = [{ id: 1, kind: 'transfer', args: { track_id: T1, position_ms: 0, paused: false, queue: [T1] } }];
	const attach = media.attach;
	media.attach = (audio) => { audio.play = vi.fn(async () => { throw new DOMException('blocked', 'NotAllowedError'); }); return attach(audio); };
	await tick(15_000);
	await vi.waitFor(() => expect(connect.waiting).toBe(true));
	connect.tapToPlay();
	expect(connect.waiting).toBe(false);
});

test('picking another player asks the API to move playback there from here, and lets go only once it is playing there', async () => {
	const { player, connect, sent, reply, tick } = connected();
	reply.devices = [other(null)];
	await tick(1);
	const stop = vi.spyOn(player, 'stopPlayback');
	const done = connect.transferTo(connect.others[0]!);
	await tick(1);
	expect(sent).toEqual([{ device: 'phone-1', body: { kind: 'handoff', from: player.device!.id, local: true } }]);
	await tick(3_000);
	expect(stop).not.toHaveBeenCalled();
	reply.handoff = { seq: 1, destination: 'phone-1', accepted: true };
	reply.devices = [playing('first', 0)];
	await tick(1_000);
	await done;
	expect(stop).toHaveBeenCalled();
});

test('a player that never starts is not left holding the only copy: this one asks for it back, unless the move went out, and says so', async () => {
	const { player, connect, media, attach, play, sent, reply, tick } = connected();
	reply.devices = [other(null)];
	await play(0);
	const audio = attach();
	await media.playCurrent();
	audio.dispatchEvent(new Event('playing'));
	await tick(1);
	expect(connect.playing).toBe(true);
	const stop = vi.spyOn(player, 'stopPlayback');
	const announce = vi.spyOn(player, 'announceQueue');
	const done = connect.transferTo(connect.others[0]!);
	await tick(32_000);
	await done;
	expect(stop).not.toHaveBeenCalled();
	expect(announce).not.toHaveBeenCalledWith('Could not move playback. Playing here.', true);
	expect(announce).toHaveBeenCalledWith('Could not confirm playback on Safari on iPhone.', true);
	expect(sent.at(-1)).toEqual({ device: player.device!.id, body: { kind: 'handoff', from: player.device!.id, after: 1, local: false } });
});

test('only a fresh playing report for the selected edition confirms a move', async () => {
	const { player, connect, reply, tick } = connected();
	const track = { id: P2, recordingMbid: M1, title: 'Song', artist: 'Band', streamUrl: '' };
	player.replaceQueue({ tracks: [track], currentIndex: 0 });
	reply.devices = [other(null)];
	await tick(1);
	const stop = vi.spyOn(player, 'stopPlayback');
	const done = connect.transferTo(connect.others[0]!);
	const exact = playing(`${M1}_${P2}`);
	reply.devices = [exact];
	reply.handoff = { seq: 1, destination: 'phone-1', pending: true, accepted: false };
	await tick(1_000);
	expect(stop).not.toHaveBeenCalled();
	reply.handoff.accepted = true;
	for (const report of [
		playing(`${M1}_${P1}`), playing(M1), playing(`${T1}_${P2}`),
		other({ ...exact.state!, paused: true }), other({ ...exact.state!, state_ago_ms: 20_000 })
	]) {
		reply.devices = [report];
		await tick(2_000);
		expect(stop).not.toHaveBeenCalled();
		expect(connect.moving).toBe(true);
	}
	reply.devices = [exact];
	await tick(500);
	await done;
	expect(stop).toHaveBeenCalledOnce();
});

test('picking a third player moves the listening one\'s playback, not this tab\'s queue', async () => {
	const { connect, sent, reply, tick } = connected();
	const iPad = { ...other(null), device_id: 'tablet-1', label: 'iPad', kind: 'tablet' as const };
	reply.devices = [playing('second', 30_000), iPad];
	await tick(1);
	void connect.transferTo(connect.others.find((device) => device.device_id === 'tablet-1')!);
	await tick(1);
	expect(sent).toEqual([{ device: 'tablet-1', body: { kind: 'handoff', from: 'phone-1', local: false } }]);
});

const tablet = { ...other(null), device_id: 'tablet-1', label: 'iPad', kind: 'tablet' as const };

test('a pick while a transfer is pending sends nothing', async () => {
	const { player, connect, sent, reply, tick } = connected();
	reply.devices = [other(null), tablet];
	await tick(1);
	const announce = vi.spyOn(player, 'announceQueue');
	void connect.transferTo(connect.others.find((device) => device.device_id === 'phone-1')!);
	await tick(1);
	expect(connect.moving).toBe(true);
	await connect.transferTo(connect.others.find((device) => device.device_id === 'tablet-1')!);
	await tick(1);
	expect(sent.map(({ device, body }) => [device, body.kind])).toEqual([['phone-1', 'handoff']]);
	await tick(32_000);
	expect(connect.moving).toBe(false);
	expect(announce).toHaveBeenCalledTimes(1);
});

test('a command that waited behind another does not run once the session it was sent to has ended', async () => {
	const { player, media, reply, tick, end } = connected();
	await tick(1);
	const play = vi.spyOn(media, 'playCurrent').mockResolvedValue();
	const stop = vi.spyOn(player, 'stopPlayback').mockImplementationOnce(() => end());
	reply.commands = [{ id: 1, kind: 'transfer', args: { track_id: T1, position_ms: 0, paused: false, queue: [T1] } }, { id: 2, kind: 'play' }];
	await tick(15_000);
	expect(stop).toHaveBeenCalled();
	expect(play).not.toHaveBeenCalled();
});

test.each(['move', 'Play here', 'Play'])('a late answer to a %s from an ended session leaves the next session\'s move alone', async (kind) => {
	const { connect, player, media, play, reply, sent, tick, end, held } = connected();
	const old = Promise.withResolvers<void>(), next = Promise.withResolvers<void>();
	held.push(old.promise, next.promise);
	reply.devices = [kind === 'move' ? other(null) : playing(T1)];
	await tick(1);
	if (kind === 'move') await play(0);
	const first = kind === 'move' ? connect.transferTo(connect.others[0]!) : kind === 'Play' ? media.playCurrent() : connect.playHereFromRemote();
	await tick(1);
	expect([connect.moving, sent.length]).toEqual([true, 1]);
	end();
	onTestFinished(connect.start({ ...player.device! }));
	reply.devices = [playing(T1)];
	await tick(1_000);
	void connect.playHereFromRemote();
	await tick(1);
	expect([connect.moving, sent.length]).toEqual([true, 2]);
	old.resolve();
	await first;
	await tick(1);
	expect(connect.moving).toBe(true);
	next.resolve();
});

test('a failed move gives playback back only to a player that was playing', async () => {
	const { player, connect, sent, reply, tick } = connected();
	reply.devices = [playing('second'), tablet];
	await tick(1);
	await connect.control('pause');
	const announce = vi.spyOn(player, 'announceQueue');
	void connect.transferTo(connect.others.find((device) => device.device_id === 'tablet-1')!);
	await tick(32_000);
	expect(sent.map(({ device, body }) => [device, body.kind])).toEqual([['phone-1', 'pause'], ['tablet-1', 'handoff']]);
	expect(announce).toHaveBeenCalledWith('Could not move playback.', true);
});

test('a volume change shows where it was set until the other player reports it', async () => {
	const { connect, sent, reply, tick } = connected();
	reply.devices = [playing('first')];
	reply.poll_hint_ms = 2_000;
	await tick(1);
	await connect.setVolume(30);
	expect(sent.at(-1)?.body).toEqual({ kind: 'volume', args: { level: 30 } });
	await tick(2_000);
	expect(connect.remote?.state?.volume).toBe(30);
});

test('a hidden player with a track keeps listening for commands, slowly', async () => {
	const { syncs, reply, tick } = connected();
	Object.assign(document, { visibilityState: 'hidden' });
	reply.poll_hint_ms = 60_000;
	await tick(1);
	expect(syncs).toHaveLength(1);
	await tick(15_000);
	expect(syncs).toHaveLength(2);
});

test('Play here asks the API for the other player\'s playback and starts it here, from where it stopped, once handed over', async () => {
	const { connect, player, sent, fetchFn, queue, media, reply, tick } = connected();
	reply.devices = [playing('second', 30_000)];
	await tick(1);
	expect(connect.remote?.device_id).toBe('phone-1');
	const pull = connect.playHereFromRemote();
	await tick(1);
	expect(sent).toEqual([{ device: player.device!.id, body: { kind: 'handoff', from: 'phone-1', local: false } }]);
	expect(connect.moving).toBe(true);
	await tick(1_000);
	expect(fetchFn.mock.calls.some(([path]) => String(path).endsWith('/plays'))).toBe(false);
	reply.handoff = { seq: 1, destination: player.device!.id };
	reply.commands = [{ id: -1, handoff: 1, kind: 'transfer', args: { track_id: 'second', position_ms: 31_500, paused: false, queue: ['second'] } }];
	await tick(500);
	await pull;
	expect(JSON.parse(String(fetchFn.mock.calls.at(-1)![1]!.body)).track_id).toBe('second');
	expect(currentTrack(queue.snapshot)?.id).toBe('second');
	expect(media.audio?.currentTime).toBeGreaterThanOrEqual(31.5);
	expect(media.audio?.currentTime).toBeLessThan(32);
});

test('a pause sent from here shows at once and keeps the bar so the other player can be resumed', async () => {
	const { connect, sent, reply, tick } = connected();
	reply.devices = [playing('first')];
	reply.poll_hint_ms = 2_000;
	await tick(1);
	await connect.control('pause');
	expect(sent.at(-1)?.body.kind).toBe('pause');
	expect(connect.remote?.state?.paused).toBe(true);
	await tick(2_000);
	expect(connect.remote?.state?.paused).toBe(true);
});

test('a tab that has not played is already a device, and keeps its id when it plays', () => {
	const lifetime = new AbortController();
	const account = { generation: 'first', signal: lifetime.signal, isCurrent: () => !lifetime.signal.aborted, run: async <T>(work: () => T) => work() };
	const player = createPlayerController(initial, { flush: async () => {} }, undefined, {});
	onTestFinished(() => player.destroy());
	expect(player.device).toBeUndefined();
	player.registerDevice(account, binding);
	const { id } = player.device!;
	player.bindBrowserPlayback(account, binding);
	expect(player.device?.id).toBe(id);
	lifetime.abort();
	expect(player.device).toBeUndefined();
});

test('a transfer to a tab that has only registered binds its playback session and starts the track', async () => {
	const { player, queue, media, reply, tick } = connected(false);
	const { id } = player.device!;
	await tick(1);
	reply.commands = [{ id: 1, kind: 'transfer', args: { track_id: T1, position_ms: 42_000, paused: false, queue: [T1] } }];
	await tick(15_000);
	await vi.waitFor(() => expect(media.audio?.paused).toBe(false));
	expect(queue.snapshot.tracks.map(({ id }) => id)).toEqual([T1]);
	expect(player.device?.id).toBe(id);
});

test('a move that fails after the session has ended does not start this player again', async () => {
	const { connect, sent, media, play, reply, tick, end, held } = connected();
	reply.devices = [other(null)];
	await tick(1);
	await play(0);
	media.audio!.dispatchEvent(new Event('playing'));
	await tick(1);
	expect(connect.playing).toBe(true);
	const resume = vi.spyOn(media, 'playCurrent');
	const pending = Promise.withResolvers<void>();
	held.push(pending.promise);
	const done = connect.transferTo(connect.others[0]!);
	end();
	pending.reject(new TypeError('Connection lost'));
	await done;
	await tick(40_000);
	expect(sent.map(({ body }) => body.kind)).toEqual(['handoff']);
	expect(resume).not.toHaveBeenCalled();
});
