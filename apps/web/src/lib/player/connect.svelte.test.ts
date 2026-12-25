import { expect, onTestFinished, test, vi } from 'vitest';
import { ApiClient } from '../api/client.js';
import { createDevicesApi, type DeviceSync, type MemberDevice } from './devicesApi.js';
import { createDeviceConnect } from './connect.svelte.js';
import { attempt, claimPause, claimPlay } from '../latest.js';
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
	const reply: DeviceSync & { status?: number; refuse?: boolean; gate?: Promise<unknown> } = { devices: [], commands: [], poll_hint_ms: 15_000 };
	const fetchFn: typeof fetch = async (input, init) => {
		const path = String(input);
		const body = init?.body ? JSON.parse(String(init.body)) : undefined;
		if (path === '/v1/me/devices/sync') {
			syncs.push(body);
			const { status, refuse: _, gate: __, ...rest } = reply;
			if (status) return Response.json({ code: 'rate_limited', message: 'Slow down', retryable: true }, { status, headers: { 'retry-after': '1' } });
			reply.commands = [];
			return Response.json(rest);
		}
		if (reply.refuse && path.endsWith('/commands')) return Response.json({ code: 'unavailable', message: 'x', retryable: true }, { status: 503 });
		const command = /^\/v1\/me\/devices\/([^/]+)\/commands$/.exec(path);
		if (command) { sent.push({ device: command[1]!, body }); await reply.gate; return Response.json({ ok: true }, { status: 202 }); }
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
	return { ...fixture, connect, syncs, sent, reply, tick, end };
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

test('picking another player sends each queued edition under its own id', async () => {
	const { player, connect, sent, reply, tick } = connected();
	const entry = (id: string) => ({ id, recordingMbid: M1, title: 'Song', artist: 'Fixture Band', streamUrl: '' });
	player.replaceQueue({ tracks: [entry(P1), entry(P2)], currentIndex: 0 });
	reply.devices = [other(null)];
	await tick(1);
	void connect.transferTo(connect.others[0]!);
	await tick(1);
	expect(sent[0]!.body.args).toMatchObject({ track_id: `${M1}_${P1}`, queue: [`${M1}_${P1}`, `${M1}_${P2}`] });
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

test('picking another player hands over the track, place and what follows, and lets go only once it is playing there', async () => {
	const { player, connect, sent, reply, tick } = connected();
	reply.devices = [other(null)];
	await tick(1);
	const stop = vi.spyOn(player, 'stopPlayback');
	const done = connect.transferTo(connect.others[0]!);
	await tick(1);
	expect(sent).toEqual([{ device: 'phone-1', body: { kind: 'transfer',
		args: { track_id: 'first', position_ms: 0, paused: false, queue: ['first', 'second'] } } }]);
	await tick(3_000);
	expect(stop).not.toHaveBeenCalled();
	reply.devices = [playing('first', 0)];
	await tick(1_000);
	await done;
	expect(stop).toHaveBeenCalled();
});

test('a player that never starts is not left holding the only copy: this one takes it back and says so', async () => {
	const { player, connect, sent, reply, tick } = connected();
	reply.devices = [other(null)];
	await tick(1);
	const stop = vi.spyOn(player, 'stopPlayback');
	const announce = vi.spyOn(player, 'announceQueue');
	const done = connect.transferTo(connect.others[0]!);
	await tick(20_000);
	await done;
	expect(stop).not.toHaveBeenCalled();
	expect(announce).toHaveBeenCalledWith(expect.stringMatching(/^Could not move playback\./), true);
	expect(sent.at(-1)).toEqual({ device: 'phone-1', body: { kind: 'pause', args: {} } });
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

test('a move that fails after the session has ended does not start this player again', async () => {
	const { connect, sent, media, play, reply, tick, end } = connected();
	reply.devices = [other(null)];
	await tick(1);
	await play(0);
	media.audio!.dispatchEvent(new Event('playing'));
	await tick(1);
	expect(connect.playing).toBe(true);
	const resume = vi.spyOn(media, 'resumeAfterMove');
	void connect.transferTo(connect.others[0]!);
	end();
	await tick(25_000);
	expect(sent.map(({ body }) => body.kind)).toEqual(['transfer']);
	expect(resume).not.toHaveBeenCalled();
});

test('a move that fails after a newer press here leaves that press alone', async () => {
	const { connect, media, play, reply, tick } = connected();
	reply.devices = [other(null)];
	await tick(1);
	await play(0);
	media.audio!.dispatchEvent(new Event('playing'));
	await tick(1);
	const resume = vi.spyOn(media, 'resumeAfterMove');
	const done = connect.transferTo(connect.others[0]!);
	await tick(1);
	const newer = claimPlay(), loads = Promise.withResolvers<void>();
	void attempt(loads.promise);
	await tick(20_000);
	await done;
	expect(resume).not.toHaveBeenCalled();
	expect(newer()).toBe(true);
	loads.resolve();
});

test('a move the other player never got leaves a waiting Play wanted and resumes what played here', async () => {
	const { connect, media, play, reply, tick } = connected();
	reply.devices = [other(null)];
	await tick(1);
	await play(0);
	media.audio!.dispatchEvent(new Event('playing'));
	await tick(1);
	const resume = vi.spyOn(media, 'resumeAfterMove');
	const waiting = claimPlay();
	reply.refuse = true;
	await connect.transferTo(connect.others[0]!);
	expect(resume).toHaveBeenCalledOnce();
	expect(waiting()).toBe(true);
});

test('a move the other player got wins over a waiting Play', async () => {
	const { connect, reply, tick } = connected();
	reply.devices = [other(null)];
	await tick(1);
	const waiting = claimPlay();
	void connect.transferTo(connect.others[0]!);
	await tick(1);
	expect(waiting()).toBe(false);
});

test('a control that works after the session here has ended overtakes nothing', async () => {
	const { connect, reply, tick, end } = connected();
	reply.devices = [playing('second')];
	await tick(1);
	const waiting = claimPlay();
	const pressed = connect.control('pause');
	end();
	await pressed;
	expect(waiting()).toBe(true);
	await expect(waiting.settled(1)).resolves.toBe(true);
});

test('picking a third player moves what the listening player has, not this tab\'s queue', async () => {
	const { connect, sent, reply, tick } = connected();
	reply.devices = [playing('second', 30_000), { ...other(null), device_id: 'tablet-1', label: 'iPad', kind: 'tablet' }];
	await tick(1);
	void connect.transferTo(connect.others.find((device) => device.device_id === 'tablet-1')!);
	await tick(1);
	expect(sent.map(({ device, body }) => [device, body.kind])).toEqual([['phone-1', 'pause'], ['tablet-1', 'transfer']]);
	expect(sent[1]!.body.args).toMatchObject({ track_id: 'second', paused: false, queue: ['second'] });
	expect(sent[1]!.body.args.position_ms).toBeGreaterThanOrEqual(31_000);
});

type Media = ReturnType<typeof connected>['media'];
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
	expect(sent.map(({ device, body }) => [device, body.kind])).toEqual([['phone-1', 'transfer']]);
	await tick(20_000);
	expect(connect.moving).toBe(false);
	expect(announce).toHaveBeenCalledTimes(1);
});

test('a failed move gives playback back only to a player that was playing', async () => {
	const { player, connect, sent, reply, tick } = connected();
	reply.devices = [playing('second'), tablet];
	await tick(1);
	await connect.control('pause');
	const announce = vi.spyOn(player, 'announceQueue');
	void connect.transferTo(connect.others.find((device) => device.device_id === 'tablet-1')!);
	await tick(20_000);
	expect(sent.some(({ device, body }) => device === 'phone-1' && body.kind === 'play')).toBe(false);
	expect(announce).toHaveBeenCalledWith('Could not move playback.', true);
});

/** Two other players, `from` this one or the phone, and the move under way. */
async function moving(from: 'here' | 'phone') {
	const kit = connected(), { connect, reply, sent, tick, play, media } = kit;
	reply.devices = [from === 'phone' ? playing('second') : other(null), tablet];
	await tick(1);
	if (from === 'here') {
		await play(0);
		const audio = media.audio!;
		Object.assign(audio, { pause: () => Object.assign(audio, { paused: true }) });
		audio.dispatchEvent(new Event('playing'));
		await tick(1);
	}
	const to = from === 'phone' ? 'tablet-1' : 'phone-1';
	const track = from === 'phone' ? 'second' : 'first';
	return { ...kit, track, commands: () => sent.map(({ device, body }) => `${device} ${body.kind}`),
		stop: vi.spyOn(kit.player, 'stopPlayback'), resume: vi.spyOn(media, 'resumeAfterMove'),
		move: () => connect.transferTo(connect.others.find((device) => device.device_id === to)!),
		/** The player the song moved to reports `id`, playing. */
		reports: (id: string) => { reply.devices = reply.devices.map((device) => device.device_id === to ? { ...device, state: { ...playing(id).state!, state_ago_ms: 0 } } : device); },
		pick: async () => { claimPlay(); await play(1); media.audio!.dispatchEvent(new Event('playing')); } };
}

test.each([['here', ['phone-1 transfer', 'phone-1 pause']], ['phone', ['phone-1 pause', 'tablet-1 transfer', 'tablet-1 pause']]] as const)(
	'a move from %s that works after a newer song started here keeps that song and pauses only the moved one', async (from, expected) => {
	const { move, pick, reports, track, tick, stop, commands } = await moving(from);
	const done = move();
	await tick(1);
	await pick();
	reports(track);
	await tick(1_000);
	await done;
	await tick(1);
	expect(stop).not.toHaveBeenCalled();
	expect(commands()).toEqual(expected);
});

test('a move from the phone that fails after a newer song started here does not start the phone again', async () => {
	const { move, pick, tick, commands } = await moving('phone');
	const done = move();
	await tick(1);
	await pick();
	await tick(20_000);
	await done;
	expect(commands()).toEqual(['phone-1 pause', 'tablet-1 transfer', 'tablet-1 pause']);
});

test('a song that starts here before the phone answers its pause ends the move there', async () => {
	const { connect, reply, move, pick, tick, commands } = await moving('phone');
	const gate = Promise.withResolvers<void>();
	reply.gate = gate.promise;
	const done = move();
	await tick(1);
	await pick();
	gate.resolve();
	await done;
	expect(commands()).toEqual(['phone-1 pause']);
	expect(connect.moving).toBe(false);
});

test('a session that ends before the phone answers its pause sends the song nowhere', async () => {
	const { reply, move, end, tick, commands } = await moving('phone');
	const gate = Promise.withResolvers<void>();
	reply.gate = gate.promise;
	const done = move();
	await tick(1);
	end();
	gate.resolve();
	await done;
	expect(commands()).toEqual(['phone-1 pause']);
});

test.each([['still plays the moved song', false, true], ['has since been given another song', true, false], ['was controlled from here since', false, false]] as const)(
	'a newer song that starts here only after the move worked pauses a player that %s', async (state, changed, pauses) => {
	const { connect, move, pick, reports, stop, track, tick, commands } = await moving('here');
	const done = move();
	await tick(1);
	claimPlay();
	reports(track);
	await tick(1_000);
	await done;
	expect(stop).not.toHaveBeenCalled();
	expect(commands()).toEqual(['phone-1 transfer']);
	if (changed) reports(T2);
	if (state.startsWith('was')) await connect.control('next');
	await tick(16_000);
	await pick();
	expect(commands().includes('phone-1 pause')).toBe(pauses);
});

test('a newer song that never gets past starting leaves the player that took the move alone', async () => {
	const { move, reports, track, tick, commands, media } = await moving('here');
	const done = move();
	await tick(1);
	const play = Promise.withResolvers<void>();
	Object.assign(media.audio!, { play: () => play.promise });
	const pressed = media.playCurrent();
	reports(track);
	await tick(1_000);
	await done;
	play.reject(new DOMException('refused', 'NotAllowedError'));
	await pressed;
	await tick(1_000);
	expect(commands()).toEqual(['phone-1 transfer']);
});

test.each(['before', 'after'] as const)('a press of Play that fails %s the move does gives playback back to the phone, once', async (when) => {
	const { reply, move, tick, commands } = await moving('phone');
	const loads = Promise.withResolvers<void>();
	reply.devices = reply.devices.map((device) => device.device_id === 'phone-1' ? playing('second') : device);
	const done = move();
	await tick(1);
	claimPlay();
	const pressed = attempt(loads.promise);
	if (when === 'before') { loads.resolve(); await pressed; }
	await tick(20_000);
	await done;
	if (when === 'after') {
		expect(commands()).toEqual(['phone-1 pause', 'tablet-1 transfer', 'tablet-1 pause']);
		loads.resolve();
		await pressed;
	}
	await tick(1_000);
	expect(commands()).toEqual(['phone-1 pause', 'tablet-1 transfer', 'tablet-1 pause', 'phone-1 play']);
});

test.each<[string, (kit: Awaited<ReturnType<typeof moving>>) => unknown]>([
	['a pause here', () => claimPause()],
	['another move', ({ move }) => void move()],
	['the end of the session', ({ end }) => end()]
])('%s after a failed move keeps the phone from starting again when the newer song fails', async (_, act) => {
	const kit = await moving('phone'), { move, tick, commands } = kit;
	const loads = Promise.withResolvers<void>();
	const done = move();
	await tick(1);
	claimPlay();
	const pressed = attempt(loads.promise);
	await tick(20_000);
	await done;
	await act(kit);
	loads.resolve();
	await pressed;
	await tick(1);
	expect(commands()).not.toContain('phone-1 play');
});

type Report = [track: string, paused: boolean];
test.each<[string, (Report | undefined)[]]>([
	['pauses the song it had', [['second', true]]],
	['has not run the pause yet', [['second', false]]],
	['went on to its next song and has not run the pause yet', [[T2, false]]],
	['went on to its next song before the pause stopped it', [[T2, false], [T2, true]]],
	['is no longer listed', [undefined]]
])('a move that fails starts a phone that %s again, once', async (_, reports) => {
	const { reply, move, tick, commands, player } = await moving('phone');
	const announce = vi.spyOn(player, 'announceQueue');
	const done = move();
	await tick(1);
	for (const report of reports) {
		reply.devices = reply.devices.filter((device) => device.device_id !== 'phone-1');
		if (report) reply.devices.unshift(other({ track_id: report[0], position_ms: 0, paused: report[1], volume: 70, state_ago_ms: 0 }));
		await tick(1_000);
	}
	await tick(20_000);
	await done;
	expect(commands()).toEqual(['phone-1 pause', 'tablet-1 transfer', 'tablet-1 pause', 'phone-1 play']);
	expect(announce).toHaveBeenLastCalledWith('Could not move playback. Still playing on Safari on iPhone.', true);
});

type Seen = { track?: string; paused: boolean; at?: number };
/** This page beside the phone, whose reports the test makes. Each keeps the time it was made, as the server does. */
async function besidePhone(first: Seen) {
	const kit = connected(), { connect, reply, sent, tick } = kit;
	reply.poll_hint_ms = 2_000;
	const report = ({ track = 'second', paused, at = 0 }: Seen) => {
		const made = performance.now();
		reply.devices = [other({ track_id: track, position_ms: at, paused, volume: 70, get state_ago_ms() { return performance.now() - made; } }), tablet];
	};
	report(first);
	await tick(1);
	const row = (id: string) => connect.others.find((device) => device.device_id === id)!;
	return { ...kit, report, move: () => connect.transferTo(row('tablet-1')), plays: () => sent.filter(({ device, body }) => device === 'phone-1' && body.kind === 'play').length };
}
/** A phone at 10 s of its song, paused from the bar here. */
async function pausedInBar() {
	const kit = await besidePhone({ paused: false, at: 9_000 });
	await kit.connect.control('pause');
	await kit.tick(400);
	kit.report({ paused: true, at: 10_000 });
	await kit.tick(2_000);
	return kit;
}

test.each<[string, number, Seen[]]>([
	['has not reported since', 0, []],
	['reports the old pause while it collects the Play', 0, [{ paused: true, at: 10_000 }]],
	['collects both at once', 0, [{ paused: true, at: 10_000 }, { paused: true, at: 10_020 }]],
	['plays, and then the move pauses it', 1_000, [{ paused: true, at: 10_000 }, { paused: false, at: 10_400 }, { paused: true, at: 12_400 }]]
])('Play in the bar, then a move that fails, starts a phone again that %s', async (_, wait, reports) => {
	const { connect, report, move, tick, plays } = await pausedInBar();
	await connect.control('play');
	await tick(wait);
	const done = move();
	await tick(1);
	for (const seen of reports) { report(seen); await tick(1_000); }
	await tick(20_000);
	await done;
	expect(plays()).toBe(2);
});

test.each([['works', 2], ['fails', 1]] as const)('Play in the bar that %s only after a move began decides whether the phone plays when the move fails', async (answer, times) => {
	const { connect, reply, move, tick, plays } = await pausedInBar();
	const gate = Promise.withResolvers<void>();
	reply.gate = gate.promise;
	const pressed = connect.control('play');
	await tick(1);
	reply.gate = undefined!;
	const done = move();
	await tick(1_000);
	if (answer === 'works') gate.resolve(); else gate.reject(new Error('lost'));
	await pressed;
	await tick(21_000);
	await done;
	expect(plays()).toBe(times);
});

type Beside = Awaited<ReturnType<typeof besidePhone>>;
const next = ({ connect }: Beside) => connect.control('next');
/** Presses Next twice, the second time before this page has seen the song of the first. */
async function nextTwice(kit: Beside) {
	await next(kit);
	await kit.tick(500);
	await next(kit);
	kit.report({ track: T2, paused: false, at: 350 });
	kit.connect.refresh();
	await kit.tick(400);
	expect(kit.connect.remote?.state?.track_id).toBe(T2);
}
test.each<[string, (kit: Beside) => unknown, Seen[]]>([
	['Next', next, [{ track: T2, paused: false, at: 400 }, { track: T2, paused: true, at: 430 }]],
	['Next, when the phone reports late', next, [{ track: T2, paused: false, at: 400 }, { track: T2, paused: true, at: 1_100 }]],
	['Next, collected with the move’s pause', next, [{ paused: true, at: 9_900 }]],
	['Next twice while the bar is behind', nextTwice, [{ track: T1, paused: false, at: 300 }, { track: T1, paused: true, at: 330 }]],
	['Previous, which starts the song over', ({ connect }) => connect.control('previous'), [{ paused: false, at: 300 }, { paused: true, at: 330 }]],
	['Previous, which starts the song over, collected with the move’s pause', ({ connect }) => connect.control('previous'), [{ paused: false, at: 9_600 }, { paused: true, at: 0 }]]
])('%s in the bar, then a move that fails, starts the phone again', async (_, press, reports) => {
	const kit = await besidePhone({ paused: false, at: 9_000 }), { report, move, tick, plays } = kit;
	await press(kit);
	await tick(300);
	const done = move();
	await tick(100);
	for (const seen of reports) { report(seen); await tick(420); }
	await tick(20_000);
	await done;
	expect(plays()).toBe(1);
});

test.each([['Next', (media: Media) => media.nextFromQueue(), 1], ['Next, then Pause', (media: Media) => { media.nextFromQueue(); media.pauseCurrent(); }, 0]] as const)(
	'%s pressed while a move from here is out decides what plays when it fails', async (_, press, times) => {
	const { move, tick, resume, media, queue, commands } = await moving('here');
	const done = move();
	await tick(1);
	press(media);
	expect(currentTrack(queue.snapshot)?.id).toBe('second');
	await tick(20_000);
	await done;
	expect(resume).toHaveBeenCalledTimes(times);
	expect(currentTrack(queue.snapshot)?.id).toBe('second');
	expect(commands()).toEqual(['phone-1 transfer', 'phone-1 pause']);
});

test('a song picked before a move from the phone, and still loading when it works, is stopped', async () => {
	const { media, move, reports, track, tick, commands } = await moving('phone');
	const stop = vi.spyOn(media, 'pauseForMove');
	const done = move();
	await tick(1);
	reports(track);
	await tick(1_000);
	await done;
	expect(stop).toHaveBeenCalledOnce();
	expect(commands()).toEqual(['phone-1 pause', 'tablet-1 transfer']);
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
