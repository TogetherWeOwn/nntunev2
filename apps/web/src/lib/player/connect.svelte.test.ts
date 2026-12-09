import { expect, onTestFinished, test, vi } from 'vitest';
import { ApiClient } from '../api/client.js';
import { createDevicesApi, type DeviceSync, type MemberDevice } from './devicesApi.js';
import { createDeviceConnect } from './connect.svelte.js';
import { currentTrack } from './queue.js';
import { setup } from './fixtures/browserPlayback.js';

const [T1, T2] = ['11111111-1111-4111-8111-111111111111', '22222222-2222-4222-8222-222222222222'];
const catalogue = (mbid: string) => ({ mbid, title: `Song ${mbid[0]}`, artist: 'Fixture Band', available: true, duration_ms: 120_000 });

const other = (state: MemberDevice['state']): MemberDevice => ({
	device_id: 'phone-1', label: 'Safari on iPhone', kind: 'phone', is_self: false, state, seen_ago_ms: 0
});
const playing = (track_id: string, position_ms = 10_000) => other({ track_id, position_ms, paused: false, volume: 70, state_ago_ms: 1000 });

/** A player with the sync route faked: `reply` is what the next sync returns. */
function connected() {
	vi.useFakeTimers();
	vi.stubGlobal('document', Object.assign(new EventTarget(), { visibilityState: 'visible', baseURI: 'https://nntune.test/', location: { origin: 'https://nntune.test' } }));
	vi.stubGlobal('window', new EventTarget());
	onTestFinished(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });
	const fixture = setup();
	const syncs: Record<string, any>[] = [];
	const sent: { device: string; body: Record<string, any> }[] = [];
	const reply: DeviceSync & { status?: number } = { devices: [], commands: [], poll_hint_ms: 15_000 };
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
		const track = /^\/v1\/tracks\/(.+)$/.exec(path);
		if (track) return Response.json(catalogue(track[1]!));
		return new Response(null, { status: 404 });
	};
	const connect = createDeviceConnect(fixture.player, ({ owner, binding }) => {
		const client = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding } });
		return { ...createDevicesApi(client), get: client.get.bind(client) };
	});
	// Effects only run in a browser build; the app starts this from the player's session.
	onTestFinished(connect.start(fixture.player.device!));
	const tick = (ms: number) => vi.advanceTimersByTimeAsync(ms);
	return { ...fixture, connect, syncs, sent, reply, tick };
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
	// A refusal loads its limit parser first, which takes real time.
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
	// This player asks for its own grant under its own id; nothing arrives from the other player.
	expect(JSON.parse(String(fetchFn.mock.calls.at(-1)![1]!.body))).toMatchObject({ track_id: T1, session_id: player.device!.id });
	expect(media.audio?.currentTime).toBe(42);
});

test('a browser that will not start audio is offered a tap', async () => {
	const { connect, media, reply, tick } = connected();
	await tick(1);
	reply.commands = [{ id: 1, kind: 'transfer', args: { track_id: T1, position_ms: 0, paused: false, queue: [T1] } }];
	// The next attached element refuses to play, as a browser does without a gesture.
	const attach = media.attach;
	media.attach = (audio) => { audio.play = vi.fn(async () => { throw new DOMException('blocked', 'NotAllowedError'); }); return attach(audio); };
	await tick(15_000);
	await vi.waitFor(() => expect(connect.waiting).toBe(true));
	connect.tapToPlay();
	expect(connect.waiting).toBe(false);
});

test('picking another player pauses here and hands over the track, place and what follows', async () => {
	const { connect, sent, reply, tick } = connected();
	reply.devices = [other(null)];
	await tick(1);
	await connect.transferTo(connect.others[0]!);
	expect(sent).toEqual([{ device: 'phone-1', body: { kind: 'transfer',
		args: { track_id: 'first', position_ms: 0, paused: false, queue: ['first', 'second'] } } }]);
});

test('Play here asks the other player to pause and starts its track here from where it has got to', async () => {
	const { connect, sent, fetchFn, queue, media, reply, tick } = connected();
	reply.devices = [playing('second', 30_000)];
	await tick(1);
	expect(connect.remote?.device_id).toBe('phone-1');
	await connect.playHereFromRemote();
	expect(sent[0]).toEqual({ device: 'phone-1', body: { kind: 'pause', args: {} } });
	expect(JSON.parse(String(fetchFn.mock.calls.at(-1)![1]!.body)).track_id).toBe('second');
	expect(currentTrack(queue.snapshot)?.id).toBe('second');
	expect(media.audio?.currentTime).toBeGreaterThanOrEqual(31);
});

test('a pause sent from here shows at once and keeps the bar so the other player can be resumed', async () => {
	const { connect, sent, reply, tick } = connected();
	reply.devices = [playing('first')];
	reply.poll_hint_ms = 2_000;
	await tick(1);
	await connect.control('pause');
	expect(sent.at(-1)?.body.kind).toBe('pause');
	expect(connect.remote?.state?.paused).toBe(true);
	// The other player has not reported yet, so the next read still says playing.
	await tick(2_000);
	expect(connect.remote?.state?.paused).toBe(true);
});
