import { startRadio } from '../catalogue/radio.js';
import { createTestListener } from '../listener/testing.js';
import { expect, onTestFinished, test, vi } from 'vitest';
import { ApiClient } from '../api/client.js';
import { createDevicesApi, type DeviceCommand, type DeviceState, type MemberDevice } from './devicesApi.js';
import { createDeviceConnect } from './connect.svelte.js';
import { currentTrack, moveTrack, type Track } from './queue.js';
import { receipt, setup } from './fixtures/browserPlayback.js';
import { onPaywall, type PaywallModel } from '../billing/planLimit.js';
import { enqueueNext, enqueueTracks, playQueue, playTracks } from '../catalogue/play.js';
import { rowsFromLibrary } from '../library/library-rows.js';
import { queuedRow } from '../library/play-rows.js';
import type { PickedId } from '../catalogue/ids.js';
import type { CatalogueTrack } from '../catalogue/client.js';
import { handleAppShortcut } from './appShortcuts.js';
import type { AppPlayer } from './appPlayerContext.js';

// Synthetic catalogue: 25 recordings, and recording 05 again later in the queue as its second edition.
const { owner: musicOwner } = createTestListener();
const mbid = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;
const edition = (n: number, e = 'a') => `ed${String(n).padStart(2, '0')}${e}`;
const entry = (n: number, e = 'a'): Track => ({ id: edition(n, e), recordingMbid: mbid(n), title: `Song ${n}${e}`, artist: 'Fixture Band', streamUrl: '' });
const QUEUE = [...Array.from({ length: 25 }, (_, i) => entry(i + 1)).slice(0, 22), entry(5, 'b'), entry(23), entry(24), entry(25)];

// One in-memory store standing in for /v1/me/devices: the shape member_devices.rs answers, with its 45 s liveness, 30 s
// command hold, and the member's one handoff as STEP_SQL and HANDOFF_SQL keep it. `clock` orders statements as their
// now() does. A device that played alone when it was dropped leaves its name in `away`, as in member_away. Without
// `queues`, the API before device queues were stored.
function store(queues = true) {
	type Row = { label: string; kind: MemberDevice['kind']; state?: DeviceState; stateAt: number; seenAt: number; queue?: { rev: string; ids: string[] };
		reported?: number; began?: number; leased?: number; takenSeq?: number; taken?: number; asked?: number; visit?: number; solo?: boolean };
	const rows = new Map<string, Row>();
	const away = new Map<string, Pick<Row, 'label' | 'kind' | 'seenAt' | 'visit'>>();
	const inbox = new Map<string, (DeviceCommand & { id: number; at: number })[]>();
	const live = (device: string) => Date.now() - (rows.get(device)?.seenAt ?? -Infinity) < 45_000;
	let id = 0, clock = 0;
	let handoff: { seq: number; destination: string; source: string; waits: string[]; delivered: boolean; at: number; holds: boolean; concerns?: string[]; streams: number } | undefined;
	const paused = (row: Row | undefined) => row?.state?.paused ?? true;
	const alone = (row: Row | undefined) => !!row?.solo && !paused(row);
	// SOUNDING_SQL: a pause counts once it is newer than the lease, because a start is known here before its device reports it.
	const quiet = (row: Row | undefined) => paused(row) && (row?.reported ?? 0) >= (row?.leased ?? 0);
	// Whoever waits here may start in its turn: the pause for the others goes with it.
	const expire = () => {
		if (!handoff) return;
		handoff.at = -Infinity;
		for (const wait of handoff.waits) inbox.set(wait, (inbox.get(wait) ?? []).filter(({ kind }) => kind !== 'pause'));
	};
	/** The other device that played alone and was heard of last. One that is out of reach goes first. */
	const lost = (self: string) => {
		const near = ({ seenAt }: { seenAt: number }) => Number(Date.now() - seenAt < 17_500);
		const [found] = [...[...rows].filter(([, row]) => alone(row)), ...away].filter(([device]) => device !== self)
			.sort(([, a], [, b]) => near(a) - near(b) || b.seenAt - a.seenAt);
		return found ? { device_id: found[0], label: found[1].label, kind: found[1].kind, seen_ago_ms: Date.now() - found[1].seenAt } : null;
	};
	// A device has answered handoff `seq` when a report of its own, after the sync that showed it `seq`, says it is paused.
	const answered = (device: string, seq: number) => {
		const row = rows.get(device);
		return !!row && (row.takenSeq ?? 0) >= seq && paused(row) && (row.reported ?? 0) > (row.taken ?? Infinity);
	};
	const startHeld = (device: string) => (inbox.get(device) ?? []).some(({ kind, at }) => (kind === 'play' || kind === 'transfer') && Date.now() - at < 30_000);
	/** Sounding::yielding: with room for more than one device, who stops for a start on `to` beside the source of a move. */
	const yields = (streams: number, to: string, source?: string) => {
		const others = [...rows].filter(([device, row]) => device !== to && device !== source && !quiet(row)).sort(([, a], [, b]) => (a.leased ?? a.began ?? 0) - (b.leased ?? b.began ?? 0));
		return others.slice(0, Math.max(0, others.length + 1 - streams)).map(([device]) => device);
	};
	const offline = new Set<string>();
	const synced = new Map<string, number>();
	return {
		offline,
		holder: undefined as string | undefined,
		// False for an API from before a sync said which handoff it had heard of: it refuses the field.
		hears: true,
		// False for an API from before a page counted its sign-offs: it refuses that field.
		counts: true,
		// False for an API from before it said which device had played alone: it refuses a sync or a handoff that asks.
		solos: true,
		// How many devices the member's plan lets play at once.
		streams: 1,
		refused: 0,
		readMs: 0,
		beforeRead: undefined as ((path: string) => Promise<void>) | undefined,
		// Every request waits this long each way; with `throttle`, a device syncing again within 250 ms of its last
		// accepted sync gets 429 as from member_devices.rs.
		latencyMs: 0,
		// A command or handoff POST waits this much longer on its way in.
		commandMs: 0,
		replyMs: 0,
		// A handoff POST from one device that waits this much longer on its way in.
		slow: new Map<string, number>(),
		// How much longer each sync takes to reach the database, drawn per request.
		syncInMs: undefined as (() => number) | undefined,
		throttle: false,
		// How soon a page that is alone syncs again. The API says 15 s.
		aloneMs: 2_000,
		silent: (device: string) => quiet(rows.get(device)),
		leased: (device: string) => { if (rows.has(device)) rows.get(device)!.leased = ++clock; },
		forget: (device: string) => { rows.delete(device); away.delete(device); },
		// The device whose turn waits or is on its way: until it accepts that start, it counts like one that plays.
		get starting() { return handoff && (handoff.delivered ? handoff.waits.includes(handoff.destination) && rows.get(handoff.destination)?.takenSeq !== handoff.seq : Date.now() - handoff.at < 30_000) ? handoff.destination : undefined; },
		away,
		// False for an API whose start route cannot ask other devices to pause.
		stops: true,
		/** STOP_OTHERS_SQL, which the start route runs after a check that passed. */
		stopOthers(self: string, visit = 0): { playing: boolean; solo?: ReturnType<typeof lost> } {
			const row = rows.get(self);
			if (row) row.visit = Math.max(row.visit ?? 0, visit);
			const starts = handoff && Date.now() - handoff.at < 30_000 && (!handoff.delivered || handoff.waits.includes(handoff.destination)) ? handoff.destination : undefined;
			inbox.set(self, (inbox.get(self) ?? []).filter(({ kind }) => kind !== 'pause'));
			const playing = [...rows.keys()].filter((other) => other !== self && live(other) && (!paused(rows.get(other)) || other === starts));
			for (const other of playing) if (!inbox.get(other)?.some(({ kind }) => kind === 'pause')) inbox.set(other, [...(inbox.get(other) ?? []), { kind: 'pause', id: ++id, at: Date.now() }]);
			return { playing: playing.length > 0, ...(this.solos && { solo: lost(self) }) };
		},
		/** UNSYNCED_SQL: what a device says on the start route when its syncs fail. True when it has to stop. */
		unsynced(self: string, { label, kind, state, bounded }: { label: string; kind: string; state: DeviceState; bounded?: true }, visit = 0): boolean {
			away.delete(self);
			rows.set(self, { ...rows.get(self), label, kind, state, stateAt: Date.now(), seenAt: Date.now(), reported: ++clock, visit: Math.max(rows.get(self)?.visit ?? 0, visit),
				solo: !state.paused && !bounded } as Row);
			const asked = inbox.get(self) ?? [];
			if (!state.paused) return asked.some(({ kind, at }) => kind === 'pause' && Date.now() - at < 30_000);
			inbox.set(self, asked.filter(({ kind }) => kind !== 'pause'));
			if (handoff && !(handoff.delivered && handoff.destination === self)) handoff.waits = handoff.waits.filter((wait) => wait !== self);
			return false;
		},
		get handoff() { return handoff; },
		handle(device: string, path: string, body: Record<string, any> | undefined, method = 'POST'): Response {
			if (offline.has(device)) throw new TypeError('Failed to fetch');
			const gone = method === 'DELETE' && /^\/v1\/me\/devices\/([^/]+)$/.exec(path);
			if (gone) {
				// REMOVE_SQL: that page has said something since, so it is back.
				const visit = body?.visit ?? Infinity;
				if ((away.get(gone[1]!)?.visit ?? 0) <= visit) away.delete(gone[1]!);
				if ((rows.get(gone[1]!)?.visit ?? 0) > visit || (handoff?.holds && away.has(gone[1]!))) return new Response(null, { status: 204 });
				rows.delete(gone[1]!);
				if (handoff?.holds && !handoff.delivered && handoff.destination === gone[1]) expire();
				if (handoff) handoff.waits = handoff.waits.filter((wait) => wait !== gone[1]);
				return new Response(null, { status: 204 });
			}
			if (path === '/v1/me/devices/sync') {
				if (this.throttle && Date.now() - (synced.get(body!.device_id) ?? -Infinity) < 250) {
					return Response.json({ code: 'rate_limited', message: 'too many requests', retryable: true }, { status: 429 });
				}
				synced.set(body!.device_id, Date.now());
				const row = rows.get(body!.device_id);
				if ((!queues && body!.queue) || (!this.hears && 'heard' in body!) || (!(this.hears && this.counts) && 'visit' in body!) || (!this.solos && 'bounded' in body!)) {
					this.refused++;
					return Response.json({ code: 'invalid_request' }, { status: 400 });
				}
				const self = body!.device_id as string;
				// A device that a pending handoff needs keeps its row, and holds it up only for its 45 s.
				const needed = handoff && !handoff.delivered && Date.now() - handoff.at < 30_000
					? [handoff.source, ...handoff.waits.filter((wait) => !handoff!.holds || !alone(rows.get(wait)))] : [];
				const kept = [...away].filter(([device, { seenAt }]) => device !== self && Date.now() - seenAt < 25 * 3_600_000).sort(([, a], [, b]) => b.seenAt - a.seenAt).slice(0, 7);
				away.clear();
				for (const [device, name] of kept) away.set(device, name);
				for (const [other, row] of rows) {
					if (other === self || live(other) || needed.includes(other)) continue;
					rows.delete(other);
					if (this.solos && alone(row) && Date.now() - row.seenAt < 25 * 3_600_000) away.set(other, row);
				}
				const mine: Row = { ...row, label: body!.label, kind: body!.kind, state: body!.state ?? row?.state,
					began: body!.state && !body!.state.paused && paused(row) ? ++clock : row?.began,
					stateAt: body!.state ? Date.now() : row?.stateAt ?? Date.now(), seenAt: Date.now(), queue: body!.queue ?? row?.queue,
					reported: body!.state ? ++clock : row?.reported, visit: Math.max(row?.visit ?? 0, body!.visit ?? 0),
					solo: body!.state ? !body!.state.paused && (!body!.bounded || ![...rows].some(([other, { seenAt }]) => other !== self && Date.now() - seenAt < 40_000)) : row?.solo };
				rows.set(self, mine);
				// STEP_SQL: this reply shows the newest handoff, delivers it here once every wait has answered, and pops commands.
				const now = !handoff?.concerns || handoff.concerns.includes(self) ? handoff : undefined, knows = body!.heard === undefined || (paused(mine) && body!.heard >= (now?.seq ?? 0));
				if (now && now.destination !== self && mine.takenSeq !== now.seq && knows) Object.assign(mine, { takenSeq: now.seq, taken: body!.heard === undefined ? ++clock : 0 });
				if (now?.destination === self && mine.asked !== now.seq) Object.assign(mine, { asked: now.seq, takenSeq: undefined });
				if (now?.delivered && now.destination === self && body!.accepted === now.seq) mine.takenSeq = now.seq;
				if (now?.delivered && now.destination === self && body!.state && (knows || !paused(mine))) now.waits = paused(mine) ? [] : [self];
				if (now && !now.delivered && answered(self, now.seq)) now.waits = now.waits.filter((id) => id !== self);
				let start: (DeviceCommand & { id: number; handoff: number; args?: unknown }) | undefined;
				if (now && rows.get(now.source)?.state?.track_id && now.destination === self && !now.delivered && Date.now() - now.at < 30_000 && now.waits.every((wait) => wait === self || answered(wait, now.seq) || (rows.has(wait) && !live(wait) && !(now.holds && alone(rows.get(wait)))))) {
					now.delivered = true;
					now.waits = [self];
					const source = rows.get(now.source);
					const track = source?.state?.track_id;
					if (now.source === self) start = { id: -now.seq, kind: 'play', handoff: now.seq, args: { displaced: !!this.holder && this.holder !== self && live(this.holder) } };
					else if (track) start = { id: -now.seq, kind: 'transfer', handoff: now.seq, args: { track_id: track, position_ms: source.state!.position_ms,
						paused: false, queue: source.queue?.ids ?? [] } };
				}
				const commands = [...(inbox.get(self) ?? []).filter(({ at }) => Date.now() - at < 30_000).map(({ at, ...command }) => command), ...(start ? [start] : [])];
				inbox.delete(self);
				const devices = [...rows].filter(([device_id]) => live(device_id)).map(([device_id, row]) => ({ device_id, label: row.label, kind: row.kind,
					is_self: device_id === body!.device_id, seen_ago_ms: Date.now() - row.seenAt,
					state: row.state ? { ...row.state, position_ms: row.state.track_id && row.state.position_ms, state_ago_ms: Date.now() - row.stateAt } : null,
					...(queues && { queue_rev: row.queue?.rev ?? null }) }));
				return Response.json({ devices, commands, max_streams: devices.length > 1 ? this.streams : 1, poll_hint_ms: devices.length > 1 ? 2_000 : this.aloneMs, ...(this.solos && { solo: this.streams > 1 ? null : lost(self) }), handoff: now ? { seq: now.seq, destination: now.destination, source: now.source,
					...(this.hears && { heard: now.destination !== self || now.delivered ? now.seq : now.seq - 1 }),
					accepted: now.delivered && rows.get(now.destination)?.takenSeq === now.seq,
					pending: now.delivered ? now.waits.includes(now.destination) : Date.now() - now.at < 30_000 } : null });
			}
			const moved = /^\/v1\/me\/devices\/([^/]+)\/handoff$/.exec(path);
			if (moved) {
				// HANDOFF_SQL: the next seq under the row lock, waiting on whatever may be sounding or about to start.
				const [to, from, after] = [moved[1]!, body!.from as string, body!.after as number | undefined];
				if (typeof body!.local !== 'boolean' || (!this.solos && 'solo' in body!)) return new Response(null, { status: 400 });
				const holds = body!.solo === 'wait';
				if (body!.solo === 'cancel') {
					if (handoff?.seq !== after || handoff?.destination !== to || handoff.delivered) return Response.json({ code: 'conflict', message: 'replaced', retryable: false }, { status: 409 });
					expire();
					return Response.json({ seq: after });
				}
				const took = this.holder;
				if (body!.displaced && (!took || took === to || !away.has(took) && !alone(rows.get(took)) && (!live(took) || !rows.get(took)?.state?.track_id))) return new Response(null, { status: 404 });
				if (!live(to) || !(live(from) || (after !== undefined && alone(rows.get(from)))) || !rows.get(from)?.state?.track_id) return Response.json({ code: 'not_found', message: 'Not found', retryable: false }, { status: 404 });
				if (after !== undefined && (handoff?.seq !== after || handoff.delivered)) return Response.json({ code: 'conflict', message: 'replaced', retryable: false }, { status: 409 });
				const prev = handoff;
				const shared = this.streams > 1;
				const sounding = shared ? yields(this.streams, to, to === from ? undefined : from) : [...[...rows.keys()].filter((other) => !paused(rows.get(other)) || startHeld(other) || (to === from && after === undefined && other === this.holder && live(other))),
					...(holds ? away.keys() : [])];
				// A device whose row is gone is waited for only by the player that sent it the music.
				const known = (device: string) => rows.has(device) || device === body!.follow;
				const carried = prev && !shared ? prev.waits.filter((wait) => prev.delivered ? holds || !away.has(wait) : (known(wait) && !answered(wait, prev.seq))) : [];
				let source = from;
				if (!shared && prev?.delivered && !body!.local && (prev.source === from || body!.follow === prev.destination) && prev.destination !== to && paused(rows.get(from)) &&
					((rows.get(prev.destination)?.takenSeq === prev.seq && rows.get(prev.destination)?.state?.track_id) || (body!.follow === prev.destination &&
					prev.waits.includes(prev.destination) && (prev.source === prev.destination || !rows.has(prev.destination))))) {
					source = prev.destination;
				} else if (prev && !prev.delivered && after === undefined && to === from && prev.destination === to && prev.waits.includes(prev.source) && known(prev.source)) {
					source = prev.source;
				}
				const waits = [...new Set([...[source, ...sounding].filter((wait) => wait !== to), ...carried])].sort();
				handoff = { seq: (prev?.seq ?? 0) + 1, destination: to, source, waits, delivered: false, at: Date.now(), holds, streams: this.streams };
				if (shared) handoff.concerns = [...waits, to, source, ...(prev && !prev.delivered ? [prev.destination] : [])];
				for (const wait of waits) if (wait !== to) inbox.set(wait, [...(inbox.get(wait) ?? []), { kind: 'pause', id: ++id, at: Date.now() }]);
				return Response.json({ seq: handoff.seq });
			}
			const command = /^\/v1\/me\/devices\/([^/]+)\/commands$/.exec(path);
			if (command && !live(command[1]!)) return Response.json({ code: 'not_found', message: 'Not found', retryable: false }, { status: 404 });
			if (command) {
				inbox.set(command[1]!, [...(inbox.get(command[1]!) ?? []), { ...(body as DeviceCommand), id: ++id, at: Date.now() }]);
				return Response.json({ ok: true }, { status: 202 });
			}
			const track = /^\/v1\/tracks\/(.+)$/.exec(path);
			const n = track && Number(track[1]!.slice(-12));
			if (n) return Response.json({ mbid: mbid(n), track_id: edition(n), title: `Song ${n}`, artist: 'Fixture Band', available: true, duration_ms: 200_000 });
			return new Response(null, { status: 404 });
		}
	};
}

function devices(queues = true, skip?: (track: Track) => boolean) {
	vi.useFakeTimers();
	vi.stubGlobal('document', Object.assign(new EventTarget(), { visibilityState: 'visible', baseURI: 'https://nntune.test/', location: { origin: 'https://nntune.test' } }));
	vi.stubGlobal('window', new EventTarget());
	onTestFinished(() => { vi.useRealTimers(); vi.unstubAllGlobals(); });
	const server = store(queues);
	const join = () => {
		const fixture = setup(60, true, skip);
		// Each page gets a window of its own.
		const window = new EventTarget();
		vi.stubGlobal('window', window);
		const attach = fixture.media.attach;
		fixture.media.attach = (audio) => {
			const play = audio.play.bind(audio);
			audio.play = async () => { await play(); audio.dispatchEvent(new Event('play')); audio.dispatchEvent(new Event('playing')); };
			audio.pause = () => { if (audio.paused) return; Object.assign(audio, { paused: true }); audio.dispatchEvent(new Event('pause')); };
			return attach(audio);
		};
		// What a device says over the start route does not arrive from out of reach either.
		const route = fixture.fetchFn.getMockImplementation()!;
		fixture.fetchFn.mockImplementation(async (path, init) => {
			if (server.offline.has(fixture.player.device!.id) && JSON.parse(String(init?.body)).device) throw new TypeError('Failed to fetch');
			return route(path, init);
		});
		const connect = createDeviceConnect(fixture.player, ({ owner, binding }) => {
			const fetchFn: typeof fetch = async (input, init) => {
				if (server.beforeRead && String(input).startsWith('/v1/tracks/')) await server.beforeRead(String(input));
				if (server.readMs && String(input).startsWith('/v1/tracks/')) await new Promise((done) => setTimeout(done, server.readMs));
				if (server.latencyMs) await new Promise((done) => setTimeout(done, server.latencyMs));
				if (server.commandMs && /\/(commands|handoff)$/.test(String(input))) await new Promise((done) => setTimeout(done, server.commandMs));
				const slow = server.slow.get(fixture.player.device!.id);
				if (slow && String(input).endsWith('/handoff')) await new Promise((done) => setTimeout(done, slow));
				const syncIn = String(input) === '/v1/me/devices/sync' && server.syncInMs?.();
				if (syncIn) await new Promise((done) => setTimeout(done, syncIn));
				const answer = server.handle(fixture.player.device!.id, String(input), init?.body ? JSON.parse(String(init.body)) : undefined, init?.method);
				if (server.latencyMs) await new Promise((done) => setTimeout(done, server.latencyMs));
				if (server.replyMs && String(input).endsWith('/handoff')) await new Promise((done) => setTimeout(done, server.replyMs));
				return answer;
			};
			const client = new ApiClient({ baseUrl: '', fetchFn, session: { owner, binding } });
			return { ...createDevicesApi(client), get: client.get.bind(client) };
		});
		let stop = connect.start(fixture.player.device!);
		onTestFinished(() => stop());
		const reload = () => { window.dispatchEvent(new Event('pagehide')); stop(); stop = connect.start(fixture.player.device!); };
		const playing = () => fixture.media.audio?.paused === false;
		const ids = () => fixture.queue.snapshot.tracks.slice(fixture.queue.snapshot.currentIndex).map(({ id }) => id);
		return { ...fixture, connect, playing, ids, window, reload, id: fixture.player.device!.id };
	};
	const computer = join(), phone = join();
	const tick = (ms: number) => vi.advanceTimersByTimeAsync(ms);
	const peer = (from: typeof computer, to: typeof computer) => from.connect.others.find(({ device_id }) => device_id === to.id)!;
	const move = async (from: typeof computer, to: typeof computer) => {
		await tick(2_000);
		const done = from.connect.transferTo(peer(from, to));
		await tick(6_000);
		await done;
	};
	return { server, computer, phone, tick, peer, move, join };
}

async function playing(device: ReturnType<typeof devices>['computer'], index: number, seconds: number, tracks = QUEUE) {
	device.queue.adoptCatalogueTracks(tracks.map(({ id }) => id));
	device.player.replaceQueue({ tracks, currentIndex: index });
	// It plays from the start: a pick would wait for its turn first.
	await device.media.playCurrent(() => undefined);
	device.media.audio!.currentTime = seconds;
}

for (const { failure, reverse, third } of [
	{ failure: 'offline' }, { failure: 'missing', reverse: true }, { failure: 'unavailable' }, { failure: 'wrong recording', third: true }
]) {
	test(`the selected edition keeps its place through a failed read and retry (${failure})`, async () => {
		const { server, computer, phone, tick, peer, join } = devices();
		const [from, to] = reverse ? [phone, computer] : [computer, phone];
		const retryOn = third ? join() : to;
		const a = entry(5), b = entry(5, 'b');
		const tracks = [b, a, a, ...QUEUE];
		to.queue.adoptCatalogueTracks([a.id]);
		to.player.replaceQueue({ tracks: [a], currentIndex: 0 });
		from.queue.adoptCatalogueTracks(tracks.map(({ id }) => id));
		from.player.replaceQueue({ tracks, currentIndex: 0 });
		await from.media.playCurrent(() => undefined);
		from.media.audio!.currentTime = 27;
		await tick(2_000);
		const handle = server.handle.bind(server);
		server.handle = (device, path, ...rest) => {
			if (device !== to.id || path !== '/v1/tracks/' + mbid(5)) return handle(device, path, ...rest);
			if (failure === 'offline') throw new TypeError('Failed to fetch');
			if (failure === 'missing') return new Response(null, { status: 404 });
			if (failure === 'wrong recording') return Response.json({ mbid: mbid(6), title: 'Song 6', available: true });
			return Response.json({ mbid: mbid(5), title: 'Song 5', available: false });
		};
		const first = from.connect.transferTo(peer(from, to));
		await tick(40_000);
		await first;
		expect(to.requests()).toEqual([]);
		expect(to.ids()).toEqual([a.id]);
		expect([from.playing(), to.playing()]).toEqual([true, false]);
		expect(approvals(from)).toBe(1);
		expect(from.ids()).toEqual(tracks.map(({ id }) => id));
		expect(from.media.audio?.currentTime).toBe(27);
		expect(from.player.queueAnnouncement.text).toBe('Could not move playback. Playing here.');

		server.handle = handle;
		const retry = from.connect.transferTo(peer(from, retryOn));
		await tick(40_000);
		await retry;
		expect(retryOn.requests().map(({ track_id }) => track_id)).toEqual([b.id]);
		expect(retryOn.ids()).toEqual(tracks.map(({ id }) => id));
		expect(retryOn.media.audio?.currentTime).toBe(27);
		expect([from.playing(), retryOn.playing()]).toEqual([false, true]);
		if (third) expect(to.requests()).toEqual([]);
	});
}

test('Play here can retry the selected edition after a failed read without resuming the old queue', async () => {
	const { server, computer, phone, tick } = devices();
	await playing(phone, 22, 27);
	await tick(2_000);
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...rest) => {
		if (device === computer.id && path === '/v1/tracks/' + mbid(5)) throw new TypeError('Failed to fetch');
		return handle(device, path, ...rest);
	};
	const pull = async () => {
		const done = computer.connect.playHereFromRemote();
		await tick(6_000);
		await done;
	};
	await pull();
	expect(computer.requests()).toEqual([]);
	expect([phone.playing(), phone.media.audio?.currentTime, computer.playing()]).toEqual([true, 27, false]);
	expect(computer.player.queueAnnouncement.text).toBe('Could not start playback.');
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	server.handle = handle;
	await pull();
	expect(computer.requests().map(({ track_id }) => track_id)).toEqual([edition(5, 'b')]);
	expect(computer.ids()).toEqual(phone.ids());
	expect(computer.media.audio?.currentTime).toBe(27);
	expect([phone.playing(), computer.playing()]).toEqual([false, true]);
});

test('a pending grant for the selected edition cannot confirm a move before a refusal', async () => {
	const { computer, phone, tick, peer } = devices();
	await playing(computer, 22, 27);
	await tick(2_000);
	const grant = phone.delayGrant();
	const done = computer.connect.transferTo(peer(computer, phone));
	await tick(4_000);
	await grant.started;
	expect(phone.requests().at(-1)?.track_id).toBe(edition(5, 'b'));
	expect(computer.connect.moving).toBe(true);
	grant.reply(new Response(null, { status: 403 }));
	await tick(35_000);
	await done;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.media.audio?.currentTime).toBe(27);
	expect(computer.player.queueAnnouncement.text).toBe('Could not move playback. Playing here.');
});

test('a long queue with one recording in two editions moves to the phone whole, in order, at the same place', async () => {
	const { computer, phone, tick, move } = devices();
	await playing(computer, 1, 95);
	await move(computer, phone);
	expect(phone.playing()).toBe(true);
	expect(computer.playing()).toBe(false);
	expect(phone.ids()).toEqual(QUEUE.slice(1).map(({ id }) => id));
	expect(phone.media.audio!.currentTime).toBeGreaterThanOrEqual(95);
	expect(phone.media.audio!.currentTime).toBeLessThan(105);
	expect(phone.queue.snapshot.tracks.at(-1)!.id).toBe(edition(25));
	for (let i = 0; i < 21; i++) { phone.media.nextFromQueue(); await tick(500); }
	expect(currentTrack(phone.queue.snapshot)?.id).toBe(edition(5, 'b'));
	expect(phone.playing()).toBe(true);
	expect(phone.requests().at(-1)).toMatchObject({ track_id: edition(5, 'b') });
});

test.each([2, 5])('interrupted upcoming read %i keeps its slot, outstanding reads and the last repeat', async (interrupted) => {
	const { server, computer, phone, move, tick } = devices();
	await playing(computer, 0, 27);
	computer.player.replaceQueue({ tracks: [...QUEUE, entry(6)], currentIndex: 0 });
	let attempts = 0, outstanding = 0, atFailure = 0;
	server.beforeRead = async (path) => {
		if (interrupted === 5 && path.endsWith(mbid(9))) await new Promise((done) => setTimeout(done, 10_000));
		if (path.endsWith(mbid(interrupted)) && ++attempts === 1) {
			await new Promise((done) => setTimeout(done, 100));
			atFailure = outstanding;
			throw new TypeError('Failed to fetch');
		}
		const neighbours = interrupted === 2 ? [3, 4] : [6, 7, 8];
		if (neighbours.some((n) => path.endsWith(mbid(n)))) {
			outstanding++;
			await new Promise((done) => setTimeout(done, 500));
			outstanding--;
		}
	};
	await move(computer, phone);
	expect(atFailure).toBe(interrupted === 2 ? 2 : 3);
	if (interrupted === 5) {
		expect(phone.ids()).toEqual(computer.ids().slice(0, 8));
		await tick(12_000);
	}
	expect(phone.ids()).toEqual(computer.ids());
	expect(attempts).toBe(2);
	expect(phone.requests().map((request) => request.track_id)).toEqual([edition(1)]);
	expect(phone.media.audio!.currentTime).toBe(27);
});

test('removing the transferred current entry preserves the outstanding tail', async () => {
	const { server, computer, phone, move, tick } = devices();
	await playing(computer, 0, 27);
	server.beforeRead = async (path) => {
		if (path.endsWith(mbid(5))) await new Promise((done) => setTimeout(done, 20_000));
	};
	await move(computer, phone);
	expect(phone.ids()).toHaveLength(4);
	expect(phone.player.removeQueuedTrack(0)).toBe(true);
	await tick(30_000);
	expect(phone.ids()).toEqual(computer.ids().slice(1));
});

test('a replaced move cannot append its outstanding tail to a new queue with the same selection', async () => {
	const { server, computer, phone, move, tick } = devices();
	await playing(computer, 0, 27);
	server.beforeRead = async (path) => {
		if (path.endsWith(mbid(5))) await new Promise((done) => setTimeout(done, 20_000));
	};
	await move(computer, phone);
	await move(phone, computer);
	computer.player.replaceQueue({ tracks: [QUEUE[0]!, QUEUE[2]!], currentIndex: 0 });
	await move(computer, phone);
	await tick(20_000);
	expect(phone.ids()).toEqual([edition(1), edition(3)]);
});

test('the next song starts when a resumed transfer ends before play() settles', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(phone, 0, 27);
	await move(phone, computer);
	const audio = computer.media.audio!;
	computer.media.pauseCurrent();
	const settled = Promise.withResolvers<void>();
	audio.play = async () => {
		Object.assign(audio, { paused: false });
		audio.dispatchEvent(new Event('play'));
		audio.dispatchEvent(new Event('waiting'));
		await settled.promise;
	};
	const resumed = computer.media.playCurrent();
	await tick(850);
	Object.assign(audio, { currentTime: audio.duration, ended: true, paused: true });
	for (const type of ['seeking', 'seeked', 'pause', 'ended']) audio.dispatchEvent(new Event(type));
	settled.resolve();
	await resumed;
	await tick(20_000);
	expect(computer.requests().map((request) => request.track_id)).toEqual([edition(1), edition(1), edition(2)]);
	expect(computer.requests().at(-1).auto_advance).toBe(true);
	expect(computer.playing()).toBe(true);
	expect(phone.playing()).toBe(false);
});

for (const selected of ['first', 'second', 'unavailable'] as const) {
	test(`two discs on the same release keep their playable IDs and titles (${selected})`, async () => {
		const { server, computer, phone, tick, peer } = devices();
		const release = mbid(61);
		const copy = (disc: number) => ({ ...entry(5), id: mbid(50 + disc), title: `Disc ${disc}`,
			artworkUrl: `/v1/art/release/${release}/500` });
		const a = copy(1), b = copy(2);
		const tracks = selected === 'first' ? [a, b, a] : [b, a, b];
		const rows = [a, b].map((track, i) => ({ mbid: mbid(5), track_id: track.id, artist: track.artist,
			title: track.title, available: !i || selected !== 'unavailable', medium_no: i + 1, track_no: 1 }));
		const handle = server.handle.bind(server);
		server.handle = (device, path, ...args) => {
			if (path === `/v1/tracks/${mbid(5)}?release=${release}`) {
				return Response.json({ ...rows[0], release_mbid: release, available: false, track_id: null });
			}
			if (path === '/v1/tracks/' + mbid(5)) return Response.json({ ...rows[0], release_mbid: release });
			if (path === '/v1/release-groups/' + release) {
				return Response.json({ album: { mbid: mbid(60), release_mbid: release, title: 'Both discs' }, tracks: rows });
			}
			return handle(device, path, ...args);
		};
		computer.queue.adoptCatalogueTracks([a.id, b.id]);
		computer.player.replaceQueue({ tracks, currentIndex: 0 });
		await computer.media.playCurrent(() => undefined);
		computer.media.audio!.currentTime = 27;
		await tick(2_000);
		const done = computer.connect.transferTo(peer(computer, phone));
		await tick(40_000);
		await done;
		if (selected === 'unavailable') {
			expect(phone.requests()).toEqual([]);
			expect(computer.player.queueAnnouncement.text).toBe('Could not move playback. Playing here.');
			return;
		}
		expect(phone.ids()).toEqual(tracks.map((track) => track.id));
		expect(phone.queue.snapshot.tracks.map((track) => track.title)).toEqual(tracks.map((track) => track.title));
		expect(phone.requests().map((request) => request.track_id)).toEqual([tracks[0]!.id]);
		expect(phone.media.audio!.currentTime).toBe(27);
	});
}

test('a recording in two editions keeps the edition metadata with each playback ID', async () => {
	const { server, computer, phone, move, join } = devices();
	const observer = join();
	const copy = (n: number) => ({ ...entry(5), id: mbid(n), title: `Title ${n}`, album: `Album ${n}`,
		artworkUrl: `/v1/art/release/${mbid(n + 10)}/500` });
	const a = copy(51), b = copy(52);
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...args) => {
		if (!path.startsWith('/v1/tracks/' + mbid(5))) return handle(device, path, ...args);
		if (path.endsWith('release=' + mbid(63))) return new Response(null, { status: 404 });
		const [track, release] = path.endsWith('release=' + mbid(62)) ? [b, mbid(62)] : [a, mbid(61)];
		return Response.json({ mbid: mbid(5), track_id: track.id, artist: track.artist, title: track.title, available: true,
			release: track.album, release_mbid: release, art_url: `/v1/releases/${release}/art` });
	};
	computer.queue.adoptCatalogueTracks([a.id, b.id]);
	const staleCover = { ...a, artworkUrl: `/v1/art/release/${mbid(63)}/500` };
	computer.player.replaceQueue({ tracks: [b, staleCover, b], currentIndex: 0 });
	await computer.media.playCurrent(() => undefined);
	await move(computer, phone);
	expect(phone.queue.snapshot.tracks).toMatchObject([b, a, b]);
	const selected = mbid(5) + '_' + b.id;
	expect((await computer.connect.track(selected))?.title).toBe(b.title);
	expect(await observer.connect.track(selected)).toBeNull();
});

test('Play here while the phone is still reading the rest of a queue it just took gets the whole queue', async () => {
	const { server, computer, phone, tick, peer } = devices();
	await playing(computer, 1, 40);
	server.readMs = 3_000;
	await tick(2_000);
	const done = computer.connect.transferTo(peer(computer, phone));
	await tick(8_000);
	await done;
	expect(phone.playing()).toBe(true);
	expect(phone.ids().length).toBeLessThan(QUEUE.length - 1);
	await tick(2_000);
	const back = computer.connect.playHereFromRemote();
	await tick(3_000);
	await back;
	expect(computer.playing()).toBe(true);
	expect(computer.ids()).toEqual(QUEUE.slice(1).map(({ id }) => id));
});

test('after a reorder, the phone hands its new order back to the computer from its own picker', async () => {
	const { computer, phone, move } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const reordered = phone.ids();
	phone.media.audio!.currentTime = 70;
	await move(phone, computer);
	expect(computer.playing()).toBe(true);
	expect(phone.playing()).toBe(false);
	expect(computer.ids()).toEqual(reordered);
	expect(computer.media.audio!.currentTime).toBeGreaterThanOrEqual(70);
});

test('a computer that loses its connection right after handing over does not start a second stream, and the phone waits to hear it has stopped', async () => {
	const { server, computer, phone, tick, peer } = devices();
	await playing(computer, 0, 10);
	await tick(2_000);
	const done = computer.connect.transferTo(peer(computer, phone));
	await tick(1);
	server.offline.add(computer.id);
	await tick(25_000);
	expect([computer.playing(), phone.playing()]).toEqual([false, false]);
	server.offline.delete(computer.id);
	await tick(20_000);
	await done;
	expect([computer.playing(), phone.playing()]).toEqual([false, true]);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
});

test('a phone that closes before it starts hands playback back to the computer', async () => {
	const { server, computer, phone, tick, peer } = devices();
	await playing(computer, 0, 10);
	await tick(2_000);
	server.offline.add(phone.id);
	server.forget(phone.id);
	const done = computer.connect.transferTo(peer(computer, phone));
	await tick(21_000);
	await done;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
});

test('an exact repeat of an edition after track 20 survives the move', async () => {
	const { computer, phone, move } = devices();
	QUEUE.push(entry(5));
	try {
		await playing(computer, 0, 10);
		await move(computer, phone);
		expect(phone.ids()).toEqual(QUEUE.map(({ id }) => id));
	} finally { QUEUE.pop(); }
});

test('a reorder keeps the place when the current edition is queued twice', () => {
	const twice = { tracks: [entry(1), entry(5), entry(2), entry(5)], currentIndex: 3 };
	expect(moveTrack(twice, 0, 2).currentIndex).toBe(3);
	expect(moveTrack(twice, 3, 0).currentIndex).toBe(0);
	expect(moveTrack(twice, 2, 3).currentIndex).toBe(2);
});

test('Play here on the computer takes the order the phone reordered to', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const reordered = phone.ids();
	await tick(2_000);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(reordered);
});

test('a queue of 101 moves whole', async () => {
	const { computer, phone, move } = devices();
	const old = QUEUE.length;
	while (QUEUE.length < 101) QUEUE.push(entry(QUEUE.length));
	try {
		await playing(computer, 0, 10);
		await move(computer, phone);
		expect(phone.ids()).toEqual(QUEUE.map(({ id }) => id));
	} finally { QUEUE.splice(old); }
});

test('Play here on a fresh tab takes the phone\'s whole queue at the same place', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.media.audio!.currentTime = 70;
	computer.player.replaceQueue({ tracks: [], currentIndex: -1 });
	await tick(2_000);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(QUEUE.map(({ id }) => id));
	expect(computer.media.audio!.currentTime).toBeGreaterThanOrEqual(70);
});

test('against an API that stores no queues, Play here still brings playback back from this device\'s own copy', async () => {
	const { computer, phone, move, tick } = devices(false);
	await playing(computer, 0, 10);
	await move(computer, phone);
	await tick(2_000);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(QUEUE.map(({ id }) => id));
});

test('a device syncing again too soon is paced quietly, never shown the plan limit', async () => {
	const shown: PaywallModel[] = [];
	onTestFinished(onPaywall((model) => { shown.push(model); }));
	const owner = { generation: 'test', signal: new AbortController().signal, isCurrent: () => true, run: async <T,>(work: () => T) => work() };
	const fetchFn: typeof fetch = async () => Response.json({ code: 'rate_limited', message: 'too many requests', retryable: true }, { status: 429 });
	const api = createDevicesApi(new ApiClient({ baseUrl: 'https://nntune.test', fetchFn, session: { owner, binding: `${'b'.repeat(42)}A` } }));
	const error = await api.syncDevices({ device_id: 'd-phone', label: 'Safari on iPhone', kind: 'phone' }).catch((cause: unknown) => cause);
	expect(error).toMatchObject({ status: 429, paywall: null });
	expect(shown).toEqual([]);
});

test('Play here at 0ms takes the order the phone reordered to', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const reordered = phone.ids();
	await tick(0);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(reordered);
});
test('Play here at 100ms takes the order the phone reordered to', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const reordered = phone.ids();
	await tick(100);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(reordered);
});
test('Play here at 250ms takes the order the phone reordered to', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const reordered = phone.ids();
	await tick(250);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(reordered);
});
test('Play here at 399ms takes the order the phone reordered to', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const reordered = phone.ids();
	await tick(399);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(reordered);
});
test('Play here at 401ms takes the order the phone reordered to', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const reordered = phone.ids();
	await tick(401);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(reordered);
});
test('Play here at 800ms takes the order the phone reordered to', async () => {
	const { computer, phone, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const reordered = phone.ids();
	await tick(800);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	const pull = computer.connect.playHereFromRemote();
	await tick(6_000);
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(reordered);
});

test('Play here while pause cannot reach the playing phone never starts a second stream', async () => {
    const {computer, phone, move, tick, server} = devices();
    await playing(computer, 0, 10);
    await move(computer, phone);
    server.offline.add(phone.id);
    const pull = computer.connect.playHereFromRemote();
    await tick(1000);
    expect([computer.playing(), phone.playing()]).not.toEqual([true, true]);
    server.offline.delete(phone.id);
    await tick(6000);
    await pull;
});

// Slow and throttled syncs, a pull at any moment after a reorder, a phone that drops off and comes back late: the computer
// starts only once the phone has stopped, with the phone's newest order and place.
for (const { latency, after, offline } of [
	{ latency: 0, after: 0, offline: 0 }, { latency: 40, after: 120, offline: 0 }, { latency: 300, after: 0, offline: 0 },
	{ latency: 700, after: 260, offline: 0 }, { latency: 60, after: 0, offline: 2_500 }, { latency: 250, after: 30, offline: 15_000 }
]) {
	test(`Play here ${after} ms after a reorder, syncs taking ${latency} ms each way, phone off for ${offline} ms: one player, newest order`, async () => {
		const { server, computer, phone, tick, peer } = devices();
		server.throttle = true;
		server.latencyMs = latency;
		await playing(computer, 0, 10);
		const until = async (done: () => boolean) => { for (let i = 0; i < 400 && !done(); i++) await tick(50); expect(done()).toBe(true); };
		await until(() => !!peer(computer, phone));
		void computer.connect.transferTo(peer(computer, phone));
		await until(() => phone.playing() && phone.ids().length === QUEUE.length && !computer.connect.moving);
		phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
		phone.player.moveQueuedTrack(3, 2);
		const reordered = phone.ids();
		await tick(after);
		if (offline) server.offline.add(phone.id);
		const pull = computer.connect.playHereFromRemote();
		for (let at = 0; at < offline + 10_000; at += 50) {
			if (at >= offline) server.offline.delete(phone.id);
			await tick(50);
			expect(computer.playing() && phone.playing()).toBe(false);
		}
		await pull;
		expect([computer.playing(), phone.playing()]).toEqual([true, false]);
		expect(computer.ids()).toEqual(reordered);
		expect(Math.abs(computer.media.audio!.currentTime - phone.media.audio!.currentTime)).toBeLessThan(1);
	});
}

test('a phone that hears the pause late keeps playing until then, and Play here waits for it', async () => {
	const { server, computer, phone, tick, move } = devices();
	server.throttle = true;
	await playing(computer, 0, 10);
	await move(computer, phone);
	server.offline.add(phone.id);
	const pull = computer.connect.playHereFromRemote();
	for (let at = 0; at < 35_000; at += 100) { await tick(100); expect([computer.playing(), phone.playing()]).toEqual([false, true]); }
	server.offline.delete(phone.id);
	for (let at = 0; at < 10_000; at += 100) { await tick(100); expect(computer.playing() && phone.playing()).toBe(false); }
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
});
for (const when of ['before', 'after']) test('offline phone disappears '+when+' pause command', async () => {
 const { server, computer, phone, tick, move } = devices();
 await playing(computer, 0, 10);
 await move(computer, phone);
 server.offline.add(phone.id);
 if (when === 'before') server.forget(phone.id);
 void computer.connect.playHereFromRemote();
 if (when === 'after') {await tick(100); server.forget(phone.id);}
 for (let at=0; at<5000; at+=100) {
   await tick(100);
   expect([phone.playing(),computer.playing()]).not.toEqual([true,true]);
 }
});

// A device off the list may still be playing (out of signal, from its buffer); one back within the 30 s command hold
// still hears what was sent. Both directions, against the store's real liveness and hold.
test('a phone that drops off the list and comes back within the hold hears the pause, and the computer takes its whole queue', async () => {
	const { server, computer, phone, tick, move } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
	const order = phone.ids();
	await tick(2_500);
	server.offline.add(phone.id);
	const pull = computer.connect.playHereFromRemote();
	await tick(100);
	server.forget(phone.id);
	for (let at = 0; at < 20_000; at += 100) { await tick(100); expect([computer.playing(), phone.playing()]).toEqual([false, true]); }
	server.offline.delete(phone.id);
	for (let at = 0; at < 10_000; at += 100) { await tick(100); expect(computer.playing() && phone.playing()).toBe(false); }
	await pull;
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
	expect(computer.ids()).toEqual(order);
});

test('a phone silent for 45 s drops off; it has stopped by itself, Play here starts nothing, and it goes on when it is back', async () => {
	const { server, computer, phone, tick, move } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	server.offline.add(phone.id);
	await tick(44_000);
	expect(computer.connect.remote?.device_id).toBe(phone.id);
	const announce = vi.spyOn(computer.player, 'announceQueue');
	const pull = computer.connect.playHereFromRemote();
	for (let at = 0; at < 40_000; at += 100) { await tick(100); expect([computer.playing(), phone.playing()]).toEqual([false, false]); }
	await pull;
	expect(announce).toHaveBeenCalledWith(expect.stringMatching(/^Could not reach /), true);
	server.offline.delete(phone.id);
	await tick(6_000);
	for (let at = 0; at < 10_000; at += 100) { await tick(100); expect([computer.playing(), phone.playing()]).toEqual([false, true]); }
	expect(phone.ids()).toHaveLength(QUEUE.length);
});

test('a phone that takes the move and goes out of reach before saying so is not doubled by the computer', async () => {
	const { server, computer, phone, tick, peer } = devices();
	await playing(computer, 0, 10);
	await tick(2_000);
	const announce = vi.spyOn(computer.player, 'announceQueue');
	const done = computer.connect.transferTo(peer(computer, phone));
	for (let i = 0; i < 400 && !phone.playing(); i++) await tick(5);
	server.offline.add(phone.id);
	for (let at = 0; at < 60_000; at += 100) { await tick(100); expect(computer.playing()).toBe(false); if (at < 40_000) expect(phone.playing()).toBe(true); }
	await done;
	expect(announce).toHaveBeenCalledWith(expect.stringMatching(/^Could not confirm playback on /), true);
	expect(phone.ids()).toHaveLength(QUEUE.length);
});

test('a phone that never takes the move gives playback back once the transfer has lapsed, and does not start later', async () => {
	const { server, computer, phone, tick, peer } = devices();
	await playing(computer, 0, 10);
	await tick(2_000);
	server.offline.add(phone.id);
	const announce = vi.spyOn(computer.player, 'announceQueue');
	const done = computer.connect.transferTo(peer(computer, phone));
	for (let at = 0; at < 30_000; at += 100) { await tick(100); expect(phone.playing()).toBe(false); }
	await tick(3_000);
	await done;
	expect(computer.playing()).toBe(true);
	expect(announce).toHaveBeenCalledWith('Could not move playback. Playing here.', true);
	server.offline.delete(phone.id);
	for (let at = 0; at < 10_000; at += 100) { await tick(100); expect([computer.playing(), phone.playing()]).toEqual([true, false]); }
});

// The member pulls playback from the phone to the computer, then at once to a fresh tab, whose list may still show the
// phone playing. At no moment may two of the three play, and the fresh tab ends with the phone's newest order and place.
for (const { latency, gap } of [
	{ latency: 0, gap: 0 }, { latency: 0, gap: 300 }, { latency: 40, gap: 1_000 }, { latency: 300, gap: 0 },
	{ latency: 300, gap: 2_500 }, { latency: 700, gap: 500 }
]) {
	test(`a second Play here on a fresh tab ${gap} ms after the first, syncs taking ${latency} ms each way: one player`, async () => {
		const { server, computer, phone, tick, peer, join } = devices();
		const fresh = join();
		server.throttle = true;
		server.latencyMs = latency;
		await playing(computer, 0, 10);
		const all = [computer, phone, fresh];
		// What each list names as playing elsewhere and what actually plays, on every change: a stale name is not overlap.
		const name = (id?: string) => id === computer.id ? 'computer' : id === phone.id ? 'phone' : id === fresh.id ? 'fresh' : 'none';
		const log: string[] = [];
		const step = async () => {
			await tick(50);
			const now = `playing ${all.map((d) => +d.playing()).join('')}, fresh names ${name(fresh.connect.remote?.device_id)}, computer names ${name(computer.connect.remote?.device_id)}`;
			if (!log.at(-1)?.endsWith(now)) log.push(`${Date.now() % 100_000} ms ${now}`);
			expect(all.filter((d) => d.playing()).length, log.join('\n')).toBeLessThanOrEqual(1);
		};
		const until = async (done: () => boolean) => { for (let i = 0; i < 800 && !done(); i++) await step(); expect(done()).toBe(true); };
		await until(() => !!peer(computer, phone));
		void computer.connect.transferTo(peer(computer, phone));
		await until(() => phone.playing() && phone.ids().length === QUEUE.length && !computer.connect.moving);
		phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
		const reordered = phone.ids();
		await until(() => fresh.connect.remote?.device_id === phone.id && computer.connect.remote?.device_id === phone.id);
		const first = computer.connect.playHereFromRemote();
		await until(() => computer.playing());
		for (let at = 0; at < gap; at += 50) await step();
		// As the member does: Play here once the fresh tab shows playback elsewhere, whichever device its list names.
		await until(() => !!fresh.connect.remote);
		log.push(`fresh pressed Play here naming ${name(fresh.connect.remote!.device_id)}`);
		// Once the phone has paused and before the computer reports playing, the fresh tab offers no Play here at all.
		const offered = !!fresh.connect.remote;
		const second = fresh.connect.playHereFromRemote();
		for (let at = 0; at < 40_000; at += 50) await step();
		await first;
		await second;
		expect(all.map((d) => d.playing()), log.join('\n')).toEqual([false, false, true]);
		expect(fresh.ids()).toEqual(reordered);
		expect(Math.abs(fresh.media.audio!.currentTime - computer.media.audio!.currentTime)).toBeLessThan(1);
	});
}

// Media elements as a browser runs them: paused clears at play(), sound starts at 'playing', a pause before that rejects
// play(), a track that reaches its end is paused and ended, and plays again from 0. Sounding is what the member hears.
function audible(d: ReturnType<ReturnType<typeof devices>['join']>, delay: { grantMs: number }, events: [number, string, 'start' | 'stop'][] = []) {
	const all: (HTMLAudioElement & { sounding?: boolean })[] = [];
	const heard = (element: HTMLAudioElement & { sounding?: boolean }, sounding: boolean) => {
		if (!!element.sounding === sounding) return;
		element.sounding = sounding;
		events.push([Date.now(), d.id, sounding ? 'start' : 'stop']);
	};
	const attach = d.media.attach;
	d.media.attach = (audio) => {
		const element = audio as HTMLAudioElement & { sounding?: boolean };
		all.push(element);
		Object.assign(element, { buffered: { length: 1, start: () => 0, end: () => 120 } });
		let started: object | undefined;
		const play = () => {
			Object.assign(element, { paused: false, ended: false, ...(element.ended && { currentTime: 0 }) });
			element.dispatchEvent(new Event('play'));
			const me = started = {};
			return new Promise<void>((resolve, reject) => {
				void Promise.resolve().then(() => {
					if (started !== me) return reject(new DOMException('interrupted', 'AbortError'));
					heard(element, true);
					element.dispatchEvent(new Event('playing'));
					resolve();
				});
			});
		};
		const pause = () => {
			if (element.paused) return;
			started = undefined;
			heard(element, false);
			Object.assign(element, { paused: true });
			element.dispatchEvent(new Event('pause'));
		};
		// After the join's own element wrapper, so every play and pause goes through this model.
		const attached = attach(element);
		Object.assign(element, { play, pause });
		return attached;
	};
	const grant = d.fetchFn.getMockImplementation()!;
	d.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays' && delay.grantMs && !JSON.parse(String(init?.body)).check) await new Promise((done) => setTimeout(done, delay.grantMs));
		return grant(path, init);
	});
	return {
		sounding: () => all.some((a) => a.sounding && !a.paused && !a.ended),
		run(ms: number) {
			for (const a of all.filter((a) => a.sounding && !a.paused && !a.ended)) {
				a.currentTime = Math.min(120, a.currentTime + ms / 1000);
				a.dispatchEvent(new Event('timeupdate'));
				if (a.currentTime < 120) continue;
				heard(a, false);
				Object.assign(a, { paused: true, ended: true });
				a.dispatchEvent(new Event('pause'));
				a.dispatchEvent(new Event('ended'));
			}
		}
	};
}

// The phone moves to its next track on its own while the pause is on its way: either the next track waits for the old
// one's last seconds (gapless), or the old one has ended and the next one's grant is not back yet. Its sync in that gap
// must not read as having stopped, or the computer starts while the phone plays on.
for (const { gapless, endsMs, grantMs } of [{ gapless: true, endsMs: 1_700, grantMs: 0 }, { gapless: false, endsMs: 0, grantMs: 600 }]) {
	test(`Play here as the phone ${gapless ? 'runs into its next track' : 'waits for its next track'}, with the pause slow to arrive: one player`, async () => {
		const { server, computer, phone, tick, peer } = devices();
		const delay = { grantMs: 0 };
		const sound = [computer, phone].map((d) => audible(d, delay));
		(globalThis as { __nntuneEarlyTransition?: boolean }).__nntuneEarlyTransition = gapless;
		onTestFinished(() => { delete (globalThis as { __nntuneEarlyTransition?: boolean }).__nntuneEarlyTransition; });
		let both = 0;
		const step = async () => {
			for (const s of sound) s.run(50);
			await tick(50);
			if (sound.every((s) => s.sounding())) both++;
		};
		const until = async (done: () => boolean) => { for (let i = 0; i < 800 && !done(); i++) await step(); expect(done()).toBe(true); };
		await playing(computer, 0, 10);
		await until(() => !!peer(computer, phone));
		void computer.connect.transferTo(peer(computer, phone));
		await until(() => phone.playing() && !computer.connect.moving && computer.connect.remote?.device_id === phone.id);
		for (let at = 0; at < 1_600; at += 50) await step();
		phone.media.audio!.currentTime = 120 - Math.max(0.05, endsMs / 1000);
		delay.grantMs = grantMs;
		server.commandMs = 600;
		const pull = computer.connect.playHereFromRemote();
		for (let at = 0; at < 40_000; at += 50) await step();
		await pull;
		expect([both, sound.map((s) => s.sounding())]).toEqual([0, [true, false]]);
	});
}

// Two of a member's devices each press Play here moments apart while the phone plays: the API takes the later request as
// the newest move, so whatever the timing of grants and replies, no two devices ever sound at once, and the later one ends
// up playing the phone's newest order from the phone's place.
for (const grantMs of [0, 700, 1_400]) for (const gap of [0, 15, 400, 1_000, 2_500]) for (const latency of [0, 40]) {
	test(`Play here on two devices ${gap} ms apart, grants taking ${grantMs} ms, syncs ${latency} ms each way: one player, the newest one pressed`, async () => {
		const { server, computer, phone, tick, peer, join } = devices();
		server.latencyMs = latency;
		const fresh = join();
		const all = [computer, phone, fresh];
		const delay = { grantMs: 0 };
		const events: [number, string, 'start' | 'stop'][] = [];
		const sound = all.map((d) => audible(d, delay, events));
		server.throttle = true;
		let both = 0;
		const step = async (ms = 50) => {
			for (const s of sound) s.run(ms);
			await tick(ms);
			if (sound.filter((s) => s.sounding()).length > 1) both++;
		};
		const until = async (done: () => boolean) => { for (let i = 0; i < 800 && !done(); i++) await step(); expect(done()).toBe(true); };
		await playing(computer, 0, 10);
		await until(() => !!peer(computer, phone));
		void computer.connect.transferTo(peer(computer, phone));
		await until(() => phone.playing() && phone.ids().length === QUEUE.length && !computer.connect.moving);
		phone.player.moveQueuedTrack(phone.queue.snapshot.tracks.length - 1, 1);
		const reordered = phone.ids();
		await until(() => fresh.connect.remote?.device_id === phone.id && computer.connect.remote?.device_id === phone.id);
		delay.grantMs = grantMs;
		const from = events.length;
		const before = new Set(all.filter((_, i) => sound[i]!.sounding()).map(({ id }) => id));
		const place = phone.media.audio!.currentTime;
		const first = computer.connect.playHereFromRemote();
		if (gap) await step(gap);
		// Once the phone has paused and before the computer reports playing, the fresh tab offers no Play here at all.
		const offered = !!fresh.connect.remote;
		const second = fresh.connect.playHereFromRemote();
		for (let at = 0; at < 40_000; at += 50) await step();
		await first;
		await second;
		// Every start and stop in order: a device starts only once every other device has stopped.
		const on = before;
		for (const [, id, kind] of events.slice(from)) {
			if (kind === 'start') expect([...on].filter((other) => other !== id), JSON.stringify(events.slice(from))).toEqual([]);
			if (kind === 'start') on.add(id); else on.delete(id);
		}
		const winner = offered ? fresh : computer;
		expect([both, sound.map((s) => s.sounding())]).toEqual([0, all.map((d) => d === winner)]);
		expect(winner.ids()).toEqual(reordered);
		expect(winner.media.audio!.currentTime).toBeGreaterThanOrEqual(place);
	});
}

// Three devices and the phone playing, with each start and stop recorded: `press` makes the moves, and at no moment may two
// devices sound or one start while another sounds.
async function race(press: (rig: ReturnType<typeof devices> & { fresh: ReturnType<ReturnType<typeof devices>['join']>; delay: { grantMs: number } }) => Promise<unknown>) {
	const rig = devices();
	const { server, computer, phone, tick, peer, join } = rig;
	const fresh = join();
	const all = [computer, phone, fresh];
	const delay = { grantMs: 0 };
	const events: [number, string, 'start' | 'stop'][] = [];
	const sound = all.map((d) => audible(d, delay, events));
	server.throttle = true;
	let both = 0;
	const step = async (ms = 50) => {
		for (const s of sound) s.run(ms);
		await tick(ms);
		if (sound.filter((s) => s.sounding()).length > 1) both++;
	};
	const until = async (done: () => boolean) => { for (let i = 0; i < 800 && !done(); i++) await step(); expect(done()).toBe(true); };
	await playing(computer, 0, 10);
	await until(() => !!peer(computer, phone));
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => phone.playing() && phone.ids().length === QUEUE.length && !computer.connect.moving);
	await until(() => fresh.connect.remote?.device_id === phone.id && computer.connect.remote?.device_id === phone.id);
	const from = events.length;
	const on = new Set(all.filter((_, i) => sound[i]!.sounding()).map(({ id }) => id));
	const moves = press({ ...rig, fresh, delay });
	for (let at = 0; at < 40_000; at += 50) await step();
	await moves;
	for (const [, id, kind] of events.slice(from)) {
		if (kind === 'start') expect([...on].filter((other) => other !== id), JSON.stringify(events.slice(from))).toEqual([]);
		if (kind === 'start') on.add(id); else on.delete(id);
	}
	return { both, sounding: sound.map((s) => s.sounding()), starts: events.slice(from).filter(([, , kind]) => kind === 'start').map(([, id]) => id), fresh };
}

test('two Play here requests that reach the API in the other order: the one it took last plays', async () => {
	const { both, sounding } = await race(async ({ server, computer, fresh, tick }) => {
		server.slow.set(computer.id, 600);
		const first = computer.connect.playHereFromRemote();
		await tick(15);
		await Promise.all([first, fresh.connect.playHereFromRemote()]);
	});
	expect([both, sounding]).toEqual([0, [true, false, false]]);
});

test('a start the API already handed over is dropped before it sounds once a newer Play here replaces it', async () => {
	const { both, sounding, starts, fresh } = await race(async ({ server, computer, phone, fresh, delay, tick }) => {
		delay.grantMs = 3_000;
		// The fresh tab's list still shows the phone playing when it is pressed.
		server.offline.add(fresh.id);
		const first = computer.connect.playHereFromRemote();
		for (let i = 0; i < 400 && !(server.handoff?.destination === computer.id && server.handoff.delivered); i++) await tick(10);
		expect([phone.playing(), computer.playing(), fresh.connect.remote?.device_id]).toEqual([false, false, phone.id]);
		server.offline.delete(fresh.id);
		await Promise.all([first, fresh.connect.playHereFromRemote()]);
	});
	expect([both, sounding, starts]).toEqual([0, [false, false, true], [fresh.id]]);
});


test('Play here sent twice, as a retried request would be, starts once', async () => {
	const { both, sounding, starts, fresh } = await race(async ({ server, phone, fresh, tick }) => {
		const first = fresh.connect.playHereFromRemote();
		await tick(1);
		server.handle(fresh.id, `/v1/me/devices/${fresh.id}/handoff`, { from: phone.id, local: false });
		await first;
	});
	expect([both, sounding, starts]).toEqual([0, [false, false, true], [fresh.id]]);
});

test('a move that a newer one replaces before its target ever syncs gives nothing back', async () => {
	const { both, sounding } = await race(async ({ server, computer, phone, fresh, tick, peer }) => {
		server.offline.add(fresh.id);
		const announce = vi.spyOn(phone.player, 'announceQueue');
		const lost = phone.connect.transferTo(peer(phone, fresh));
		await tick(5_000);
		expect(phone.playing()).toBe(false);
		server.handle(computer.id, `/v1/me/devices/${computer.id}/handoff`, { from: phone.id, local: false });
		await lost;
		server.offline.delete(fresh.id);
		expect(announce).not.toHaveBeenCalled();
	});
	expect([both, sounding]).toEqual([0, [true, false, false]]);
});

// Three presses while the reply that carries the computer's start is slow: the computer, the computer again, then the tab.
test('a start still on its way holds up a move elsewhere, even after a second move to the same device', async () => {
	const { both, sounding } = await race(async ({ server, computer, phone, fresh, peer, tick }) => {
		const handle = server.handle.bind(server);
		let started = false;
		server.handle = (device, path, ...rest) => {
			const answer = handle(device, path, ...rest);
			if (device === computer.id && server.handoff?.delivered && server.handoff.destination === device && !started) {
				started = true;
				server.latencyMs = 4_000;
				queueMicrotask(() => { server.latencyMs = 0; });
			}
			return answer;
		};
		const moves = [computer.connect.playHereFromRemote()];
		while (!started) await tick(10);
		moves.push(fresh.connect.transferTo(peer(fresh, computer)));
		await tick(20);
		moves.push(phone.connect.transferTo(peer(phone, fresh)));
		await Promise.all(moves);
	});
	expect([both, sounding]).toEqual([0, [false, false, true]]);
});

// The member's browser leases as private_browser_receipt.rs keeps them: a request naming a play continues it only while
// that tab still holds that play, an explicit start takes the only one over, and the next track's start is refused while
// another tab holds it. A tab that plays beside as many others as the plan allows starts nothing before it is told to. A
// device that sounds without a lease is what the member would hear as silence.
function owned(more = 0) {
	const rig = devices();
	const { computer, phone, tick } = rig;
	const all = [computer, phone, ...Array.from({ length: more }, rig.join)];
	// The newest first.
	let leases: { id: string; play: string; track: string }[] = [], granted = 0;
	for (const d of all) {
		const grant = d.fetchFn.getMockImplementation()!;
		d.fetchFn.mockImplementation(async (path, init) => {
			if (String(path) !== '/v1/plays') return grant(path, init);
			const { session_id, track_id, play_id, auto_advance, check, stop_others, device, visit, beside } = JSON.parse(String(init?.body));
			if ((stop_others || device) && !rig.server.stops) return Response.json({ code: 'invalid_request', message: 'Invalid request', retryable: false }, { status: 400 });
			if (device && rig.server.offline.has(d.id)) throw new TypeError('Failed to fetch');
			if (device?.bounded && !rig.server.solos) return Response.json({ code: 'invalid_request', message: 'Invalid request', retryable: false }, { status: 400 });
			const stop = device && rig.server.unsynced(d.id, device, visit);
			if (device && (stop || device.state.paused)) return Response.json({ stop });
			const { streams, handoff, starting } = rig.server, own = leases.find(({ id }) => id === d.id), plays = !!own && !rig.server.silent(d.id);
			// A device that plays counts only leases for its next song.
			const waiting = !plays && !!starting && starting !== d.id && !leases.some(({ id }) => id === starting);
			const besides = leases.filter(({ id }) => id !== d.id && !rig.server.silent(id)).length + Number(waiting) >= streams;
			const room = streams > 1 && !besides, told = !!handoff?.delivered && starting === d.id;
			// Told so under a higher limit, it starts only where there is room.
			const outdated = beside || (told && handoff.streams > streams);
			if (play_id ? own?.play !== play_id || own?.track !== track_id || (beside && besides) : outdated ? !check && besides : streams > 1 || (plays && besides)
				? !check && !room && !told : auto_advance && leases.length && !own) {
				return Response.json({ code: 'not_found', message: 'Not found', retryable: false }, { status: 404 });
			}
			if (check) return Response.json(play_id ? receipt(session_id, track_id, play_id) : stop_others ? rig.server.stopOthers(d.id, visit) : { room });
			if (!play_id) {
				rig.server.holder = d.id;
				rig.server.leased(d.id);
				// A device that has paused gives up its place first.
				const rest = leases.filter(({ id }) => id !== d.id).sort((a, b) => Number(rig.server.silent(a.id)) - Number(rig.server.silent(b.id)));
				leases = [{ id: d.id, play: `lease-${++granted}`, track: track_id }, ...rest].slice(0, streams);
			}
			return Response.json(receipt(session_id, track_id, leases.find(({ id }) => id === d.id)!.play));
		});
	}
	const delay = { grantMs: 0 };
	const sound = all.map((d) => audible(d, delay));
	const seen = { both: 0, unleased: 0, from: new Map<string, number>() };
	const step = async (ms = 50) => {
		for (const s of sound) s.run(ms);
		await tick(ms);
		const on = all.filter((_, i) => sound[i]!.sounding());
		if (on.length > rig.server.streams) seen.both++;
		if (on.some(({ id }) => !leases.some((lease) => lease.id === id))) seen.unleased++;
		for (const d of on) if (!seen.from.has(d.id)) seen.from.set(d.id, d.media.audio!.currentTime);
	};
	const until = async (done: () => boolean) => { for (let i = 0; i < 1_000 && !done(); i++) await step(); expect(done()).toBe(true); };
	const watch = () => Object.assign(seen, { both: 0, unleased: 0, from: new Map() });
	return { ...rig, all, delay, step, until, watch, seen, sounding: () => sound.map((s) => s.sounding()), get holder() { return leases[0]?.id; } };
}

// A row in any list, exactly as every table and shelf plays it.
const pick = (device: ReturnType<typeof devices>['computer'], index: number) => void playQueue(device.player as unknown as Parameters<typeof playQueue>[0], QUEUE, index, musicOwner);
const approvals = (device: ReturnType<typeof devices>['computer']) => device.requests().filter((body) => !body.play_id).length;

for (const reverse of [false, true]) for (const times of [1, 3]) {
	test(`a row pressed ${times} times on the silent player starts once, after the other one has stopped (reverse ${reverse})`, async () => {
		const rig = owned();
		const { step, until, watch, seen } = rig;
		const [a, b] = reverse ? [rig.phone, rig.computer] : [rig.computer, rig.phone];
		await playing(a, 0, 10);
		await until(() => b.connect.remote?.device_id === a.id);
		watch();
		for (let i = 0; i < times; i++) { pick(b, 21); await step(300); }
		for (let at = 0; at < 10_000; at += 50) await step();
		expect([seen.both, seen.unleased, a.playing(), b.playing(), rig.holder]).toEqual([0, 0, false, true, b.id]);
		expect([seen.from.get(b.id), approvals(b), b.connect.moving]).toEqual([0, 1, false]);
		expect(b.ids().slice(0, 5)).toEqual(QUEUE.slice(21).map(({ id }) => id));
	});
}

for (const press of ['a row', 'Play', 'Play here', 'sent there'] as const) for (const fails of ['is refused', 'gets lost', 'is never fetched'] as const) {
	test(`the player that had the music goes on when the start elsewhere ${fails} (${press})`, async () => {
		const { server, computer, phone, peer, step, until, watch, seen } = owned();
		await playing(computer, 4, 40);
		phone.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
		phone.player.replaceQueue({ tracks: QUEUE, currentIndex: 9 });
		await until(() => phone.connect.remote?.device_id === computer.id && !!peer(computer, phone));
		const act = () => void (press === 'a row' ? pick(phone, 9) : press === 'Play' ? phone.media.playCurrent()
			: press === 'Play here' ? phone.connect.playHereFromRemote() : computer.connect.transferTo(peer(computer, phone)));
		let failing = true;
		const grant = phone.fetchFn.getMockImplementation()!, handle = server.handle.bind(server);
		phone.fetchFn.mockImplementation(async (path, init) => {
			if (server.offline.has(phone.id)) throw new TypeError('Failed to fetch');
			return failing && fails === 'is refused' && !JSON.parse(String(init?.body)).check
				? Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }) : grant(path, init);
		});
		server.handle = (device, path, ...rest) => {
			const reply = handle(device, path, ...rest);
			if (fails === 'gets lost' && failing && device === phone.id && path === '/v1/me/devices/sync' && server.handoff?.delivered) {
				failing = false;
				throw new TypeError('Failed to fetch');
			}
			return reply;
		};
		watch();
		act();
		await until(() => !computer.playing());
		if (fails === 'is never fetched') server.offline.add(phone.id);
		await until(() => computer.playing() || phone.playing());
		for (let at = 0; at < 5_000; at += 50) await step();
		// A row whose start got lost starts by itself, since the API says that it is this player's turn.
		const own = press === 'a row' && fails === 'gets lost';
		expect([seen.both, computer.playing(), phone.playing(), approvals(computer)]).toEqual([0, !own, own, 1]);
		if (own) return;
		expect(seen.from.get(computer.id)).toBeGreaterThanOrEqual(40);
		expect(computer.ids()).toEqual(QUEUE.slice(4).map(({ id }) => id));
		failing = false;
		server.offline.delete(phone.id);
		await until(() => !phone.connect.moving && !computer.connect.moving && !!peer(computer, phone));
		act();
		await until(phone.playing);
		expect([seen.both, computer.playing()]).toEqual([0, false]);
	});
}

for (const down of [0, 35_000]) test(`the player that had the music goes on after several presses elsewhere that all fail (${down ? 'and it cannot be asked for a while' : 'and one request gets lost'})`, async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	await playing(computer, 4, 40);
	await until(() => phone.connect.remote?.device_id === computer.id);
	phone.fetchFn.mockImplementation(async (_, init) => JSON.parse(String(init?.body)).check ? Response.json({})
		: Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }));
	const handle = server.handle.bind(server);
	let lost = 0, away = down > 0;
	server.handle = (device, path, ...rest) => {
		if (device === phone.id && path === `/v1/me/devices/${computer.id}/handoff` && (!lost++ || away)) throw new TypeError('Failed to fetch');
		return handle(device, path, ...rest);
	};
	watch();
	for (const index of [9, 11, 13]) {
		pick(phone, index);
		await until(() => approvals(phone) === (index - 7) / 2);
		await until(() => !phone.connect.moving);
		if (away) await step(down);
		away = false;
		expect(computer.playing()).toBe(false);
	}
	await until(computer.playing);
	expect([seen.both, approvals(computer), phone.playing(), lost]).toEqual([0, 1, false, down ? expect.any(Number) : 2]);
});

test('Play here pressed again while the music is coming back moves it once the other player has loaded', async () => {
	const { server, computer, phone, until, watch, seen } = owned();
	await playing(computer, 4, 40);
	await until(() => phone.connect.remote?.device_id === computer.id);
	const [mine, theirs] = [phone, computer].map((device) => device.fetchFn.getMockImplementation()!);
	phone.fetchFn.mockImplementation(async (_, init) => JSON.parse(String(init?.body)).check ? Response.json({})
		: Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }));
	computer.fetchFn.mockImplementation(async (...ask) => { await new Promise((done) => setTimeout(done, 1_500)); return theirs!(...ask); });
	const handle = server.handle.bind(server);
	let pressed = false;
	server.handle = (device, path, body, ...rest) => {
		const reply = handle(device, path, body, ...rest);
		// The computer loads its song again, and the phone has not heard of that yet.
		if (!pressed && device === computer.id && path === '/v1/me/devices/sync' && !body!.state.paused && !body!.state.track_id) {
			pressed = true;
			phone.fetchFn.mockImplementation(mine!);
			void phone.connect.playHereFromRemote();
		}
		return reply;
	};
	watch();
	void phone.connect.playHereFromRemote();
	await until(() => pressed);
	await until(phone.playing);
	expect([seen.both, computer.playing(), phone.ids()[0]]).toEqual([0, false, edition(5)]);
});

test('a player whose browser asks for a tap before it plays keeps the turn', async () => {
	const { computer, phone, peer, step, until } = owned();
	const attach = phone.media.attach;
	phone.media.attach = (audio) => {
		const detach = attach(audio);
		audio.play = async () => { throw new DOMException('blocked', 'NotAllowedError'); };
		return detach;
	};
	await playing(computer, 4, 40);
	await until(() => !!peer(computer, phone));
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => phone.connect.waiting);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([computer.playing(), phone.connect.waiting]).toEqual([false, true]);
});

test('a player that was stopped asks once for a start that went out, and stays silent', async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(computer, 4, 40);
	await until(() => phone.connect.remote?.device_id === computer.id);
	pick(phone, 9);
	await until(phone.playing);
	// It never hears that the start has sounded.
	server.offline.add(computer.id);
	await step(3_000);
	phone.media.pauseCurrent();
	phone.window.dispatchEvent(new Event('pagehide'));
	server.offline.add(phone.id);
	server.offline.delete(computer.id);
	const handle = server.handle.bind(server), refused: number[] = [];
	server.handle = (device, path, ...rest) => {
		const reply = handle(device, path, ...rest);
		if (path.endsWith('/handoff')) refused.push(reply.status);
		return reply;
	};
	for (let at = 0; at < 20_000; at += 50) await step();
	expect([refused, computer.playing()]).toEqual([[409], false]);
});

test('a player that an earlier move stopped stays silent when a later start never comes', async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(computer, 4, 40);
	await until(() => phone.connect.remote?.device_id === computer.id);
	pick(phone, 9);
	await until(phone.playing);
	await step(3_000);
	phone.media.pauseCurrent();
	await step(3_000);
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...rest) => {
		const reply = handle(device, path, ...rest);
		if (path.endsWith('/handoff')) server.offline.add(phone.id);
		return reply;
	};
	void phone.media.playCurrent();
	for (let at = 0; at < 40_000; at += 50) await step();
	expect([server.offline.has(phone.id), server.handoff!.delivered, computer.playing()]).toEqual([true, false, false]);
});

test.each([true, false])('music comes back although the reply that brings it back is lost, unless it was paused (played %s)', async (played) => {
	const { server, computer, phone, step, until } = owned();
	await playing(computer, 4, 40);
	await until(() => phone.connect.remote?.device_id === computer.id);
	if (!played) computer.media.pauseCurrent();
	await step(3_000);
	failStarts(phone);
	const handle = server.handle.bind(server);
	let lost = 0;
	server.handle = (device, path, ...rest) => {
		const before = server.handoff?.delivered, reply = handle(device, path, ...rest);
		if (device !== computer.id || lost || before !== false || !server.handoff?.delivered) return reply;
		lost++;
		throw new TypeError('Failed to fetch');
	};
	pick(phone, 9);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([lost, computer.playing(), phone.playing()]).toEqual([played ? 1 : 0, played, false]);
});

test('a player that was paused stays silent when the start elsewhere is refused', async () => {
	const { computer, phone, step, until } = owned();
	await playing(computer, 4, 40);
	await until(() => phone.connect.remote?.device_id === computer.id);
	computer.media.pauseCurrent();
	await step(3_000);
	phone.fetchFn.mockImplementation(async (_, init) => JSON.parse(String(init?.body)).check ? Response.json({})
		: Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }));
	pick(phone, 9);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([computer.playing(), phone.playing(), phone.player.queueAnnouncement.text]).toEqual([false, false, 'Could not start playback.']);
});

test('the last of several rows pressed is the one that plays', async () => {
	const { computer, phone, step, until, watch, seen } = owned();
	await playing(computer, 0, 10);
	await until(() => phone.connect.remote?.device_id === computer.id);
	watch();
	for (const index of [3, 9, 22]) {
		pick(phone, index);
		await step(200);
		// Each press shows while it waits.
		expect([phone.playing(), phone.ids()[0]]).toEqual([false, QUEUE[index]!.id]);
	}
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, phone.playing(), approvals(phone), phone.ids()[0]]).toEqual([0, true, 1, edition(5, 'b')]);
});

test('a row pressed on a page that just opened stops the player it has not heard of yet', async () => {
	const { computer, step, tick, join } = owned();
	await playing(computer, 0, 10);
	await step(2_000);
	const page = join();
	// It opened with nothing in its queue, and the API hands playback only to a page that reported a track.
	page.player.replaceQueue({ tracks: [], currentIndex: -1 });
	pick(page, 4);
	let both = 0;
	for (let at = 0; at < 10_000; at += 50) { await tick(50); if (computer.playing() && page.playing()) both++; }
	expect([both, computer.playing(), page.playing(), page.ids()[0]]).toEqual([0, false, true, edition(5)]);
});

test('a row still plays when the other player is gone for good, and stops that player if it comes back', async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	watch();
	pick(computer, 4);
	await step(5_000);
	expect(computer.playing()).toBe(false);
	for (let at = 0; at < 42_000; at += 50) await step();
	expect([computer.playing(), computer.connect.moving, approvals(computer)]).toEqual([true, false, 1]);
	// Play after a pause does not wait for the lost one either: this device has the turn.
	computer.media.pauseCurrent();
	await step(3_000);
	void computer.media.playCurrent();
	for (let at = 0; at < 5_000; at += 50) await step();
	expect([computer.playing(), approvals(computer)]).toEqual([true, 1]);
	// Whatever the lost one was asked has lapsed by the time it is back.
	for (let at = 0; at < 30_000; at += 50) await step();
	server.offline.delete(phone.id);
	await until(() => !phone.playing());
	watch();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing(), approvals(computer)]).toEqual([0, false, true, 1]);
});

test('a row and a later Play wait only briefly for a paused player that is out of reach', async () => {
	const { server, computer, phone, delay, step, until } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	phone.media.pauseCurrent();
	await step(3_000);
	server.offline.add(phone.id);
	pick(computer, 4);
	for (let at = 0; at < 5_000; at += 50) await step();
	expect(computer.playing()).toBe(true);
	computer.media.pauseCurrent();
	await step(3_000);
	expect(computer.connect.others.length).toBe(1);
	void computer.media.playCurrent();
	for (let at = 0; at < 5_000; at += 50) await step();
	expect([computer.playing(), approvals(computer)]).toEqual([true, 1]);
	// A row pressed right after Play shows once the API was asked about it as well.
	computer.media.pauseCurrent();
	await step(3_000);
	delay.grantMs = 500;
	void computer.media.playCurrent();
	await step(100);
	pick(computer, 6);
	await step();
	expect(computer.ids()[0]).toBe(edition(5));
	await until(computer.playing);
	expect(computer.ids()[0]).toBe(edition(7));
});

for (const [when, later] of [['at once', 500], ['a moment later', 2_500]] as const) test(`a row pressed ${when} waits for a player that was lost before it could say that it had started`, async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	await step(3_000);
	pick(phone, 0);
	await until(phone.playing);
	server.offline.add(phone.id);
	watch();
	await step(later);
	pick(computer, 4);
	for (let at = 0; at < 50_000 && !computer.playing(); at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing(), approvals(computer), computer.ids()[0]]).toEqual([0, false, true, 1, edition(5)]);
});

test('a start that a page finds when it wakes up no longer plays', async () => {
	const { server, computer, phone, tick, peer } = devices();
	await playing(computer, 0, 10);
	await tick(4_000);
	const handle = server.handle.bind(server);
	let sleeps = false;
	server.handle = (device, path, body, method) => {
		const reply = handle(device, path, body, method);
		// The phone goes to sleep while the reply with its start is on the way.
		if (device === phone.id && path === '/v1/me/devices/sync' && server.handoff?.delivered && !sleeps) {
			sleeps = true;
			vi.setSystemTime(Date.now() + 50_000);
		}
		return reply;
	};
	void computer.connect.transferTo(peer(computer, phone)).catch(() => undefined);
	for (let at = 0; at < 10_000 && !sleeps; at += 50) await tick(50);
	await tick(5_000);
	expect([sleeps, phone.playing(), approvals(phone)]).toEqual([true, false, 0]);
});

test.each([true, false])('a row waits for a player that was lost while it loaded its first song (the API says that it was alone: %s)', async (solos) => {
	const { server, computer, phone, tick } = devices();
	server.solos = solos;
	server.offline.add(phone.id);
	server.handle('lost', '/v1/me/devices/sync', { device_id: 'lost', label: 'Safari on iPhone', kind: 'phone', state: { track_id: null, position_ms: 0, paused: false, volume: 70 } });
	await tick(4_000);
	pick(computer, 4);
	await tick(30_000);
	expect(computer.playing()).toBe(false);
	await tick(15_000);
	expect([computer.playing(), computer.ids()[0], !!computer.connect.pending?.offered]).toEqual([!solos, edition(5), solos]);
});

// The API delivers a request for 30 s. A player that is back when that runs out must not find that nobody waits for it.
for (const press of ['a row', 'Play here'] as const) for (const [pressed, back] of [[0, 24_000], [0, 38_000], [10_000, 39_700], [10_000, 39_900]] as const) {
	test(`${press} ${pressed / 1_000} s after the other player lost its network is what plays once that one is back after ${back / 1_000} s`, async () => {
		const { server, computer, phone, step, until, watch, seen } = owned();
		await playing(phone, 0, 10);
		await until(() => computer.connect.remote?.device_id === phone.id);
		server.latencyMs = 60;
		for (let at = 0; at < 3_000; at += 50) await step();
		server.offline.add(phone.id);
		watch();
		for (let at = 0; at < pressed; at += 50) await step();
		if (press === 'a row') pick(computer, 4);
		else void computer.connect.playHereFromRemote();
		for (let at = pressed; at < back; at += 50) await step();
		expect([phone.playing(), computer.playing()]).toEqual([true, false]);
		server.offline.delete(phone.id);
		phone.window.dispatchEvent(new Event('online'));
		for (let at = 0; at < 15_000; at += 50) await step();
		expect([seen.both, phone.playing(), computer.playing(), approvals(computer), computer.ids()[0]]).toEqual([0, false, true, 1, edition(press === 'a row' ? 5 : 1)]);
	});
}

for (const [syncs, within] of [['answered', 3_000], ['lost', 25_000]] as const) test(`a player stops for a page from an older version, which starts a row at once and asks nobody (device sync ${syncs} there)`, async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const handle = server.handle.bind(server);
	server.handle = (device, ...rest) => {
		if (syncs === 'lost' && device === computer.id) throw new TypeError('Failed to fetch');
		return handle(device, ...rest);
	};
	server.unsynced = () => false;
	computer.player.reclaimWith(() => undefined);
	pick(computer, 4);
	await until(computer.playing);
	for (let at = 0; at < within; at += 50) await step();
	expect([phone.playing(), computer.playing(), computer.ids()[0], approvals(computer)]).toEqual([false, true, edition(5), 1]);
});

// The next song's play is opened before the current one ends. That replaces the current one at the API, and no other device did it.
for (const lost of ['the other page', 'its own device sync'] as const) test(`a player that is wound back after the next song was prepared plays on while ${lost} gives no answer`, async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const handle = server.handle.bind(server);
	server.handle = (device, ...rest) => {
		if (device === (lost === 'the other page' ? computer.id : phone.id)) throw new TypeError('Failed to fetch');
		return handle(device, ...rest);
	};
	const audio = phone.media.audio!;
	audio.currentTime = 115;
	await until(() => phone.media.transition.phase === 'armed');
	audio.currentTime = 30;
	for (let at = 0; at < 40_000; at += 50) await step();
	expect([phone.playing(), phone.ids()[0], phone.media.audio === audio, audio.currentTime > 65]).toEqual([true, edition(1), true, true]);
});

for (const wait of [1_000, 20_000, 60_000]) test(`a row picked ${wait / 1_000} s after a player was lost plays with a third one open`, async () => {
	const { server, computer, phone, tick, join } = devices();
	join();
	await tick(20_000);
	pick(phone, 0);
	for (let i = 0; i < 1_000 && !phone.playing(); i++) await tick(20);
	await tick(5_000);
	expect([phone.playing(), server.handoff?.destination, computer.connect.others.length]).toEqual([true, phone.id, 2]);
	server.offline.add(phone.id);
	const lost = Date.now();
	await tick(wait);
	pick(computer, 4);
	while (!computer.playing() && Date.now() - lost < 100_000) await tick(50);
	expect(Date.now() - lost > 40_000).toBe(true);
	expect(Date.now() - lost).toBeLessThan(Math.max(wait, 45_000) + 5_000);
	expect(computer.ids()[0]).toBe(edition(5));
});

test('a row still plays without a lost player when the reply to its second request is lost', async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	const handle = server.handle.bind(server);
	let asked = 0;
	server.handle = (device, path, ...rest) => {
		const reply = handle(device, path, ...rest);
		if (path.endsWith('/handoff') && ++asked === 2) throw new TypeError('Failed to fetch');
		return reply;
	};
	pick(computer, 4);
	for (let at = 0; at < 48_000; at += 50) await step();
	expect([asked, computer.playing(), computer.ids()[0]]).toEqual([2, true, edition(5)]);
});

test('a player whose time ran out stays silent once it is back when another one started meanwhile', async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	pick(computer, 4);
	await until(computer.playing);
	server.offline.delete(phone.id);
	phone.window.dispatchEvent(new Event('online'));
	for (let at = 0; at < 10_000; at += 50) { await step(); expect([phone.playing(), computer.playing()]).toEqual([false, true]); }
});

test.each(['nobody presses', 'a pause', 'another one asks and leaves', 'six minutes', 'no other page'])('a player out of reach stops only beside another page and goes on from there (%s)', async (what) => {
	const { server, computer, phone, step, until } = owned();
	const wait = async (ms: number) => { for (let at = 0; at < ms; at += 50) await step(); };
	const beside = what !== 'no other page', asks = what === 'another one asks and leaves';
	server.aloneMs = 15_000;
	if (!beside) computer.window.dispatchEvent(new Event('pagehide'));
	await playing(phone, 1, 10);
	await until(() => !!phone.connect.others.length === beside);
	await wait(3_000);
	const before = approvals(phone);
	server.offline.add(phone.id);
	await wait(38_000);
	expect(phone.playing()).toBe(true);
	if (asks) pick(computer, 4);
	await wait(3_000);
	if (asks) computer.window.dispatchEvent(new Event('pagehide'));
	await wait(3_500);
	// The API drops it now.
	expect([phone.playing(), phone.player.queueAnnouncement.text === 'Paused. Connection lost.']).toEqual([!beside, beside]);
	if (what === 'six minutes') await wait(320_000);
	if (what === 'a pause') phone.media.pauseCurrent();
	const place = phone.media.audio!.currentTime;
	server.offline.delete(phone.id);
	await wait(asks ? 50_000 : 10_000);
	const goesOn = what !== 'a pause' && what !== 'six minutes';
	expect([phone.playing(), computer.playing(), phone.ids()[0], approvals(phone)]).toEqual([goesOn, false, edition(2), before]);
	expect(phone.media.audio!.currentTime).toBeGreaterThanOrEqual(place);
	if (goesOn) expect(phone.player.queueAnnouncement.text).not.toMatch(/^Paused/);
});

for (const [opens, back] of [[60_000, 3_000], [5_000, 32_000]] as const) test(`a player that was alone when it lost its network stops once it is back beside one that started later (${opens}, ${back})`, async () => {
	const { server, computer, phone, step, until } = owned();
	server.aloneMs = 15_000;
	computer.window.dispatchEvent(new Event('pagehide'));
	pick(phone, 0);
	await until(() => phone.playing() && !phone.connect.others.length);
	for (let at = 0; at < 3_000; at += 50) await step();
	server.offline.add(phone.id);
	for (let at = 0; at < opens; at += 50) await step();
	computer.window.dispatchEvent(new Event('pageshow'));
	pick(computer, 4);
	await until(() => !!computer.connect.pending?.offered);
	computer.connect.playAnyway();
	await until(computer.playing);
	for (let at = 0; at < back; at += 50) await step();
	server.offline.delete(phone.id);
	phone.window.dispatchEvent(new Event('online'));
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([phone.playing(), computer.playing(), computer.ids()[0]]).toEqual([false, true, edition(5)]);
	computer.media.pauseCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([phone.playing(), computer.playing()]).toEqual([false, false]);
});

// A device that played alone goes on without a network for as long as it has something to play. Losing contact with it
// says nothing about whether it still sounds, so nothing starts elsewhere before it is heard of or the member says so.
async function lostAlone(own?: 'closed' | 'open' | 'unanswered') {
	const rig = owned();
	const { server, computer, phone, step, until } = rig;
	const wait = async (ms: number) => { for (let at = 0; at < ms; at += 50) await step(); };
	server.aloneMs = 15_000;
	if (own) {
		if (own !== 'closed') phone.window.dispatchEvent(new Event('pagehide'));
		await playing(computer, 9, 5);
		await wait(3_000);
		computer.media.pauseCurrent();
		computer.connect.changed();
		await wait(3_000);
	} else {
		computer.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
		computer.player.replaceQueue({ tracks: QUEUE, currentIndex: 9 });
	}
	// Its page is closed while the phone starts, or it is open and out of reach, and never hears of another page.
	if (own && own !== 'closed') {
		server.offline.add(computer.id);
		await wait(62_000);
		phone.window.dispatchEvent(new Event('pageshow'));
	} else computer.window.dispatchEvent(new Event('pagehide'));
	pick(phone, 0);
	await until(phone.playing);
	await wait(3_000);
	server.offline.add(phone.id);
	const lost = Date.now(), before = approvals(computer), handle = server.handle.bind(server);
	if (own === 'unanswered') server.handle = (device, ...rest) => device === computer.id ? unavailable() : handle(device, ...rest);
	server.offline.delete(computer.id);
	computer.window.dispatchEvent(new Event(own === 'closed' || !own ? 'pageshow' : 'online'));
	await wait(2_000);
	const back = async () => {
		server.offline.delete(phone.id);
		phone.window.dispatchEvent(new Event('online'));
		await wait(8_000);
	};
	// One of its syncs gets through, and the reply does not.
	const heardOnce = () => {
		const handle = server.handle.bind(server);
		server.offline.delete(phone.id);
		server.handle = (device, path, ...rest) => {
			if (device !== phone.id) return handle(device, path, ...rest);
			if (path.endsWith('/sync') && !server.offline.has(phone.id)) handle(device, path, ...rest);
			if (path.endsWith('/sync')) server.offline.add(phone.id);
			throw new TypeError('Failed to fetch');
		};
	};
	rig.watch();
	return { ...rig, wait, back, heardOnce, lost, starts: () => approvals(computer) - before, sounds: () => [phone.playing(), computer.playing()],
		choice: () => [!!computer.connect.pending, !!computer.connect.pending?.offered], said: () => computer.player.queueAnnouncement.text,
		play: () => void computer.media.playCurrent() };
}

for (const press of ['a row', 'Play on a page that only holds a queue', 'Play on its own paused song', 'Play on its own paused song, on a page that was open', 'Play after Cancel'] as const) for (const after of [2_000, 60_000]) {
	test(`${press} waits for a player that was alone when it was lost ${after / 1_000} s before`, async () => {
		const rig = await lostAlone(press === 'Play on its own paused song' ? 'closed' : press.endsWith('was open') ? 'open' : undefined);
		const { server, computer, wait, seen } = rig;
		await wait(after);
		if (press === 'a row') pick(computer, 4);
		else rig.play();
		if (press === 'Play after Cancel') {
			await wait(3_000);
			computer.connect.cancelPending();
			expect([rig.choice(), rig.said()]).toEqual([[false, false], 'Canceled. Nothing plays here.']);
			await wait(3_000);
			rig.play();
		}
		await wait(3_000);
		const offered = Date.now() - rig.lost >= 45_000;
		expect([rig.sounds(), rig.choice(), rig.starts()]).toEqual([[true, false], [true, offered], 0]);
		// Pressing again brings up what the member can do. It neither starts anything nor asks once more.
		const asked = server.handoff?.seq, called = computer.connect.called;
		rig.play();
		rig.play();
		await wait(1_000);
		expect([rig.sounds(), computer.connect.called - called, server.handoff?.seq, rig.starts()]).toEqual([[true, false], 2, asked, 0]);
		await wait(120_000);
		expect([rig.sounds(), rig.choice(), rig.starts()]).toEqual([[true, false], [true, true], 0]);
		await rig.back();
		expect([seen.both, rig.sounds(), rig.choice(), rig.starts(), computer.ids()[0]]).toEqual([0, [false, true], [false, false], 1, edition(press === 'a row' ? 5 : 10)]);
	});
}

for (const how of ['canceled', 'left', 'asleep', 'too late', 'an older API takes over'] as const) test(`a start that waits for a lost player never comes later (${how})`, async () => {
	const rig = await lostAlone();
	const { server, computer, phone, wait } = rig;
	await wait(50_000);
	rig.play();
	await wait(5_000);
	expect(rig.choice()).toEqual([true, true]);
	if (how === 'canceled') computer.connect.cancelPending();
	if (how === 'left') {
		computer.window.dispatchEvent(new Event('pagehide'));
		computer.window.dispatchEvent(new Event('pageshow'));
	}
	if (how === 'asleep') vi.setSystemTime(Date.now() + 60_000);
	if (how === 'too late') await wait(600_000);
	if (how === 'an older API takes over') server.solos = false;
	await wait(5_000);
	expect([rig.choice(), rig.sounds()]).toEqual([[false, false], [true, false]]);
	if (how === 'asleep') expect(rig.said()).toBe('Nothing was started while this page was asleep.');
	if (how === 'too late' || how === 'an older API takes over') expect(rig.said()).toBe(`Could not reach ${phone.connect.label}. Nothing was started.`);
	await rig.back();
	await wait(60_000);
	expect([computer.playing(), rig.starts()]).toEqual([false, 0]);
	// The older API cannot take the request back, so it can still pause whoever returns within its 30 s.
	if (how !== 'an older API takes over') expect(phone.playing()).toBe(true);
});

test('Play here anyway counts for that request only, and for a pause and Play of what it started', async () => {
	const rig = await lostAlone();
	const { computer, phone, wait, seen } = rig;
	rig.play();
	await wait(3_000);
	// Until 45 s after its last word there is nothing to accept yet.
	computer.connect.playAnyway();
	await wait(10_000);
	expect([rig.sounds(), rig.choice()]).toEqual([[true, false], [true, false]]);
	await wait(40_000);
	expect(rig.choice()).toEqual([true, true]);
	computer.connect.playAnyway();
	await wait(5_000);
	expect([rig.sounds(), rig.choice(), rig.starts()]).toEqual([[true, true], [false, false], 1]);
	computer.media.pauseCurrent();
	await wait(5_000);
	rig.play();
	await wait(2_000);
	expect([rig.sounds(), rig.starts()]).toEqual([[true, true], 1]);
	// A new pick is a new request.
	computer.media.pauseCurrent();
	await wait(3_000);
	pick(computer, 4);
	await wait(5_000);
	expect([rig.sounds(), rig.choice(), rig.starts()]).toEqual([[true, false], [true, true], 1]);
	// So is another one that replaces it before it starts.
	computer.connect.playAnyway();
	pick(computer, 5);
	await wait(5_000);
	expect([rig.sounds(), rig.choice(), rig.starts()]).toEqual([[true, false], [true, true], 1]);
	computer.connect.playAnyway();
	await wait(5_000);
	expect([rig.sounds(), computer.ids()[0]]).toEqual([[true, true], edition(6)]);
	await rig.back();
	expect(rig.sounds()).toEqual([false, true]);
	// It has been heard of, so what was accepted before is over.
	expect(phone.connect.pending).toBeUndefined();
	seen.both = 0;
	await wait(10_000);
	expect(seen.both).toBe(0);
});

for (const own of [undefined, 'closed', 'open'] as const) for (const down of [false, true]) test(`Play here anyway works at once, before the request went out (own paused song: ${own ?? 'no'}, device sync down: ${down})`, async () => {
	const rig = await lostAlone(own);
	const { server, computer, wait } = rig, handle = server.handle.bind(server);
	await wait(50_000);
	server.handle = (device, ...rest) => down && device === computer.id ? unavailable() : handle(device, ...rest);
	rig.play();
	expect([rig.choice(), rig.starts()]).toEqual([[true, true], 0]);
	computer.connect.playAnyway();
	await wait(down ? 20_000 : 5_000);
	expect([rig.sounds(), rig.choice(), computer.ids()[0]]).toEqual([[true, true], [false, false], edition(10)]);
	await rig.back();
	await wait(down ? 20_000 : 0);
	expect(rig.sounds()).toEqual([false, true]);
});

for (const own of [undefined, 'closed'] as const) test(`Play here anyway starts at once with a third page open (own paused song: ${own ?? 'no'})`, async () => {
	const rig = await lostAlone(own);
	const tablet = rig.join();
	await rig.wait(50_000);
	if (own) rig.play();
	else pick(rig.computer, 4);
	await rig.wait(10_000);
	expect([rig.sounds(), rig.choice()]).toEqual([[true, false], [true, true]]);
	rig.computer.connect.playAnyway();
	await rig.wait(4_000);
	expect([rig.sounds(), tablet.playing()]).toEqual([[true, true], false]);
});

test('a start that is on its way when the member cancels does nothing', async () => {
	const rig = await lostAlone();
	const { server, computer, wait } = rig, handle = server.handle.bind(server);
	void computer.connect.playHereFromRemote();
	await wait(3_000);
	expect([rig.choice(), rig.starts()]).toEqual([[true, false], 0]);
	let canceled = false;
	server.handle = (device, ...rest) => {
		const reply = handle(device, ...rest);
		if (device === computer.id && server.handoff?.delivered && !canceled) {
			canceled = true;
			computer.connect.cancelPending();
		}
		return reply;
	};
	await rig.back();
	expect([canceled, computer.playing(), rig.starts(), rig.choice()]).toEqual([true, false, 0, [false, false]]);
});

test('nothing silent is sent to another device while a player that was alone is lost', async () => {
	const rig = await lostAlone('closed');
	const { computer, phone, peer, wait } = rig, tablet = rig.join();
	await wait(50_000);
	await computer.connect.transferTo(peer(computer, tablet));
	await wait(5_000);
	expect([rig.sounds(), tablet.playing(), computer.connect.moving, rig.said()]).toEqual([[true, false], false, false, `Could not reach ${phone.connect.label}. Nothing was started.`]);
});

test('playback that stopped out of reach does not go on by itself beside a lost player that was alone', async () => {
	const rig = await lostAlone();
	const { server, computer, phone, wait } = rig;
	await wait(50_000);
	rig.play();
	await wait(3_000);
	computer.connect.playAnyway();
	await wait(5_000);
	phone.media.audio!.currentTime = 0;
	// The phone is heard of once more, so this one knows that it is there and stops by itself out of reach. Both sync every 15 s.
	rig.heardOnce();
	await wait(32_000);
	server.offline.add(computer.id);
	await wait(47_000);
	expect([rig.sounds(), rig.said()]).toEqual([[true, false], 'Paused. Connection lost.']);
	server.offline.delete(computer.id);
	await wait(20_000);
	expect([rig.sounds(), computer.connect.moving]).toEqual([[true, false], false]);
	rig.play();
	await wait(3_000);
	expect([rig.sounds(), rig.choice()]).toEqual([[true, false], [true, true]]);
});

for (const how of ['paused before', 'paused later', 'device sync down'] as const) test(`Play asks again once the lost player was heard of, although it was lost again at once (${how})`, async () => {
	const rig = await lostAlone();
	const { server, computer, phone, wait } = rig;
	await wait(50_000);
	rig.play();
	await wait(3_000);
	computer.connect.playAnyway();
	await wait(5_000);
	expect(rig.sounds()).toEqual([true, true]);
	if (how !== 'paused later') computer.media.pauseCurrent();
	// Its member winds back, so its song lasts.
	phone.media.audio!.currentTime = 0;
	await wait(3_000);
	rig.heardOnce();
	await wait(80_000);
	if (how === 'paused later') computer.media.pauseCurrent();
	await wait(1_000);
	expect(rig.sounds()).toEqual([true, false]);
	const down = how === 'device sync down', handle = server.handle.bind(server);
	server.handle = (device, ...rest) => down && device === computer.id ? unavailable() : handle(device, ...rest);
	rig.play();
	await wait(down ? 20_000 : 5_000);
	expect([rig.sounds(), rig.choice()]).toEqual([[true, false], [true, true]]);
});

for (const press of ['a row', 'Play on its own paused song'] as const) test(`a lost player that was alone holds up ${press} on a third device, although another one was told to play anyway`, async () => {
	const rig = await lostAlone(press === 'a row' ? undefined : 'closed');
	const { computer, wait, tick, join } = rig;
	await wait(50_000);
	const tablet = join(), [plays, pressed] = press === 'a row' ? [computer, tablet] : [tablet, computer];
	await wait(3_000);
	pick(plays, 3);
	await wait(3_000);
	plays.connect.playAnyway();
	// Alone it asks every 15 s, and hears of the other page only then.
	await wait(20_000);
	if (press === 'a row') pick(pressed, 4);
	else rig.play();
	await wait(20_000);
	// Nobody who plays is stopped for a start that has to wait anyway.
	expect([plays.playing(), pressed.playing(), !!pressed.connect.pending?.offered]).toEqual([true, false, true]);
	pressed.connect.playAnyway();
	await tick(8_000);
	expect([plays.playing(), pressed.playing(), pressed.ids()[0]]).toEqual([false, true, edition(press === 'a row' ? 5 : 10)]);
});

test('only a start asked for within 24 h of its last word waits for a lost player, and the clock starts none', async () => {
	const rig = await lostAlone();
	const { server, computer, tick } = rig;
	const hour = 3_600_000, until = (ms: number) => tick(rig.lost + ms - Date.now());
	await until(24 * hour - 5 * 60_000);
	rig.play();
	await tick(5_000);
	expect([rig.choice(), rig.starts()]).toEqual([[true, true], 0]);
	await until(24 * hour + 4 * 60_000);
	expect([rig.choice(), rig.starts(), computer.playing()]).toEqual([[true, true], 0, false]);
	await until(24 * hour + 6 * 60_000);
	expect([rig.choice(), rig.starts(), computer.playing(), rig.said()]).toEqual([[false, false], 0, false, `Could not reach ${rig.phone.connect.label}. Nothing was started.`]);
	rig.play();
	await tick(3_000);
	expect([rig.choice(), rig.starts(), computer.playing(), server.away.size]).toEqual([[false, false], 1, true, 1]);
	// The name itself goes an hour later.
	await until(25 * hour + 60_000);
	expect(server.away.size).toBe(0);
});

for (const press of ['a row', 'Play', 'Play on its own paused song', 'Play on its own paused song, on a page that was open'] as const) for (const then of ['it is back', 'anyway'] as const) test(`${press} waits for a lost player also while device sync gives no answer (${then})`, async () => {
	const rig = await lostAlone(press === 'Play on its own paused song' ? 'closed' : press.endsWith('was open') ? 'unanswered' : undefined);
	const { server, computer, wait, seen } = rig;
	await wait(50_000);
	const handle = server.handle.bind(server);
	server.handle = (device, ...rest) => device === computer.id ? unavailable() : handle(device, ...rest);
	if (press === 'a row') pick(computer, 4);
	else rig.play();
	await wait(60_000);
	expect([rig.sounds(), rig.choice(), rig.starts()]).toEqual([[true, false], [true, true], 0]);
	if (then === 'anyway') {
		computer.connect.playAnyway();
		await wait(20_000);
		expect([rig.sounds(), rig.choice()]).toEqual([[true, true], [false, false]]);
	}
	await rig.back();
	await wait(20_000);
	expect([seen.both > 0, rig.sounds(), rig.starts()]).toEqual([then === 'anyway', [false, true], 1]);
});

test.each(['signed off', 'paused'])('a player that was alone and %s before it was lost holds up nothing', async (how) => {
	const rig = await lostAlone();
	const { computer, phone, server, wait } = rig;
	await rig.back();
	if (how === 'signed off') phone.window.dispatchEvent(new Event('pagehide'));
	else phone.media.pauseCurrent();
	await wait(3_000);
	server.offline.add(phone.id);
	await wait(1_000);
	rig.play();
	await wait(4_000);
	expect([computer.playing(), rig.choice(), rig.starts()]).toEqual([true, [false, false], 1]);
});

test('a pause holds on a player that played on through a move that nobody took', async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	pick(computer, 4);
	for (let at = 0; at < 3_000; at += 50) await step();
	computer.window.dispatchEvent(new Event('pagehide'));
	for (let at = 0; at < 34_000; at += 50) await step();
	server.offline.delete(phone.id);
	phone.window.dispatchEvent(new Event('online'));
	for (let at = 0; at < 5_000; at += 50) await step();
	expect(phone.playing()).toBe(true);
	phone.media.pauseCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect(phone.playing()).toBe(false);
});

test('music sent away between two songs comes back when it cannot start there', async () => {
	const { computer, phone, peer, step, until } = owned();
	await playing(computer, 4, 40);
	await until(() => !!peer(computer, phone));
	const grant = phone.fetchFn.getMockImplementation()!;
	phone.fetchFn.mockImplementation(async (path, init) => JSON.parse(String(init?.body)).check ? grant(path, init)
		: Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }));
	computer.media.audio!.currentTime = 119.5;
	await until(() => computer.media.advancing && !computer.playing());
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => computer.connect.moving && !computer.media.advancing);
	await until(computer.playing);
	for (let at = 0; at < 5_000; at += 50) await step();
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
});

test('a paused player stays paused when the song it sent away cannot start there', async () => {
	const { computer, phone, peer, step, until } = owned();
	await playing(computer, 4, 40);
	await until(() => !!peer(computer, phone));
	computer.media.pauseCurrent();
	for (let at = 0; at < 3_000; at += 50) await step();
	computer.media.audio!.currentTime = 90;
	const grant = phone.fetchFn.getMockImplementation()!;
	phone.fetchFn.mockImplementation(async (path, init) => JSON.parse(String(init?.body)).check ? grant(path, init)
		: Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }));
	void computer.connect.transferTo(peer(computer, phone));
	for (let at = 0; at < 45_000; at += 50) { await step(); expect(computer.playing()).toBe(false); }
	expect([phone.playing(), computer.connect.moving, computer.media.audio!.currentTime]).toEqual([false, false, 90]);
});

test('a song that is sent again right after it came back is not given back at once', async () => {
	const { server, computer, phone, peer, step, until } = owned();
	await playing(computer, 4, 40);
	await until(() => !!peer(computer, phone));
	const grant = phone.fetchFn.getMockImplementation()!, handle = server.handle.bind(server);
	let failing = true, held: Promise<void> | undefined, waits = false, release = () => {};
	phone.fetchFn.mockImplementation(async (path, init) => failing && !JSON.parse(String(init?.body)).check
		? Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }) : grant(path, init));
	// The phone's next check stays on its way until the second move, so it never hears that the computer plays again.
	server.handle = (device, path, ...rest) => {
		if (failing && server.handoff?.destination === computer.id) {
			failing = false;
			held = new Promise((resolve) => { release = resolve; });
		}
		if (!held || device !== phone.id || !path.endsWith('/sync')) return handle(device, path, ...rest);
		waits = true;
		return held.then(() => handle(device, path, ...rest)) as unknown as Response;
	};
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => waits && computer.playing() && !computer.connect.moving);
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => server.handoff?.destination === phone.id);
	held = undefined;
	release();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([computer.playing(), phone.playing()]).toEqual([false, true]);
});

test('a player that started without an answer stops the other one once the API answers it again', async () => {
	const { server, computer, phone, step, until } = owned();
	// An older API cannot stop it over the start route.
	server.stops = server.solos = false;
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(computer.id);
	pick(computer, 4);
	await until(computer.playing);
	expect(phone.playing()).toBe(true);
	server.offline.delete(computer.id);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([phone.playing(), computer.playing(), computer.ids()[0]]).toEqual([false, true, edition(5)]);
});

test('while the device service fails, a pick waits until the player that sounds has stopped by itself', async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const handle = server.handle.bind(server);
	let down = true;
	server.handle = (device, path, ...rest) => {
		if (down && path.startsWith('/v1/me/devices')) throw new TypeError('Failed to fetch');
		return handle(device, path, ...rest);
	};
	pick(computer, 4);
	watch();
	await until(computer.playing);
	down = false;
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing(), computer.ids()[0]]).toEqual([0, false, true, edition(5)]);
});

test('the first Play on a page that only holds a queue asks as well', async () => {
	const { computer, phone, step, until, watch, seen } = owned();
	await playing(computer, 0, 10);
	phone.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
	phone.player.replaceQueue({ tracks: [...QUEUE], currentIndex: 3 });
	await until(() => phone.connect.others.length > 0 && computer.connect.others.length > 0);
	computer.media.pauseCurrent();
	await step(3_000);
	watch();
	void computer.media.playCurrent();
	await until(computer.playing);
	// The phone has not heard yet that the computer plays again.
	void phone.media.playCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing()]).toEqual([0, true, false]);
});

for (const [status, during] of [[503, false], [404, false], [404, true]] as const) test(`the first Play of a queue sounds although the devices service answers with ${status} (pressed during a check: ${during})`, async () => {
	const { server, computer, step, until } = owned();
	const handle = server.handle.bind(server);
	let checks = 0;
	server.handle = (device, path, ...rest) => {
		if (!path.startsWith('/v1/me/devices')) return handle(device, path, ...rest);
		checks++;
		const answer = new Response(null, { status });
		return during ? new Promise((done) => setTimeout(() => done(answer), 200)) as never : answer;
	};
	computer.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
	computer.player.replaceQueue({ tracks: [...QUEUE], currentIndex: 3 });
	if (during) await until(() => checks > 0);
	void computer.media.playCurrent();
	// It knows of no other device, so it does not wait for the service to recover.
	for (let at = 0; at < 2_000; at += 50) await step();
	expect([computer.playing(), computer.connect.moving, approvals(computer)]).toEqual([true, false, 1]);
});

test('with one device, a pick that may not start leaves the paused song and its place alone', async () => {
	const { server, computer, phone, step } = owned();
	server.offline.add(phone.id);
	await playing(computer, 0, 10);
	await step(3_000);
	computer.media.pauseCurrent();
	await step(3_000);
	const grant = computer.fetchFn.getMockImplementation()!, place = computer.media.audio!.currentTime;
	computer.fetchFn.mockImplementation(async (path, init) => String(path) === '/v1/plays'
		? Response.json({ code: 'forbidden', message: 'Forbidden', retryable: false }, { status: 403 }) : grant(path, init));
	pick(computer, 4);
	for (let at = 0; at < 3_000; at += 50) await step();
	expect([computer.playing(), computer.connect.moving, computer.ids()[0], computer.media.audio!.currentTime]).toEqual([false, false, edition(1), place]);
	computer.fetchFn.mockImplementation(grant);
	pick(computer, 4);
	for (let at = 0; at < 1_000; at += 50) await step();
	expect([computer.playing(), computer.ids()[0]]).toEqual([true, edition(5)]);
});

const refusals = [403, 503, 'no answer'] as const;
for (const press of ['a row', 'Play', 'Play here', 'Play after sending it away'] as const) for (const refusal of refusals) test(`${press}, refused by the API, leaves the other device playing (${refusal})`, async () => {
	const { computer, phone, step, until, watch, seen, peer } = owned();
	await playing(computer, 0, 10);
	if (press === 'Play after sending it away') {
		await until(() => !!peer(computer, phone));
		void computer.connect.transferTo(peer(computer, phone));
		await until(() => phone.playing() && !computer.connect.moving);
	} else {
		computer.media.pauseCurrent();
		await playing(phone, 3, 5);
	}
	await until(() => computer.connect.remote?.device_id === phone.id);
	const own = computer.fetchFn.getMockImplementation()!, stops = vi.spyOn(phone.media.audio!, 'pause'), place = phone.media.audio!.currentTime;
	computer.fetchFn.mockImplementation(async (path, init) => {
		// The computer's own play is over, so every one of these presses needs a new one.
		if (String(path) !== '/v1/plays' || JSON.parse(String(init?.body)).play_id) return own(path, init);
		if (refusal === 'no answer') throw new TypeError('Failed to fetch');
		return Response.json({ code: 'refused', message: 'Refused', retryable: refusal === 503 }, { status: refusal });
	});
	const act = () => press === 'a row' ? pick(computer, 4) : void (press === 'Play here' ? computer.connect.playHereFromRemote() : computer.media.playCurrent());
	act();
	for (let at = 0; at < 8_000; at += 50) await step();
	expect([phone.playing(), stops.mock.calls.length, computer.playing(), computer.connect.moving]).toEqual([true, 0, false, false]);
	expect(phone.media.audio!.currentTime).toBeGreaterThan(place + 7);
	expect([computer.player.queueAnnouncement.text, computer.ids()[0]]).toEqual(['Could not start playback.', edition(1)]);
	computer.fetchFn.mockImplementation(own);
	watch();
	act();
	for (let at = 0; at < 8_000; at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing()]).toEqual([0, false, true]);
	expect(computer.ids()[0]).toBe(press === 'a row' ? edition(5) : press === 'Play here' ? edition(4) : edition(1));
});

for (const refusal of refusals) test(`a song sent to another device that may not start there plays on here (${refusal})`, async () => {
	const { computer, phone, step, until, peer } = owned();
	await playing(computer, 0, 10);
	await until(() => !!peer(computer, phone));
	const own = computer.fetchFn.getMockImplementation()!, stops = vi.spyOn(computer.media.audio!, 'pause');
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) !== '/v1/plays' || JSON.parse(String(init?.body)).play_id) return own(path, init);
		if (refusal === 'no answer') throw new TypeError('Failed to fetch');
		return Response.json({ code: 'refused', message: 'Refused', retryable: refusal === 503 }, { status: refusal });
	});
	void computer.connect.transferTo(peer(computer, phone));
	for (let at = 0; at < 8_000; at += 50) await step();
	expect([computer.playing(), stops.mock.calls.length, phone.playing(), computer.connect.moving]).toEqual([true, 0, false, false]);
	expect(computer.media.audio!.currentTime).toBeGreaterThan(17);
	expect(computer.player.queueAnnouncement.text).toBe('Could not move playback.');
	computer.fetchFn.mockImplementation(own);
	void computer.connect.transferTo(peer(computer, phone));
	await until(phone.playing);
	expect([computer.playing(), phone.ids()[0]]).toEqual([false, edition(1)]);
});

// The API leaves a page of another release out of the list, even as the holder, and still tells it to stop. Unless it is an
// older API, it says how long ago that page last reported that it plays.
function unseen({ server, computer, phone }: ReturnType<typeof owned>, says = true) {
	const handle = server.handle.bind(server);
	server.handle = (device, path, body, ...rest) => {
		server.holder = undefined;
		const reply = handle(device, path, body, ...rest);
		if (device !== computer.id || path !== '/v1/me/devices/sync' || !reply.ok) return reply;
		return new Response(new ReadableStream({ start: async (out) => {
			const said = await reply.json(), other = said.devices.find((row: MemberDevice) => row.device_id === phone.id);
			out.enqueue(new TextEncoder().encode(JSON.stringify({ ...said, devices: said.devices.filter((row: MemberDevice) => row.is_self),
				...(says && other?.state && !other.state.paused && { older_ago_ms: other.seen_ago_ms }) })));
			out.close();
		} }), { headers: { 'content-type': 'application/json' } });
	};
}

for (const [how, says] of [['left', true], ['left', false], ['paused', true]] as const) test(`a page that was ${how} leaves a player that it cannot see playing, since its own play is over (API tells of it: ${says})`, async () => {
	const rig = owned();
	const { computer, phone, step, until, watch, seen } = rig;
	await playing(computer, 0, 10);
	await until(() => computer.connect.others.length > 0);
	unseen(rig, says);
	if (how === 'left') computer.window.dispatchEvent(new Event('pagehide'));
	else computer.media.pauseCurrent();
	await playing(phone, 3, 5);
	for (let at = 0; at < 5_000; at += 50) await step();
	if (how === 'left') computer.window.dispatchEvent(new Event('pageshow'));
	await step(1_000);
	watch();
	void computer.media.playCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing(), computer.connect.moving]).toEqual([0, true, false, false]);
	expect(computer.player.queueAnnouncement.text).toBe('Could not start playback.');
});

for (const [press, reach] of [['a row', 'in reach'], ['a row', 'gone'], ['Play', 'in reach'], ['Play', 'gone'], ['Play on a paused song', 'in reach']] as const) {
	test(`${press} beside an older page that plays (${reach})`, async () => {
		const rig = owned();
		const { server, computer, phone, step, until, watch, seen } = rig;
		unseen(rig);
		await playing(phone, 3, 5);
		if (press === 'Play on a paused song') {
			phone.media.pauseCurrent();
			await playing(computer, 0, 10);
			computer.media.pauseCurrent();
			// An older page plays on from what it has loaded without asking anyone, so the computer still holds the play.
			await phone.media.audio!.play();
		} else {
			computer.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
			computer.player.replaceQueue({ tracks: QUEUE, currentIndex: 0 });
		}
		for (let at = 0; at < 5_000; at += 50) await step();
		if (reach === 'gone') {
			phone.media.pauseCurrent();
			server.offline.add(phone.id);
		}
		watch();
		const began = Date.now();
		if (press === 'a row') pick(computer, 4);
		else void computer.media.playCurrent();
		await until(computer.playing);
		expect([seen.both, phone.playing(), computer.ids()[0]]).toEqual([0, false, edition(press === 'a row' ? 5 : 1)]);
		// A page that no longer answers holds the start up for as long as it may still sound, and not for good.
		expect(Date.now() - began > 40_000).toBe(reach === 'gone');
		expect(Date.now() - began).toBeLessThan(50_000);
	});
}

test('one Play is enough on a device that started without a lost one, once that one is back and playing', async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	await playing(phone, 3, 5);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	pick(computer, 4);
	await until(computer.playing);
	computer.media.pauseCurrent();
	server.offline.delete(phone.id);
	await step(3_000);
	// The computer does not hear of that start, and only its own play tells it.
	server.offline.add(computer.id);
	pick(phone, 9);
	await until(phone.playing);
	server.offline.delete(computer.id);
	watch();
	void computer.media.playCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing(), computer.ids()[0]]).toEqual([0, false, true, edition(5)]);
});

test('the last press counts while the API is still being asked', async () => {
	const { computer, phone, step, until, watch, seen } = owned();
	await playing(computer, 0, 10);
	computer.media.pauseCurrent();
	await playing(phone, 3, 5);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const own = computer.fetchFn.getMockImplementation()!;
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') await new Promise((done) => setTimeout(done, 500));
		return String(init?.body).includes(edition(10)) ? Response.json({ code: 'not_found', message: 'Not found', retryable: false }, { status: 404 }) : own(path, init);
	});
	const stops = vi.spyOn(phone.media.audio!, 'pause');
	for (const first of [() => pick(computer, 4), () => void computer.media.playCurrent()]) {
		first();
		await step(100);
		pick(computer, 9);
		for (let at = 0; at < 6_000; at += 50) await step();
		expect([phone.playing(), stops.mock.calls.length, computer.playing(), computer.ids()[0]]).toEqual([true, 0, false, edition(1)]);
	}
	watch();
	void computer.media.playCurrent();
	await step(100);
	pick(computer, 4);
	for (let at = 0; at < 8_000; at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing(), computer.ids()[0]]).toEqual([0, false, true, edition(5)]);
});

test('a row still plays on an API that cannot be asked beforehand', async () => {
	const { computer, phone, step, until, watch, seen } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const grant = computer.fetchFn.getMockImplementation()!;
	computer.fetchFn.mockImplementation(async (path, init) => String(init?.body).includes('"check"')
		? Response.json({ code: 'invalid_request', message: 'Invalid request', retryable: false }, { status: 400 }) : grant(path, init));
	watch();
	pick(computer, 4);
	for (let at = 0; at < 8_000; at += 50) await step();
	expect([seen.both, phone.playing(), computer.playing(), approvals(computer)]).toEqual([0, false, true, 1]);
});

test('a row pressed while Play here is under way is what plays', async () => {
	const { computer, phone, step, until, watch, seen } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	watch();
	void computer.connect.playHereFromRemote();
	await step(100);
	pick(computer, 21);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, computer.playing(), phone.playing(), approvals(computer), computer.connect.moving]).toEqual([0, true, false, 1, false]);
	expect(computer.ids().slice(0, 5)).toEqual(QUEUE.slice(21).map(({ id }) => id));
});

test('a row plays although the reply that carried its start was lost', async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	await playing(phone, 0, 10);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const handle = server.handle.bind(server);
	let lost = false;
	server.handle = (device, path, ...rest) => {
		const waiting = server.handoff?.delivered === false, reply = handle(device, path, ...rest);
		if (lost || !waiting || !server.handoff?.delivered) return reply;
		lost = true;
		throw new TypeError('Failed to fetch');
	};
	watch();
	pick(computer, 4);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([lost, seen.both, computer.playing(), approvals(computer), computer.connect.moving]).toEqual([true, 0, true, 1, false]);
});

test('Play and a row still sound here while the devices service answers with errors', async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(phone, 3, 5);
	phone.media.pauseCurrent();
	await playing(computer, 0, 10);
	computer.media.pauseCurrent();
	await until(() => !!computer.connect.others.length && !computer.playing());
	await step(3_000);
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...rest) => path.startsWith('/v1/me/devices') ? new Response(null, { status: 503 }) : handle(device, path, ...rest);
	const before = approvals(computer);
	void computer.media.playCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([computer.playing(), computer.connect.moving, approvals(computer) - before]).toEqual([true, false, 0]);
	// The same on a page that the browser brings back.
	computer.window.dispatchEvent(new Event('pagehide'));
	computer.window.dispatchEvent(new Event('pageshow'));
	void computer.media.playCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([computer.playing(), computer.connect.moving, approvals(computer) - before]).toEqual([true, false, 0]);
	computer.media.pauseCurrent();
	pick(computer, 4);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([computer.playing(), computer.connect.moving, approvals(computer) - before, computer.ids()[0]]).toEqual([true, false, 1, edition(5)]);
});

for (const reverse of [false, true]) test(`a page that the browser brings back asks before it plays on (reverse ${reverse})`, async () => {
	const rig = owned();
	const { server, step, until, watch, seen } = rig;
	const [a, b] = reverse ? [rig.phone, rig.computer] : [rig.computer, rig.phone];
	await playing(b, 3, 5);
	await playing(a, 0, 10);
	b.media.pauseCurrent();
	await until(() => !!b.connect.remote && !!a.connect.others.length);
	watch();
	void b.media.playCurrent();
	await step(100);
	a.window.dispatchEvent(new Event('pagehide'));
	expect(a.playing()).toBe(false);
	// Only its goodbye gets out. It is back before anything else has run there, and its connection takes a while longer.
	const handle = server.handle.bind(server), back = Date.now() + 2_000;
	server.handle = (device, path, body, method) => { if (device === a.id && method !== 'DELETE' && Date.now() < back) throw new TypeError('Failed to fetch'); return handle(device, path, body, method); };
	a.window.dispatchEvent(new Event('pageshow'));
	void a.media.playCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, rig.sounding().filter(Boolean).length]).toEqual([0, 1]);
});

for (const reverse of [false, true]) for (const lands of ['while the other one waits', 'before the press'] as const) for (const down of ['', 'it started without device sync, ', 'device sync never works again, ', 'device sync hangs, ', 'device sync hangs, it picked a row, '] as const)
	test(`a page that is back and plays holds up a row pressed elsewhere although its goodbye arrives only now (${lands}, ${down}reverse ${reverse})`, async () => {
		const rig = owned();
		const { server, step, until, watch, seen } = rig;
		const [a, b] = reverse ? [rig.phone, rig.computer] : [rig.computer, rig.phone];
		await playing(a, 0, 10);
		await until(() => b.connect.remote?.device_id === a.id);
		await step(3_000);
		const handle = server.handle.bind(server);
		let goodbye: (() => void) | undefined, failing = !!down, hears = 0;
		server.handle = (device, path, body, method) => {
			const answer = () => handle(device, path, body, method);
			if (method === 'DELETE') return new Promise((done) => { goodbye = () => done(answer()); }) as never;
			if (device === a.id && Date.now() < hears) return new Promise((done) => setTimeout(() => done(answer()), hears - Date.now())) as never;
			if (!failing || device !== a.id) return answer();
			return down.includes('hangs') ? new Promise(() => {}) as never : new Response(null, { status: 503 });
		};
		a.window.dispatchEvent(new Event('pagehide'));
		await step(500);
		a.window.dispatchEvent(new Event('pageshow'));
		const before = approvals(a);
		const picks = down.includes('picked');
		if (picks) pick(a, 5);
		else void a.media.playCurrent();
		await until(() => a.playing() && !a.connect.moving);
		const pauses = a.media.pauses;
		failing = !!down && !down.includes('started');
		if (!down.includes('hangs')) for (let at = 0; at < 20_000; at += 50) await step();
		watch();
		expect([a.playing(), a.media.pauses]).toEqual([true, pauses]);
		const seq = server.handoff?.seq ?? 0;
		if (lands === 'before the press') goodbye!();
		// Its network is slow by now, so it hears of the press a little later.
		hears = Date.now() + 1_500;
		pick(b, 21);
		await until(() => (server.handoff?.seq ?? 0) > seq);
		goodbye!();
		for (let at = 0; at < (down.includes('hangs') ? 60_000 : 15_000); at += 50) await step();
		expect([seen.both, a.playing(), b.playing(), b.connect.moving, approvals(a) - before]).toEqual([0, false, true, false, picks ? 1 : 0]);
	});

test('a page that closes before it heard of the row pressed elsewhere does not hold it up', async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	await playing(computer, 0, 10);
	await until(() => phone.connect.remote?.device_id === computer.id);
	await step(3_000);
	watch();
	const seq = server.handoff?.seq ?? 0, at = Date.now();
	pick(phone, 21);
	await until(() => (server.handoff?.seq ?? 0) > seq);
	computer.window.dispatchEvent(new Event('pagehide'));
	await until(phone.playing);
	expect([seen.both, Date.now() - at < 3_000]).toEqual([0, true]);
});

for (const first of ['loading', 'about to start']) test(`Play on a page that is back takes its turn from a device that still loads its song (first seen ${first})`, async () => {
	const { server, computer, phone, until, step, watch, seen, sounding } = owned();
	await playing(computer, 0, 10);
	await until(() => !!computer.connect.others.length && phone.connect.remote?.device_id === computer.id);
	const grant = phone.fetchFn.getMockImplementation()!;
	phone.fetchFn.mockImplementation(async (...ask) => {
		const reply = await grant(...ask);
		await new Promise((done) => setTimeout(done, 1_500));
		return reply;
	});
	computer.window.dispatchEvent(new Event('pagehide'));
	watch();
	pick(phone, 4);
	await until(() => first === 'loading' ? server.holder === phone.id : server.handoff?.destination === phone.id);
	// The checks of the page that is back are slow, on the way in or on the way out.
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...rest) => {
		if (device !== computer.id || path !== '/v1/me/devices/sync') return handle(device, path, ...rest);
		const early = first === 'loading' ? undefined : handle(device, path, ...rest);
		return new Promise((done) => setTimeout(() => done(early ?? handle(device, path, ...rest)), 500)) as never;
	};
	computer.window.dispatchEvent(new Event('pageshow'));
	void computer.media.playCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([seen.both, sounding(), computer.connect.moving, seen.from.get(computer.id)]).toEqual([0, [true, false], false, expect.closeTo(10, 0)]);
});

for (const [press, had, saw, again] of [['Play', 'sent it', 'leave', 'there'], ['Play', 'was stopped', 'leave', 'there'], ['sent there', 'sent it', 'leave', 'there'],
	['Play', 'sent it', 'pause', 'there'], ['sent there', 'sent it', 'pause', 'there'], ['sent there', 'sent it', 'pause', 'from the start'], ['Play', 'sent it', 'pause', 'on a slow network']] as const)
	for (const fails of [false, true]) test(`a page that saw the other one ${saw}, and not play again ${again}, ${fails ? 'gives the music back when its start fails' : 'takes the music'} (${press}, it ${had})`, async () => {
		const { server, computer, phone, peer, step, until, watch, seen, sounding } = owned();
		server.aloneMs = 15_000;
		await playing(phone, 4, 40);
		await until(() => !!peer(phone, computer));
		if (had === 'sent it') void phone.connect.transferTo(peer(phone, computer));
		else pick(computer, 9);
		await until(() => computer.playing() && !phone.connect.moving);
		await step(3_000);
		if (saw === 'pause') computer.media.pauseCurrent();
		else computer.window.dispatchEvent(new Event('pagehide'));
		await until(() => saw === 'pause' ? !!peer(phone, computer)?.state?.paused : !phone.connect.others.length);
		if (saw === 'leave') await step(1_500);
		computer.window.dispatchEvent(new Event('pageshow'));
		if (again === 'from the start') computer.media.audio!.currentTime = 0;
		const handle = server.handle.bind(server);
		if (again === 'on a slow network') server.handle = (device, path, ...rest) => device === computer.id && path.endsWith('/sync')
			? new Promise((done) => setTimeout(() => done(handle(device, path, ...rest)), 4_000)) as never : handle(device, path, ...rest);
		void computer.media.playCurrent();
		if (again === 'on a slow network') await until(() => !phone.connect.moving && computer.connect.moving).then(() => step(3_000));
		else await until(computer.playing).then(() => step(200));
		const grant = phone.fetchFn.getMockImplementation()!;
		phone.fetchFn.mockImplementation(async (path, init) => fails && !JSON.parse(String(init?.body)).check
			? Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }) : grant(path, init));
		expect(peer(phone, computer)?.state?.paused).toBe(saw === 'pause' || undefined);
		watch();
		void (press === 'Play' ? phone.media.playCurrent() : computer.connect.transferTo(peer(computer, phone)));
		for (let at = 0; at < 20_000; at += 50) await step();
		expect([seen.both, sounding(), phone.connect.moving, seen.from.has(phone.id)]).toEqual([0, [fails, !fails], false, !fails]);
	});

test('music from a player that this page did not see goes back there when its start fails, not to an earlier player', async () => {
	const { server, computer, phone, join, peer, step, until } = owned();
	const tablet = join();
	server.aloneMs = 15_000;
	await playing(phone, 4, 40);
	await until(() => phone.connect.others.length === 2);
	void phone.connect.transferTo(peer(phone, computer));
	await until(() => computer.playing() && !phone.connect.moving);
	await step(3_000);
	for (const page of [computer, tablet]) page.window.dispatchEvent(new Event('pagehide'));
	await until(() => !phone.connect.others.length);
	for (const page of [computer, tablet]) { page.window.dispatchEvent(new Event('pageshow')); await step(300); }
	await playing(tablet, 12, 30);
	await until(() => !!peer(tablet, phone));
	const grant = phone.fetchFn.getMockImplementation()!;
	phone.fetchFn.mockImplementation(async (path, init) => JSON.parse(String(init?.body)).check ? grant(path, init)
		: Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }));
	void tablet.connect.transferTo(peer(tablet, phone));
	for (let at = 0; at < 20_000; at += 50) await step();
	expect([computer.playing(), phone.playing(), tablet.playing()]).toEqual([false, false, true]);
});

test('a page that starts again after it left gets the music back when a start elsewhere fails, whoever played earlier', async () => {
	const { server, computer, phone, peer, step, until, sounding } = owned();
	await playing(phone, 4, 40);
	await until(() => !!peer(phone, computer));
	pick(computer, 9);
	await until(() => computer.playing() && !!phone.connect.remote);
	await step(3_000);
	computer.window.dispatchEvent(new Event('pagehide'));
	await until(() => !phone.connect.others.length);
	computer.window.dispatchEvent(new Event('pageshow'));
	await until(() => !!peer(phone, computer));
	// Its start is on the way for so long that the phone hears of the move, and not yet of any sound.
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...rest) => device === computer.id && path.endsWith('/sync')
		? new Promise((done) => setTimeout(() => done(handle(device, path, ...rest)), 4_000)) as never : handle(device, path, ...rest);
	void computer.media.playCurrent();
	await until(() => computer.connect.moving);
	await step(3_000);
	const grant = phone.fetchFn.getMockImplementation()!;
	phone.fetchFn.mockImplementation(async (path, init) => JSON.parse(String(init?.body)).check ? grant(path, init)
		: Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }));
	void phone.connect.playHereFromRemote();
	for (let at = 0; at < 20_000; at += 50) await step();
	expect(sounding()).toEqual([true, false]);
});

const unavailable = () => Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 });
/** Only its starts fail: a check still passes. */
function failStarts({ fetchFn }: ReturnType<typeof devices>['computer']) {
	const grant = fetchFn.getMockImplementation()!;
	fetchFn.mockImplementation(async (path, init) => JSON.parse(String(init?.body)).check ? grant(path, init) : unavailable());
	return () => fetchFn.mockImplementation(grant);
}

for (const press of ['sent back', 'a row'] as const) test(`music that has just moved goes back where it moved to when the next start fails (${press})`, async () => {
	const { computer, phone, peer, step, until, sounding } = owned();
	await playing(phone, 4, 40);
	await until(() => !!peer(computer, phone));
	pick(computer, 9);
	await until(computer.playing);
	await step(200);
	// The phone has not heard yet that the computer plays.
	failStarts(phone);
	if (press === 'a row') pick(phone, 12);
	else void computer.connect.transferTo(peer(computer, phone));
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([sounding(), computer.ids()[0]]).toEqual([[true, false], edition(10)]);
});

test('a page that was away while the music moved gives it back to the player that had it last', async () => {
	const { server, computer, phone, join, peer, step, until } = owned();
	const tablet = join();
	await playing(phone, 4, 40);
	await until(() => tablet.connect.remote?.device_id === phone.id);
	server.offline.add(tablet.id);
	void phone.connect.transferTo(peer(phone, computer));
	await until(() => computer.playing() && !phone.connect.moving);
	await step(5_000);
	failStarts(tablet);
	void computer.connect.transferTo(peer(computer, tablet));
	await until(() => !computer.playing());
	server.offline.delete(tablet.id);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([computer.playing(), phone.playing(), tablet.playing()]).toEqual([true, false, false]);
});

test('a row whose first start failed plays once the lost player that it took over from is back', async () => {
	const { server, computer, phone, step, until, sounding } = owned();
	server.aloneMs = 15_000;
	await playing(phone, 4, 40);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	for (let at = 0; at < 20_000; at += 50) await step();
	const mend = failStarts(computer);
	pick(computer, 9);
	for (let at = 0; at < 24_800; at += 50) await step();
	mend();
	server.offline.delete(phone.id);
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([sounding(), computer.ids()[0]]).toEqual([[true, false], edition(10)]);
});

test('a row whose start failed on a page that came back plays once a player that nobody could hear is back', async () => {
	const { server, computer, phone, step, until, sounding } = owned();
	server.aloneMs = 15_000;
	const wait = async (ms: number) => { for (let at = 0; at < ms; at += 50) await step(); };
	pick(computer, 4);
	await until(computer.playing);
	computer.window.dispatchEvent(new Event('pagehide'));
	pick(phone, 3);
	await until(phone.playing);
	await wait(3_000);
	server.offline.add(phone.id);
	await wait(34_000);
	computer.window.dispatchEvent(new Event('pageshow'));
	await wait(15_000);
	const mend = failStarts(computer);
	pick(computer, 14);
	await wait(3_000);
	mend();
	server.offline.delete(phone.id);
	await wait(10_000);
	expect([sounding(), computer.ids()[0]]).toEqual([[true, false], edition(15)]);
});

for (const lost of [2_000, 25_000]) test(`Play here takes the order of a player that was lost ${lost / 1_000} s before, once that one has gone silent`, async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	await playing(phone, 4, 40);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	const since = Date.now();
	for (let at = 0; at < lost; at += 50) await step();
	watch();
	void computer.connect.playHereFromRemote();
	await until(computer.playing);
	await step();
	expect([seen.both, phone.playing(), computer.connect.moving]).toEqual([0, false, false]);
	expect(Date.now() - since).toBeLessThan(48_000);
	expect(computer.ids()).toEqual(QUEUE.slice(4).map(({ id }) => id));
});

test('Play here gives up on a start whose reply does not arrive, and Play on the player that has the music goes on there', async () => {
	const { server, computer, phone, step, until, sounding } = owned();
	await playing(phone, 4, 40);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const handle = server.handle.bind(server);
	let late = false;
	server.handle = (device, path, ...rest) => {
		const reply = handle(device, path, ...rest);
		if (late || device !== computer.id || !server.handoff?.delivered) return reply;
		late = true;
		return new Promise((done) => setTimeout(() => done(reply), 38_000)) as never;
	};
	void computer.connect.playHereFromRemote();
	for (let at = 0; at < 34_000; at += 50) await step();
	if (!phone.playing()) void phone.media.playCurrent();
	for (let at = 0; at < 16_000; at += 50) await step();
	expect([late, sounding(), approvals(computer), approvals(phone)]).toEqual([true, [false, true], 0, 1]);
});

test('the first Play on a page starts at once when the player that it knew is off the list', async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	computer.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
	computer.player.replaceQueue({ tracks: QUEUE, currentIndex: 9 });
	await until(() => phone.connect.others.length > 0);
	pick(phone, 4);
	await until(() => phone.playing() && computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	for (let at = 0; at < 50_000; at += 50) await step();
	watch();
	const asked = Date.now();
	void computer.media.playCurrent();
	await until(computer.playing);
	await step();
	expect([seen.both, seen.unleased, approvals(computer), computer.ids()[0], Date.now() - asked < 5_000]).toEqual([0, 0, 1, edition(10), true]);
});

// The start route is another one than device sync, and only one of the two may fail.
for (const known of [true, false]) for (const press of ['a row', 'Play', 'Play again']) for (const stops of [true, false]) {
	// An older API cannot say that another device has taken this play.
	if (press === 'Play again' && !known && !stops) continue;
	test(`${press} plays on a page that device sync does not answer, ${stops ? 'after' : 'and an older API cannot tell'} the other player ${known ? 'it knows' : 'whose start it missed'} stopped`, async () => {
		const { server, computer, phone, step, until, watch, seen, sounding } = owned();
		Object.assign(server, { aloneMs: 15_000, stops, solos: stops });
		const handle = server.handle.bind(server);
		let down = false;
		server.handle = (device, ...rest) => { if (down && device === computer.id) return unavailable(); return handle(device, ...rest); };
		computer.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
		computer.player.replaceQueue({ tracks: QUEUE, currentIndex: 9 });
		if (press === 'Play again') {
			await playing(computer, 9, 12);
			computer.media.pauseCurrent();
			await step(1_000);
		}
		await until(() => phone.connect.others.length > 0);
		down = !known;
		pick(phone, 4);
		await until(phone.playing);
		for (let at = 0; at < (known ? 5_000 : 20_000); at += 50) await step();
		down = true;
		// A page that was away has to list itself before the API can hand it the music.
		if (press === 'a row') for (const event of ['pagehide', 'pageshow']) computer.window.dispatchEvent(new Event(event));
		watch();
		const asked = Date.now();
		if (press === 'a row') pick(computer, 9);
		else void computer.media.playCurrent();
		await until(computer.playing);
		const waited = Date.now() - asked;
		await step(3_000);
		expect([sounding(), approvals(computer), computer.ids()[0]]).toEqual([[true, !stops], press === 'Play again' ? 2 : 1, edition(10)]);
		if (stops) {
			if (press === 'Play again') expect(seen.from.get(computer.id)).toBeCloseTo(12, 0);
			expect([seen.both, waited < (known ? 13_000 : 25_000)]).toEqual([0, true]);
		} else expect(waited > 40_000).toBe(known);
		// It takes its place once its syncs are answered again, and the move that it hears of only then is the older one.
		down = false;
		for (let at = 0; at < 32_000; at += 50) await step();
		expect([sounding(), phone.connect.remote?.device_id]).toEqual([[true, false], computer.id]);
	});
}

test('a row that may not start says so and stops nobody while device sync fails', async () => {
	const { server, computer, phone, step, until } = owned();
	Object.assign(server, { stops: true });
	await playing(phone, 4, 40);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const handle = server.handle.bind(server);
	server.handle = (device, ...rest) => device === computer.id ? unavailable() : handle(device, ...rest);
	computer.fetchFn.mockImplementation(async (_, init) => JSON.parse(String(init?.body)).stop_others ? new Response(null, { status: 404 }) : Response.json({}));
	pick(computer, 9);
	for (let at = 0; at < 20_000; at += 50) await step();
	expect([computer.playing(), phone.playing(), computer.player.queueAnnouncement.text]).toEqual([false, true, 'Could not start playback.']);
});

test('a row that waits while device sync fails asks there again once it answers', async () => {
	const { server, computer, phone, step, until, watch, seen } = owned();
	Object.assign(server, { stops: true });
	await playing(phone, 4, 40);
	await until(() => computer.connect.remote?.device_id === phone.id);
	server.offline.add(phone.id);
	const handle = server.handle.bind(server);
	let down = true;
	server.handle = (device, ...rest) => down && device === computer.id ? unavailable() : handle(device, ...rest);
	watch();
	pick(computer, 9);
	for (let at = 0; at < 20_000; at += 50) await step();
	down = false;
	await until(computer.playing);
	const asked = computer.fetchFn.mock.calls.filter(([, init]) => String(init?.body).includes('stop_others')).length;
	expect([seen.both, server.handoff?.destination, approvals(computer), asked < 20]).toEqual([0, computer.id, 1, true]);
});

test.each(['fails on', 'works again'])('a player that device sync does not answer stops once another one has replaced its play (it %s)', async (then) => {
	const { server, computer, phone, step, until, sounding } = owned();
	Object.assign(server, { aloneMs: 15_000 });
	const handle = server.handle.bind(server);
	let down = false;
	server.handle = (device, ...rest) => { if (down && device === computer.id) return unavailable(); return handle(device, ...rest); };
	await step(3_000);
	down = true;
	pick(computer, 9);
	await until(computer.playing);
	if (then === 'fails on') {
		// No answer on either route is no reason to stop.
		const grant = computer.fetchFn.getMockImplementation()!;
		computer.fetchFn.mockImplementation(async () => { throw new TypeError('Failed to fetch'); });
		for (let at = 0; at < 20_000; at += 50) await step();
		computer.fetchFn.mockImplementation(grant);
	}
	expect(sounding()).toEqual([true, false]);
	pick(phone, 4);
	await until(phone.playing);
	if (then === 'works again') down = false;
	for (let at = 0; at < 16_000; at += 50) await step();
	expect(sounding()).toEqual([false, true]);
	down = false;
	for (let at = 0; at < 20_000; at += 50) await step();
	expect([sounding(), approvals(computer), approvals(phone)]).toEqual([[false, true], 1, 1]);
});

// Only one of the two pages has device sync. The other one says over the start route that it plays, hears there that it has to stop, and says when it has.
for (const known of [true, false]) for (const lost of [undefined, 'the answer that asks it to stop', 'the report that it has']) {
	test(`a row waits for a player that device sync does not answer (${known ? 'listed before' : 'never listed'}, ${lost ? `${lost} is lost` : 'nothing lost'})`, async () => {
		const { server, computer, phone, step, until, watch, seen, sounding } = owned();
		server.aloneMs = 15_000;
		const handle = server.handle.bind(server);
		let down = !known;
		server.handle = (device, ...rest) => { if (down && device === computer.id) return unavailable(); return handle(device, ...rest); };
		await playing(phone, 4, 40);
		if (known) await until(() => computer.connect.others.length > 0);
		else await step(3_000);
		down = true;
		pick(computer, 9);
		await until(computer.playing);
		await step(6_000);
		expect(sounding()).toEqual([true, false]);
		if (lost) {
			const reply = computer.fetchFn.getMockImplementation()!;
			let left = 1;
			computer.fetchFn.mockImplementation(async (path, init) => {
				const { device } = JSON.parse(String(init?.body)), stopped = device?.state.paused, mine = lost.startsWith('the report') ? stopped : device && !stopped;
				if (mine && left && stopped) { left--; throw new TypeError('Failed to fetch'); }
				const answer = await reply(path, init);
				if (mine && left && (await answer.clone().json()).stop) { left--; throw new TypeError('Failed to fetch'); }
				return answer;
			});
		}
		watch();
		const asked = Date.now();
		pick(phone, 14);
		await until(phone.playing);
		expect([seen.both, Date.now() - asked < (known ? 7_000 : 17_000) + (lost ? 6_000 : 0)]).toEqual([0, true]);
		for (let at = 0; at < 20_000; at += 50) await step();
		expect([seen.both, sounding(), approvals(computer), approvals(phone), phone.ids()[0]]).toEqual([0, [false, true], 1, 2, edition(15)]);
		// Its own next press asks the phone to stop, and the pause that it was asked for before does not hold it up.
		watch();
		pick(computer, 2);
		await until(computer.playing);
		for (let at = 0; at < 20_000; at += 50) await step();
		expect([seen.both, sounding(), approvals(computer)]).toEqual([0, [true, false], 2]);
	});
}

test('the music moves on from a player that device sync does not answer, with its queue and its place', async () => {
	const { server, computer, phone, step, until, watch, seen, sounding } = owned();
	await playing(computer, 20, 10);
	await until(() => phone.connect.remote?.device_id === computer.id);
	await step(5_000);
	const handle = server.handle.bind(server);
	server.handle = (device, ...rest) => device === computer.id ? unavailable() : handle(device, ...rest);
	for (let at = 0; at < 60_000; at += 50) await step();
	const left = computer.media.audio!.currentTime;
	watch();
	void phone.connect.playHereFromRemote();
	await until(phone.playing);
	expect([seen.both, sounding(), phone.ids()]).toEqual([0, [false, true], QUEUE.slice(20).map(({ id }) => id)]);
	expect(seen.from.get(phone.id)).toBeGreaterThanOrEqual(left);
	expect(seen.from.get(phone.id)! - left).toBeLessThan(8);
});

test('two pages that device sync does not answer still take turns', async () => {
	const { server, computer, phone, step, until, watch, seen, sounding } = owned();
	const handle = server.handle.bind(server);
	let down = false;
	server.handle = (...args) => down ? unavailable() : handle(...args);
	await playing(computer, 0, 10);
	await until(() => phone.connect.remote?.device_id === computer.id);
	down = true;
	// The start route still answers, so nothing makes it stop.
	for (let at = 0; at < 60_000; at += 50) await step();
	expect(sounding()).toEqual([true, false]);
	watch();
	const asked = Date.now();
	pick(phone, 9);
	await until(phone.playing);
	expect([seen.both, Date.now() - asked < 18_000]).toEqual([0, true]);
	for (let at = 0; at < 20_000; at += 50) await step();
	expect([seen.both, sounding(), approvals(computer), approvals(phone)]).toEqual([0, [false, true], 1, 1]);
});

test('a player that neither route answers any more stops before the API lets another one start', async () => {
	const { server, computer, phone, step, until, watch, seen, sounding } = owned();
	const handle = server.handle.bind(server);
	let down = false;
	server.handle = (device, ...rest) => { if (down && device === computer.id) return unavailable(); return handle(device, ...rest); };
	await until(() => computer.connect.others.length > 0);
	down = true;
	pick(computer, 9);
	await until(computer.playing);
	await step(6_000);
	computer.fetchFn.mockImplementation(async () => { throw new TypeError('Failed to fetch'); });
	watch();
	pick(phone, 4);
	await until(phone.playing);
	for (let at = 0; at < 20_000; at += 50) await step();
	expect([seen.both, sounding()]).toEqual([0, [false, true]]);
});

test('a page that reloads after it took the music asks nobody to play', async () => {
	const { computer, phone, step, until } = owned();
	await playing(computer, 0, 10);
	await until(() => !!phone.connect.remote);
	void phone.connect.playHereFromRemote();
	await until(phone.playing);
	await step(5_000);
	phone.reload();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([computer.playing(), phone.playing(), phone.connect.others.length]).toEqual([false, false, 1]);
});

for (const frozen of [false, true]) test(`a page that left while its last check was on the way plays on when it is back (${frozen ? 'no check of it ends' : 'its answer lands'})`, async () => {
	const { server, computer, phone, step, until } = owned();
	await playing(computer, 0, 10);
	await until(() => !!computer.connect.others.length);
	const handle = server.handle.bind(server);
	let left = false, back = false;
	server.handle = (device, path, ...rest) => {
		const reply = handle(device, path, ...rest);
		if (back || device !== computer.id || path !== '/v1/me/devices/sync') return reply;
		if (!left) computer.window.dispatchEvent(new Event('pagehide'));
		left = true;
		return frozen ? new Promise<never>(() => {}) as never : reply;
	};
	await until(() => left);
	// Leaving paused it, and that is news to send.
	computer.connect.changed();
	await step(1_000);
	back = true;
	computer.window.dispatchEvent(new Event('pageshow'));
	void computer.media.playCurrent();
	for (let at = 0; at < 5_000; at += 50) await step();
	expect([computer.playing(), approvals(computer), computer.player.queueAnnouncement.text]).toEqual([true, 1, 'Playing Song 1a.']);
	expect(phone.connect.remote?.device_id).toBe(computer.id);
});

for (const late of [false, true]) test(`a move between two players waits for a third one that plays again (${late ? 'its old pause lands late' : 'its next check is slow'})`, async () => {
	const { server, computer, phone, tick, join, peer } = devices();
	const tablet = join();
	await playing(tablet, 2, 5);
	computer.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
	computer.player.replaceQueue({ tracks: QUEUE, currentIndex: 0 });
	await tick(6_000);
	const handle = server.handle.bind(server);
	let old: (() => void) | undefined, away = false, move = () => {};
	server.handle = (device, path, body, ...rest) => {
		if (device !== tablet.id || path !== '/v1/me/devices/sync') return handle(device, path, body, ...rest);
		if (away || (late && !old && body!.state.paused)) {
			old ??= () => handle(device, path, body, ...rest);
			throw new TypeError('Failed to fetch');
		}
		const reply = handle(device, path, body, ...rest);
		if (late && !body!.state.paused) { old!(); move(); }
		return reply;
	};
	tablet.media.pauseCurrent();
	await tick(4_000);
	// The member moves the computer's own song to the phone while the API still has the tablet as paused. The tablet is then silent for a while.
	let moved = false;
	move = () => {
		if (moved) return;
		moved = away = true;
		setTimeout(() => { away = false; }, 5_000);
		void computer.connect.transferTo(peer(computer, phone));
	};
	void tablet.media.playCurrent();
	for (let i = 0; i < 400 && !tablet.playing(); i++) await tick(10);
	if (!late) move();
	let both = 0;
	for (let at = 0; at < 15_000; at += 50) { await tick(50); if (tablet.playing() && phone.playing()) both++; }
	expect([moved, both, phone.playing(), tablet.playing()]).toEqual([true, 0, true, false]);
});

for (const how of ['sent', 'taken'] as const) test(`Play works again soon after the other player was paused as it started (${how})`, async () => {
	const { server, computer, phone, step, until, watch, seen, peer } = owned();
	await playing(computer, 0, 10);
	await until(() => phone.connect.remote?.device_id === computer.id && !!peer(computer, phone));
	// The computer never sees the phone start or play.
	const handle = server.handle.bind(server);
	let missed = true;
	server.handle = (device, ...rest) => { if (missed && device === computer.id && server.handoff?.delivered) throw new TypeError('Failed to fetch'); return handle(device, ...rest); };
	void (how === 'sent' ? computer.connect.transferTo(peer(computer, phone)) : phone.connect.playHereFromRemote());
	await until(phone.playing);
	phone.media.pauseCurrent();
	await step(1_000);
	missed = false;
	watch();
	for (let at = 0; at < 3_000; at += 50) await step();
	expect(computer.connect.moving).toBe(false);
	void computer.media.playCurrent();
	for (let at = 0; at < 6_000; at += 50) await step();
	expect([seen.both, computer.playing(), phone.playing(), computer.ids()]).toEqual([0, true, false, QUEUE.map(({ id }) => id)]);
});

// The computer is paused at 10 s when the member plays something on the phone, which takes their playback over. Play on
// the computer then starts it again only once the phone has stopped, from where the computer paused.
for (const { grantMs, commandMs } of [{ grantMs: 0, commandMs: 0 }, { grantMs: 700, commandMs: 0 }, { grantMs: 0, commandMs: 600 }]) {
	test(`Play on a paused tab whose playback a phone took over stops the phone first, grants taking ${grantMs} ms, moves ${commandMs} ms`, async () => {
		const rig = owned();
		const { server, computer, phone, delay, step, until, watch, seen } = rig;
		await playing(computer, 0, 10);
		computer.media.pauseCurrent();
		await playing(phone, 3, 5);
		await until(() => computer.connect.remote?.device_id === phone.id && !!phone.connect.others.length);
		Object.assign(delay, { grantMs });
		server.commandMs = commandMs;
		watch();
		void computer.media.playCurrent();
		for (let at = 0; at < 40_000; at += 50) await step();
		expect([seen.both, seen.unleased, rig.sounding(), rig.holder]).toEqual([0, 0, [true, false], computer.id]);
		expect(seen.from.get(computer.id)).toBeCloseTo(10, 0);
		expect(computer.ids()[0]).toBe(QUEUE[0]!.id);
		await until(() => phone.connect.remote?.device_id === computer.id && phone.connect.remote.state?.paused === false);
	});
}

test('Play on a phone whose track ran out after the computer took its playback starts that track again here, alone', async () => {
	const rig = owned();
	const { computer, phone, step, until, watch, seen } = rig;
	await playing(phone, 0, 100);
	// Out of reach, so the phone does not hear of the computer's start. Its own track plays out; its next one is refused.
	rig.server.offline.add(phone.id);
	await playing(computer, 3, 5);
	phone.media.audio!.currentTime = 118;
	await until(() => !!phone.media.audio?.ended && !rig.sounding()[1]);
	rig.server.offline.delete(phone.id);
	await until(() => phone.connect.remote?.device_id === computer.id);
	watch();
	void phone.media.playCurrent();
	for (let at = 0; at < 40_000; at += 50) await step();
	expect([seen.both, seen.unleased, rig.sounding(), rig.holder]).toEqual([0, 0, [false, true], phone.id]);
	expect(seen.from.get(phone.id)).toBe(0);
	await until(() => computer.connect.remote?.device_id === phone.id && computer.connect.remote.state?.paused === false);
});

test('Play on a paused tab that still holds the playback resumes it where it paused', async () => {
	const rig = owned();
	const { computer, step, watch, seen } = rig;
	await playing(computer, 0, 10);
	computer.media.pauseCurrent();
	await step(5_000);
	watch();
	void computer.media.playCurrent();
	for (let at = 0; at < 2_000; at += 50) await step();
	expect([seen.both, seen.unleased, rig.sounding(), seen.from.get(computer.id)]).toEqual([0, 0, [true, false], 10]);
});

test('Play on a paused tab while the phone that took over is out of reach starts nothing, says so, and works once it is back', async () => {
	const rig = owned();
	const { server, computer, phone, step, until, watch, seen } = rig;
	await playing(computer, 0, 10);
	computer.media.pauseCurrent();
	await playing(phone, 3, 5);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const announce = vi.spyOn(computer.player, 'announceQueue');
	server.offline.add(phone.id);
	watch();
	void computer.media.playCurrent();
	for (let at = 0; at < 40_000; at += 50) await step();
	expect([seen.both, seen.unleased, rig.sounding()]).toEqual([0, 0, [false, true]]);
	expect(announce).toHaveBeenCalledWith(expect.stringMatching(/^Could not reach /), true);
	expect(computer.playing()).toBe(false);
	server.offline.delete(phone.id);
	await until(() => computer.connect.remote?.device_id === phone.id);
	void computer.media.playCurrent();
	for (let at = 0; at < 40_000; at += 50) await step();
	expect([seen.both, seen.unleased, rig.sounding(), rig.holder]).toEqual([0, 0, [true, false], computer.id]);
});

test('Play on the computer after it moved playback to the phone brings the phone\'s playback back, alone', async () => {
	const rig = owned();
	const { computer, phone, peer, step, until, watch, seen } = rig;
	await playing(computer, 0, 10);
	await until(() => !!peer(computer, phone));
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => phone.playing() && phone.ids().length === QUEUE.length && !computer.connect.moving);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const place = phone.media.audio!.currentTime;
	watch();
	void computer.media.playCurrent();
	for (let at = 0; at < 40_000; at += 50) await step();
	expect([seen.both, seen.unleased, rig.sounding(), rig.holder]).toEqual([0, 0, [true, false], computer.id]);
	expect(computer.ids()).toEqual(phone.ids());
	expect(seen.from.get(computer.id)).toBeGreaterThanOrEqual(place);
});

test('Play pressed again while a paused tab waits for the phone to stop starts it once and reports no failure', async () => {
	const rig = owned();
	const { computer, phone, step, until, watch, seen } = rig;
	await playing(computer, 0, 10);
	computer.media.pauseCurrent();
	await playing(phone, 3, 5);
	await until(() => computer.connect.remote?.device_id === phone.id);
	watch();
	void computer.media.playCurrent();
	await step(200);
	void computer.media.playCurrent();
	const said = new Set<string>();
	for (let at = 0; at < 40_000; at += 50) { await step(); said.add(computer.player.queueAnnouncement.text); }
	expect([seen.both, seen.unleased, rig.sounding(), rig.holder]).toEqual([0, 0, [true, false], computer.id]);
	expect(said).not.toContain('Could not start playback.');
});

test('a Play here that replaces one still starting takes the whole queue at the same place', async () => {
	let place = 0;
	const { both, sounding, fresh } = await race(async ({ server, computer, phone, fresh, delay, tick }) => {
		place = phone.media.audio!.currentTime = 60;
		await tick(2_500);
		delay.grantMs = 2_000;
		// The fresh tab's list still shows the phone playing when it is pressed, while the computer waits for its grant.
		server.offline.add(fresh.id);
		const first = computer.connect.playHereFromRemote();
		for (let i = 0; i < 400 && !(server.handoff?.destination === computer.id && server.handoff.delivered); i++) await tick(10);
		await tick(500);
		server.offline.delete(fresh.id);
		await Promise.all([first, fresh.connect.playHereFromRemote()]);
	});
	expect([both, sounding, fresh.ids().length]).toEqual([0, [false, false, true], QUEUE.length]);
	expect(fresh.media.audio!.currentTime).toBeGreaterThanOrEqual(place);
});

// Moving playback away waits for this device to report that it has paused, after the sync that showed it its own move.
// Its report goes at once and its answer as soon as the API's pace allows, so a phone whose next sync comes 350 ms after
// the press starts there. As in a browser, pausing also wakes the player's own change watch on the next microtask.
for (const before of [350, 1_200]) {
	test(`a push ${before} ms before the phone's next sync starts it at that sync`, async () => {
		const { server, computer, phone, tick, peer } = devices();
		const pause = computer.media.pauseCurrent;
		computer.media.pauseCurrent = () => { pause(); queueMicrotask(() => computer.connect.changed()); };
		const syncs: number[] = [];
		const handle = server.handle.bind(server);
		server.handle = (device, path, ...rest) => {
			if (device === phone.id && path === '/v1/me/devices/sync') syncs.push(Date.now());
			return handle(device, path, ...rest);
		};
		await playing(computer, 0, 10);
		await tick(6_000);
		const count = syncs.length;
		while (syncs.length === count) await tick(1);
		await tick(2_000 - before);
		const pressed = Date.now();
		void computer.connect.transferTo(peer(computer, phone));
		for (let i = 0; i < 1_000 && !phone.playing(); i++) await tick(10);
		expect([phone.playing(), computer.playing()]).toEqual([true, false]);
		expect(Date.now() - pressed).toBeLessThanOrEqual(before + 50);
	});
}

// The API refuses a sync within 250 ms of the device's last one and the refused device backs off, so a push pressed just
// after the computer's own sync, and the sync that follows its move, wait for the pace instead of being refused.
test('a push pressed just after this device synced is never refused a sync', async () => {
	const { server, computer, phone, tick, peer } = devices();
	server.throttle = true;
	server.latencyMs = 30;
	const pause = computer.media.pauseCurrent;
	computer.media.pauseCurrent = () => { pause(); queueMicrotask(() => computer.connect.changed()); };
	const syncs: number[] = [];
	let refused = 0;
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...rest) => {
		const answer = handle(device, path, ...rest);
		if (device === computer.id && path === '/v1/me/devices/sync') answer.status === 429 ? refused++ : syncs.push(Date.now());
		return answer;
	};
	await playing(computer, 0, 10);
	await tick(6_000);
	const count = syncs.length;
	while (syncs.length === count) await tick(1);
	await tick(100);
	refused = 0;
	void computer.connect.transferTo(peer(computer, phone));
	for (let i = 0; i < 1_000 && !phone.playing(); i++) await tick(10);
	await tick(3_000);
	expect([phone.playing(), computer.playing(), refused]).toEqual([true, false, 0]);
});

// The API measures its 250 ms between the moments two syncs reach the database, and how long each takes to get there
// varies. A sync that left 300 ms after the last one was sent is refused when the last one took more than 50 ms longer.
test('moves both ways are never refused a sync however long each sync takes to reach the API', async () => {
	const { server, computer, phone, move } = devices();
	server.throttle = true;
	let seed = 7;
	server.syncInMs = () => (seed = (seed * 48_271) % 2_147_483_647) % 121;
	const refused: string[] = [];
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...rest) => {
		const answer = handle(device, path, ...rest);
		if (path === '/v1/me/devices/sync' && answer.status === 429) refused.push(device === phone.id ? 'phone' : 'computer');
		return answer;
	};
	await playing(phone, 0, 10);
	for (let i = 0; i < 6; i++) {
		const [from, to] = i % 2 ? [computer, phone] : [phone, computer];
		await move(from, to);
		expect([to.playing(), from.playing()]).toEqual([true, false]);
	}
	expect(refused).toEqual([]);
});

// A refused sync writes nothing, so the source's paused report or the target's answer is lost until the device syncs
// again. The move still completes, and the target never starts before the source's paused report is taken.
for (const role of ['source', 'target'] as const) {
	test(`a move whose ${role} has its first sync after the press refused still starts the target only after the source paused`, async () => {
		const { server, computer, phone, tick, peer } = devices();
		const refusedOf = role === 'source' ? computer : phone;
		let armed = false, refused = 0, pausedAt = Infinity, both = 0;
		const handle = server.handle.bind(server);
		server.handle = (device, path, body, ...rest) => {
			if (armed && device === refusedOf.id && path === '/v1/me/devices/sync') {
				armed = false;
				refused++;
				return Response.json({ code: 'rate_limited', message: 'too many requests', retryable: true }, { status: 429 });
			}
			if (device === computer.id && path === '/v1/me/devices/sync' && body?.state?.paused && pausedAt === Infinity && server.handoff) pausedAt = Date.now();
			return handle(device, path, body, ...rest);
		};
		await playing(computer, 0, 10);
		await tick(6_000);
		armed = true;
		void computer.connect.transferTo(peer(computer, phone));
		let startedAt = Infinity;
		for (let i = 0; i < 1_000 && startedAt === Infinity; i++) {
			await tick(10);
			if (phone.playing() && computer.playing()) both++;
			if (phone.playing()) startedAt = Date.now();
		}
		await tick(3_000);
		expect([refused, both, phone.playing(), computer.playing()]).toEqual([1, 0, true, false]);
		expect(startedAt).toBeGreaterThanOrEqual(pausedAt);
		expect(phone.media.audio!.currentTime).toBeGreaterThanOrEqual(10);
	});
}

test('Play on a paused tab whose playback a phone took over asks whether it still holds it once', async () => {
	const rig = owned();
	const { computer, phone, step, until, seen, watch } = rig;
	await playing(computer, 0, 10);
	computer.media.pauseCurrent();
	await playing(phone, 3, 5);
	await until(() => computer.connect.remote?.device_id === phone.id);
	const from = computer.fetchFn.mock.calls.length;
	watch();
	void computer.media.playCurrent();
	for (let at = 0; at < 10_000; at += 50) await step();
	const asked = computer.fetchFn.mock.calls.slice(from).map(([path, init]) => String(path) === '/v1/plays' && JSON.parse(String(init?.body)));
	expect([rig.sounding(), seen.from.get(computer.id)]).toEqual([[true, false], expect.closeTo(10, 0)]);
	expect(asked.filter((body) => body && body.play_id)).toHaveLength(1);
});

test.each([false, true])('a cached pause cannot supply an old edition or start before silence (lost reply %s)', async (lost) => {
	const rig = owned();
	const { computer, phone, server, step, peer, watch, seen } = rig;
	server.throttle = true;
	await playing(computer, 4, 10);
	computer.media.pauseCurrent();
	await step(4_500);
	const picked = computer.media.playSelected(computer.queue.snapshot, 22, computer.queue.sourceForQueuedPlay(edition(5, 'b'))!);
	await step(2_000);
	await picked;
	computer.player.moveQueuedTrack(25, 23);
	computer.media.audio!.currentTime = 27;
	const order = computer.ids();
	expect(order).toEqual([edition(5, 'b'), edition(25), edition(23), edition(24)]);
	const handle = server.handle.bind(server);
	let dropped = false;
	server.handle = (device, path, ...args) => {
		const reply = handle(device, path, ...args);
		if (lost && path.endsWith('/handoff') && reply.ok) {
			dropped = true;
			throw new TypeError('Lost response');
		}
		return reply;
	};
	server.syncInMs = vi.fn().mockReturnValueOnce(900);
	computer.connect.refresh();
	await step(80);
	watch();
	void computer.connect.transferTo(peer(computer, phone));
	await step(100);
	phone.connect.refresh();
	for (let i = 0; i < 100; i++) await step();
	expect([dropped, seen.both, seen.unleased, rig.sounding()]).toEqual([lost, 0, 0, [false, true]]);
	expect(phone.ids()).toEqual(order);
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([edition(5, 'b')]);
	expect(seen.from.get(phone.id)).toBeGreaterThanOrEqual(27);
	expect(seen.from.get(phone.id)).toBeLessThan(29);
	if (lost) expect(seen.from.get(phone.id)).toBeCloseTo(computer.media.audio!.currentTime, 0);
});

test.each(['503', 'trackId', 'playbackSessionId', 'playId', 'sessionBinding'])(
	'an uncertain %s resume keeps the original private play until an explicit retry', async (failure) => {
		const { computer, phone, tick, server } = devices();
		await computer.player.setPrivateListening(true);
		await playing(computer, 0, 27);
		computer.media.pauseCurrent();
		await computer.player.setPrivateListening(false);
		// Even a visible peer is not evidence that a failed confirmation lost this device's play.
		await playing(phone, 3, 5);
		await tick(5_000);
		expect(computer.connect.remote?.device_id).toBe(phone.id);
		const grant = computer.delayGrant(), src = computer.src();
		const play = computer.media.playCurrent();
		await tick(3_000);
		await grant.started;
		const confirm = { session_id: computer.id, track_id: edition(1), play_id: 'play-1' };
		expect(computer.requests().at(-1)).toEqual(confirm);
		expect(phone.playing()).toBe(true);
		grant.reply(failure === '503' ? new Response(null, { status: 503 }) :
			Response.json({ ...receipt(computer.id, edition(1), 'play-1'), [failure]: 'B'.repeat(43) }));
		await tick(7_000);
		await play;
		// Nobody was asked to stop for a play that cannot go on.
		expect(phone.playing()).toBe(true);
		expect(computer.player.queueAnnouncement.text).toBe('Could not start playback.');
		expect([computer.playing(), computer.src(), computer.media.audio?.currentTime]).toEqual([false, src, 27]);
		const retry = computer.media.playCurrent();
		await tick(3_000);
		await retry;
		expect([computer.playing(), phone.playing(), computer.src(), computer.media.audio?.currentTime]).toEqual([true, false, src, 27]);
		expect(computer.starts).toEqual([true]);
		expect(computer.requests().filter((body) => body.track_id)).toEqual([
			{ session_id: computer.id, track_id: edition(1) }, confirm, confirm, confirm
		]);
	}
);

test.each(['tail first', 'grant first', 'pause', 'selection', 'handoff', 'sign out'])('resume during a slow queue read: %s', async (order) => {
	const { computer, phone, server, tick, move } = devices();
	const fifth = Promise.withResolvers<void>();
	server.beforeRead = async (path) => { if (path.endsWith(mbid(5))) await fifth.promise; };
	await playing(computer, 0, 27);
	await move(computer, phone);
	expect(phone.ids()).toHaveLength(4);
	phone.media.pauseCurrent();
	const grant = phone.delayGrant();
	const resume = phone.media.playCurrent();
	await grant.started;
	if (order === 'pause') phone.media.pauseCurrent();
	if (order === 'selection') phone.player.replaceQueue({ tracks: QUEUE, currentIndex: 2 });
	if (order === 'sign out') phone.lifetime.abort();
	if (order === 'handoff') {
		server.handle(computer.id, `/v1/me/devices/${computer.id}/handoff`, { from: phone.id, local: false });
		phone.connect.refresh();
		await tick(1_000);
	}
	if (order === 'grant first') grant.reply(undefined);
	else fifth.resolve();
	await tick(100);
	if (order === 'grant first') fifth.resolve();
	else grant.reply(undefined);
	await resume;
	await tick(7_000);
	const valid = order === 'tail first' || order === 'grant first';
	expect(phone.playing()).toBe(valid);
	expect(phone.starts).toEqual([false]);
	if (valid) {
		expect(phone.ids()).toEqual(computer.ids());
		expect(phone.media.audio?.currentTime).toBe(27);
	}
	if (order === 'selection') expect(phone.ids()[0]).toBe(edition(3));
	if (order === 'sign out') expect(phone.ids()).toEqual([]);
});

test.each([10, 50, 90])('ordinary Play waits for the buffered phone after %i seconds offline, including another attempt', async (seconds) => {
	const rig = owned();
	const { computer, phone, server, step, until, peer, watch, seen } = rig;
	await playing(computer, 0, 10);
	await until(() => !!peer(computer, phone));
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => phone.playing() && !computer.connect.moving);
	phone.player.moveQueuedTrack(25, 1);
	const order = phone.ids();
	server.offline.add(phone.id);
	for (let i = 0; i < seconds * 20; i++) await step();
	expect(!!peer(computer, phone)).toBe(seconds < 45);
	watch();
	void computer.media.playCurrent();
	for (let i = 0; i < 100; i++) await step();
	expect([seen.both, rig.sounding(), rig.holder]).toEqual([0, [false, seconds < 43], phone.id]);
	if (seconds === 50) {
		await until(() => !computer.connect.moving);
		void computer.media.playCurrent();
		for (let i = 0; i < 100; i++) await step();
		expect([seen.both, rig.sounding()]).toEqual([0, [false, false]]);
	}
	const place = phone.media.audio!.currentTime;
	server.offline.delete(phone.id);
	phone.connect.refresh();
	await until(() => !computer.connect.moving && computer.playing());
	expect([seen.both, seen.unleased, rig.sounding(), rig.holder]).toEqual([0, 0, [true, false], computer.id]);
	expect(seen.from.get(computer.id)).toBeGreaterThanOrEqual(place);
	expect(computer.ids()).toEqual(order);
});


for (const reverse of [false, true]) for (const lost of [false, true]) for (const play of [false, true]) {
	test(`Play protects a handoff while loading (reverse ${reverse}, lost reply ${lost}, press ${play})`, async () => {
		const rig = owned();
		const { server, computer, phone, step, until, peer, seen } = rig;
		const [from, to] = reverse ? [phone, computer] : [computer, phone];
		server.throttle = true;
		await playing(from, 0, 10);
		await until(() => !!peer(from, to) && !!peer(to, from));
		const read = Promise.withResolvers<void>();
		let loading = false;
		server.beforeRead = async (path) => {
			if (path.endsWith(mbid(1))) { loading = true; await read.promise; }
		};
		const handle = server.handle.bind(server);
		server.handle = (device, path, ...args) => {
			const answer = handle(device, path, ...args);
			if (lost && path.endsWith('/handoff') && answer.ok) throw new TypeError('lost');
			return answer;
		};
		void from.connect.transferTo(peer(from, to));
		await until(() => loading);
		await step(500);
		expect(rig.sounding()).toEqual([false, false]);
		if (play) void from.media.playCurrent();
		await step(500);
		const before = rig.sounding();
		const place = from.media.audio!.currentTime;
		read.resolve();
		for (let i = 0; i < 100; i++) await step();
		expect([before, seen.both, seen.unleased, from.playing(), to.playing()]).toEqual([[false, false], 0, 0, false, true]);
		expect(from.requests()).toHaveLength(1);
		expect(to.ids()).toEqual(from.ids());
		expect(seen.from.get(to.id)).toBeCloseTo(place, 0);
	});
}

for (const reverse of [false, true]) for (const paused of [0, 100, 400]) {
	test(`Play takes the song back before this device has heard that the other one started (reverse ${reverse}, paused there for ${paused} ms)`, async () => {
		const rig = owned();
		const { step, until, peer, seen } = rig;
		const [from, to] = reverse ? [rig.phone, rig.computer] : [rig.computer, rig.phone];
		await playing(from, 0, 10);
		await until(() => !!peer(from, to) && to.connect.remote?.device_id === from.id);
		rig.watch();
		void to.connect.playHereFromRemote();
		await until(() => to.playing() && !to.connect.moving);
		if (paused) {
			to.media.pauseCurrent();
			await step(paused);
			void to.media.playCurrent();
			await until(() => to.playing());
		}
		await step(300);
		expect([from.playing(), from.connect.remote]).toEqual([false, undefined]);
		void from.media.playCurrent();
		await until(() => from.playing() && !from.connect.moving);
		for (let i = 0; i < 100; i++) await step();
		expect([seen.both, seen.unleased, from.playing(), to.playing(), rig.holder]).toEqual([0, 0, true, false, from.id]);
	});
}

test('abandoned tabs that reported paused do not block a fresh pair', async () => {
	const { computer, phone, join, peer, server, move, tick } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	phone.media.pauseCurrent();
	await tick(5_000);
	expect(peer(computer, phone).state?.paused).toBe(true);
	server.offline.add(phone.id);
	server.offline.add(computer.id);
	await tick(130_000);
	const a = join(), b = join();
	await playing(a, 4, 27);
	await tick(5_000);
	const messages = vi.spyOn(a.player, 'announceQueue');
	void a.connect.transferTo(peer(a, b));
	await tick(40_000);
	expect([a.playing(), b.playing(), b.ids(), b.media.audio?.currentTime]).toEqual([false, true, a.ids(), 27]);
	expect(messages).not.toHaveBeenCalledWith(expect.stringContaining('Playing here'), true);
});

for (const pause of [false, true]) test('takeover then pause before local Play: ' + pause, async () => {
	const rig = owned();
	const { computer, phone, until, step, seen, peer } = rig;
	await playing(computer, 0, 10);
	computer.media.pauseCurrent();
	await playing(phone, 3, 5);
	await until(() => !!computer.connect.remote && !!peer(phone, computer));
	if (pause) {
		phone.media.pauseCurrent();
		await until(() => !!peer(computer, phone).state?.paused);
	}
	rig.watch();
	for (const gap of [5_000, 5_000, 65_000]) {
		void computer.media.playCurrent();
		for (let i = 0; i < gap / 50; i++) await step();
		if (computer.playing()) break;
	}
	expect([rig.sounding(), seen.both, seen.unleased, rig.holder]).toEqual([[true, false], 0, 0, computer.id]);
	expect(seen.from.get(computer.id)).toBeCloseTo(10, 0);
	expect(computer.requests().map((r) => r.play_id)).toEqual([undefined, 'lease-1', undefined]);
});

test('silent pause followed by resume and immediate signal loss cannot authorize a second player', async () => {
	const rig = owned();
	const { computer, phone, step, server, until, peer, seen } = rig;
	await playing(computer, 0, 10);
	await until(() => !!peer(computer, phone));
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => phone.playing() && !computer.connect.moving);
	phone.media.pauseCurrent();
	await until(() => !!peer(computer, phone).state?.paused);
	void phone.media.playCurrent();
	await until(() => phone.playing());
	server.offline.add(phone.id);
	for (let i = 0; i < 1_000; i++) await step();
	rig.watch();
	void computer.media.playCurrent();
	for (let i = 0; i < 100; i++) await step();
	expect([rig.sounding(), seen.both]).toEqual([[false, false], 0]);
	server.offline.delete(phone.id);
	phone.connect.refresh();
	await until(() => computer.playing());
	expect([rig.sounding(), seen.both, computer.ids()]).toEqual([[true, false], 0, phone.ids()]);
});

test.each([false, true])('a lost reply that carried the pause still leaves only the new device playing (paused and resumed on the old one: %s)', async (resumed) => {
	const rig = owned();
	const { computer, phone, step, server, until, seen } = rig;
	await playing(computer, 0, 10);
	await until(() => phone.connect.remote?.device_id === computer.id);
	const handle = server.handle.bind(server);
	let lost = 0;
	server.handle = (device, path, ...rest) => {
		const answer = handle(device, path, ...rest);
		if (server.handoff && device === computer.id && lost < (resumed ? 2 : 1)) {
			lost++;
			throw new TypeError('Failed to fetch');
		}
		return answer;
	};
	void phone.connect.playHereFromRemote();
	await until(() => lost === 1);
	if (resumed) {
		computer.media.pauseCurrent();
		await until(() => lost === 2);
		void computer.media.playCurrent();
	}
	rig.watch();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect(rig.sounding()).toEqual([false, true]);
	expect(seen.both).toBe(0);
	expect(phone.ids()).toEqual(QUEUE.map(({ id }) => id));
	expect([computer, phone].map((d) => d.requests().filter((r) => !r.play_id).length)).toEqual([1, 1]);
});

test.each([[false, 'both', 0], [true, 'both', 0], [false, 'only heard', 0], [false, 'only heard, and the page was away', 1], [false, 'neither', 2]])('a pause that reaches the API after the member resumed and moved starts nothing beside it (back %s, API with heard and visit: %s)', async (back, knows, refused) => {
	const rig = owned();
	const { computer, phone, step, server, until, seen } = rig;
	const [from, to] = back ? [phone, computer] : [computer, phone];
	const hears = server.hears = knows !== 'neither';
	server.counts = knows === 'both';
	if (knows.endsWith('away')) for (const event of ['pagehide', 'pageshow']) from.window.dispatchEvent(new Event(event));
	await playing(from, 0, 10);
	await until(() => to.connect.remote?.device_id === from.id);
	const handle = server.handle.bind(server);
	let late: (() => void) | undefined, taken = false;
	server.handle = (device, path, body, ...rest) => {
		if (device !== from.id || path !== '/v1/me/devices/sync') return handle(device, path, body, ...rest);
		if (body?.state?.paused && !late && (hears || !('heard' in body))) {
			late = () => handle(device, path, body, ...rest);
			throw new TypeError('Failed to fetch');
		}
		const answer = handle(device, path, body, ...rest);
		if (server.handoff?.destination !== to.id || taken) return answer;
		// The API has shown the move to this device, and the old pause lands before the answer does.
		taken = true;
		late?.();
		throw new TypeError('Failed to fetch');
	};
	from.media.pauseCurrent();
	await until(() => !!late);
	void from.media.playCurrent();
	await until(() => to.connect.remote?.device_id === from.id && from.playing());
	rig.watch();
	void to.connect.playHereFromRemote();
	for (let at = 0; at < 10_000; at += 50) await step();
	expect([from.playing(), to.playing(), taken]).toEqual([false, true, true]);
	// An API from before the field cannot tell this pause from an answer. The first device then stops with its next sync.
	if (hears) expect(seen.both).toBe(0);
	else expect(seen.both * 50).toBeLessThanOrEqual(2_000);
	// A field that the API does not know is refused once on each page, and then no sync carries it.
	expect(server.refused).toBe(refused);
	expect(to.ids()).toEqual(QUEUE.map(({ id }) => id));
	expect(from.requests().concat(to.requests()).filter((r) => !r.play_id)).toHaveLength(2);
});

async function twoStreams() {
	const rig = owned(1), [computer, phone, tablet] = rig.all as [typeof rig.computer, typeof rig.computer, typeof rig.computer];
	rig.server.streams = 2;
	const wait = async (ms: number) => { for (let at = 0; at < ms; at += 50) await rig.step(); };
	await playing(computer, 4, 5);
	await rig.until(() => phone.connect.remote?.device_id === computer.id && !!rig.peer(phone, computer) && phone.connect.others.length === 2);
	rig.watch();
	pick(phone, 9);
	await rig.until(phone.playing);
	return { ...rig, computer, phone, tablet, wait };
}
const at = (device: ReturnType<typeof devices>['computer']) => device.ids()[0];

test('with two streams, two devices play songs of their own, and a third stops one of them', async () => {
	const { server, computer, phone, tablet, wait, until, seen } = await twoStreams();
	await wait(80_000);
	expect([computer.playing(), phone.playing(), at(computer), at(phone)]).toEqual([true, true, edition(5), edition(10)]);
	expect([server.handoff, approvals(computer), approvals(phone), seen.unleased]).toEqual([undefined, 1, 1, 0]);

	pick(tablet, 12);
	await until(tablet.playing);
	await wait(10_000);
	expect([computer.playing(), phone.playing(), at(phone), at(tablet)]).toEqual([false, true, edition(10), edition(13)]);
	expect([seen.both, seen.unleased, approvals(phone), approvals(tablet)]).toEqual([0, 0, 1, 1]);

	// The first one goes on from its place, and the one whose song began first makes room.
	const place = computer.media.audio!.currentTime;
	void computer.media.playCurrent();
	await until(computer.playing);
	await wait(10_000);
	expect([at(computer), phone.playing(), tablet.playing(), seen.both, seen.unleased]).toEqual([edition(5), false, true, 0, 0]);
	expect(computer.media.audio!.currentTime).toBeGreaterThanOrEqual(place);
});

test('with two streams, Play on a device whose music has moved starts beside the one that has it', async () => {
	const { server, computer, phone, wait, until, seen } = await twoStreams();
	phone.media.pauseCurrent();
	await wait(3_000);
	void phone.connect.playHereFromRemote();
	await until(() => phone.playing() && at(phone) === edition(5));
	expect([computer.playing(), server.handoff?.delivered]).toEqual([false, true]);
	await wait(5_000);
	const moves = server.handoff!.seq;
	void computer.media.playCurrent();
	await until(computer.playing);
	await wait(10_000);
	expect([phone.playing(), at(computer), server.handoff!.seq, seen.both, seen.unleased]).toEqual([true, edition(5), moves, 0, 0]);
});

for (const reverse of [false, true]) for (const press of ['a row', 'Next', 'Previous'] as const) {
	test(`once the plan has room for one only, ${press} on a device that plays waits until the other one is silent (reverse ${reverse})`, async () => {
		const rig = await twoStreams(), { server, step, wait, until } = rig;
		const [here, there] = reverse ? [rig.phone, rig.computer] : [rig.computer, rig.phone], [first, other] = [at(here), at(there)];
		const act = (row = 12) => press === 'a row' ? pick(here, row) : press === 'Next' ? here.media.nextFromQueue() : here.media.previousFromTransport();
		const sounds = () => [here, there].map((d) => rig.sounding()[rig.all.indexOf(d)]);
		// With room for both it starts at once, and nobody stops.
		here.media.audio!.currentTime = 1;
		act();
		await until(() => at(here) !== first && here.playing());
		await wait(3_000);
		expect([there.playing(), server.handoff]).toEqual([true, undefined]);

		server.streams = 1;
		await wait(8_000);
		expect(sounds()).toEqual([true, true]);
		const before = at(here), started = approvals(here);
		here.media.audio!.currentTime = 1;
		act(20);
		let beside = 0, gap = 0;
		for (let ms = 0; ms < 10_000; ms += 50) {
			await step();
			const [a, b] = sounds();
			if (at(here) !== before && a && b) beside++;
			if (b && !a) gap++;
		}
		// The song that it played went on until its turn came.
		expect([beside, gap, sounds(), at(here) === before, at(there)]).toEqual([0, 0, [true, false], false, other]);
		expect([approvals(here) - started, server.handoff?.destination]).toEqual([1, here.id]);
	});
}

for (const fails of ['is not available', 'is refused', 'gets no answer'] as const) {
	test(`once the plan has room for one only, a song picked on a device that plays leaves it playing when it ${fails}`, async () => {
		const { server, computer, phone, wait, until, sounding } = await twoStreams();
		server.streams = 1;
		await wait(8_000);
		const grant = computer.fetchFn.getMockImplementation()!, started = approvals(computer);
		computer.fetchFn.mockImplementation(async (path, init) => {
			const { play_id, check } = JSON.parse(String(init?.body));
			if (play_id || (check && fails !== 'is not available')) return grant(path, init);
			if (fails === 'gets no answer') throw new TypeError('Failed to fetch');
			return Response.json({ code: check ? 'not_found' : 'unavailable', message: 'Unavailable', retryable: !check }, { status: check ? 404 : 503 });
		});
		pick(computer, 20);
		await until(() => computer.player.queueAnnouncement.text === 'Could not start playback.');
		await wait(5_000);
		// Nobody is asked to stop for a song that cannot play at all.
		expect([sounding().slice(0, 2), at(computer), computer.connect.moving]).toEqual([[true, fails === 'is not available'], edition(5), false]);
		if (fails === 'is not available') expect([approvals(computer) - started, server.handoff]).toEqual([0, undefined]);

		computer.fetchFn.mockImplementation(grant);
		pick(computer, 20);
		await until(() => at(computer) === edition(21) && computer.playing());
		expect(phone.playing()).toBe(false);
	});
}

for (const press of ['a row', 'Play here'] as const) for (const ms of [100, 600, 1_200]) {
	test(`${press} on a third device stops both others when the plan is lowered ${ms} ms later`, async () => {
		const { server, tablet, step, wait, sounding } = await twoStreams();
		if (press === 'a row') pick(tablet, 12);
		else void tablet.connect.playHereFromRemote();
		await wait(ms);
		expect(sounding()[2]).toBe(false);
		server.streams = 1;
		let beside = 0;
		for (let at = 0; at < 20_000; at += 50) {
			await step();
			if (sounding()[2] && (sounding()[0] || sounding()[1])) beside++;
		}
		expect([beside, sounding()]).toEqual([0, [false, false, true]]);
	});
}

/** Lowers the plan to one device right before the API hears `asks` from `device`. */
function lowerBefore(server: ReturnType<typeof store>, device: ReturnType<typeof devices>['computer'], asks: (body: Record<string, unknown>) => boolean) {
	const grant = device.fetchFn.getMockImplementation()!;
	device.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays' && asks(JSON.parse(String(init?.body)))) server.streams = 1;
		return grant(path, init);
	});
}

for (const press of ['a row', 'Play', 'Play here', 'sent there'] as const) for (const lowered of ['its turn comes', 'its start arrives'] as const) {
	test(`${press} on a third device stops both others when the plan is lowered just before ${lowered}`, async () => {
		const { server, computer, tablet, peer, step, until, sounding } = await twoStreams();
		tablet.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
		tablet.player.replaceQueue({ tracks: QUEUE, currentIndex: 14 });
		if (lowered === 'its start arrives') lowerBefore(server, tablet, ({ check, play_id }) => !check && !play_id);
		if (press === 'a row') pick(tablet, 12);
		else if (press === 'Play') void tablet.media.playCurrent();
		else void (press === 'Play here' ? tablet.connect.playHereFromRemote() : computer.connect.transferTo(peer(computer, tablet)));
		if (lowered === 'its turn comes') {
			await until(() => server.handoff?.destination === tablet.id && !server.handoff.waits.length);
			server.streams = 1;
		}
		const [song, place] = [at(computer), computer.media.audio!.currentTime], moved = press === 'Play here' || press === 'sent there';
		let beside = 0, silence = 0;
		for (let ms = 0; ms < 15_000; ms += 50) {
			await step();
			const [a, b, c] = sounding();
			if (c && (a || b)) beside++;
			silence = a || b || c ? 0 : silence + 50;
			expect(silence).toBeLessThan(3_000);
		}
		expect([beside, sounding(), server.streams]).toEqual([0, [false, false, true], 1]);
		expect(at(tablet)).toBe(moved ? song : edition(press === 'a row' ? 13 : 15));
		if (moved) expect(tablet.media.audio!.currentTime).toBeGreaterThanOrEqual(place);
		expect(tablet.connect.moving).toBe(false);
	});
}

for (const press of ['a row', 'a row while it plays', 'Play after a pause'] as const) for (const reverse of [false, true]) {
	test(`${press} waits for its turn when the plan is lowered between the word that there is room and the start (reverse ${reverse})`, async () => {
		const rig = await twoStreams(), { server, step, wait, until } = rig;
		const [here, there] = reverse ? [rig.phone, rig.computer] : [rig.computer, rig.phone], other = at(there);
		if (press !== 'a row while it plays') here.media.pauseCurrent();
		await wait(5_000);
		const [song, place, resumes] = [at(here), here.media.audio!.currentTime, press === 'Play after a pause'];
		lowerBefore(server, here, ({ check, play_id }) => !check && !!play_id === resumes);
		if (resumes) void here.media.playCurrent();
		else pick(here, 20);
		const sounds = () => [here, there].map((d) => rig.sounding()[rig.all.indexOf(d)]);
		let beside = 0;
		for (let ms = 0; ms < 15_000; ms += 50) {
			await step();
			const [a, b] = sounds();
			if (a && b && (press !== 'a row while it plays' || at(here) !== song)) beside++;
		}
		await until(() => !here.connect.moving);
		expect([beside, sounds(), server.streams, at(there)]).toEqual([0, [true, false], 1, other]);
		expect(at(here)).toBe(resumes ? song : edition(21));
		if (resumes) expect(here.media.audio!.currentTime).toBeGreaterThanOrEqual(place);
	});
}

for (const plays of [false, true]) for (const ms of [0, 200]) {
	test(`a row picked ${ms} ms after a lowered plan refused another one starts instead (on a device that plays ${plays})`, async () => {
		const { server, computer, phone, tablet, step, wait, until, sounding } = await twoStreams(), here = plays ? computer : tablet, song = at(here);
		await wait(5_000);
		lowerBefore(server, here, ({ check, play_id }) => !check && !play_id);
		pick(here, 12);
		await until(() => server.streams === 1);
		await wait(ms);
		pick(here, 17);
		let beside = 0;
		for (let past = 0; past < 15_000; past += 50) {
			await step();
			if (sounding().filter(Boolean).length > 1 && here.playing() && at(here) !== song) beside++;
		}
		expect([beside, sounding().filter(Boolean).length, here.playing(), at(here), phone.playing()]).toEqual([0, 1, true, edition(18), false]);
	});
}

for (const [heard, both] of [[5_000, false], [5_000, true], [0, false]] as const) {
	test(`a row picked the moment a device is back in reach waits for the one that plays (two devices at once ${both}, lost ${heard} ms after it began)`, async () => {
		const rig = owned(1), { server, computer, phone, step, until, watch, seen, sounding } = rig, tablet = rig.all[2]!, back = both ? [phone, tablet] : [phone];
		await playing(computer, 4, 5);
		for (const d of back) {
			d.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
			d.player.replaceQueue({ tracks: QUEUE, currentIndex: 9 });
		}
		await until(() => back.every((d) => d.connect.remote?.device_id === computer.id));
		for (let ms = 0; ms < heard; ms += 50) await step();
		// The API has dropped them by then, and no sync has told them so.
		for (const d of back) server.offline.add(d.id);
		for (let ms = 0; ms < 60_000; ms += 50) await step();
		for (const d of back) server.offline.delete(d.id);
		watch();
		back.forEach((d, i) => pick(d, 12 + i));
		for (let ms = 0; ms < 15_000; ms += 50) await step();
		expect([seen.both, sounding()[0], sounding().filter(Boolean).length]).toEqual([0, false, 1]);
		expect(back.filter((d, i) => d.playing() && at(d) === edition(13 + i))).toHaveLength(1);
	});
}

test('a device that starts beside another one and is lost before its first report stops itself after 43 seconds', async () => {
	const { server, phone, wait, sounding } = await twoStreams();
	server.offline.add(phone.id);
	await wait(40_000);
	expect(sounding()).toEqual([true, true, false]);
	await wait(5_000);
	expect(sounding()).toEqual([true, false, false]);
});

for (const away of [false, true]) {
	test(`once the plan has room for one only, Pause takes back the song that waits on a device that plays (the other one is out of reach ${away})`, async () => {
		const { server, computer, phone, wait, until } = await twoStreams();
		server.streams = 1;
		await wait(8_000);
		if (away) server.offline.add(phone.id);
		const started = approvals(computer);
		pick(computer, 20);
		await wait(away ? 10_000 : 100);
		expect([computer.playing(), at(computer)]).toEqual([true, edition(5)]);
		computer.media.pauseCurrent();
		computer.connect.changed();
		await wait(70_000);
		expect([computer.playing(), at(computer), approvals(computer) - started, computer.connect.moving]).toEqual([false, edition(5), 0, false]);

		void computer.media.playCurrent();
		await until(computer.playing);
		expect(at(computer)).toBe(edition(5));
	});
}

const catalogued = (n: number) => musicOwner.own({ mbid: mbid(n), track_id: edition(n), title: `Song ${n}`, artist: 'Fixture Band', available: true } as CatalogueTrack);
const queueOf = (device: ReturnType<typeof devices>['computer']) => device.queue.snapshot.tracks.map(({ id }) => id);
const place = (device: ReturnType<typeof devices>['computer'], id: string) => queueOf(device).indexOf(id);
/** Two devices play, the plan has room for one by now, and `press` on the computer waits. Its own song goes on until then. */
async function waitingPick(press: (computer: ReturnType<typeof devices>['computer']) => void) {
	const rig = await twoStreams(), { computer } = rig;
	rig.server.streams = 1;
	await rig.wait(8_000);
	computer.media.audio!.currentTime = 1;
	press(computer);
	await rig.wait(100);
	expect([computer.playing(), at(computer)]).toEqual([true, edition(5)]);
	return { ...rig, player: computer.player as unknown as Parameters<typeof playQueue>[0] };
}

for (const [press, act, song] of [
	['a row of the queue', (d) => d.player.playQueued(20), 21],
	['a row of the list that plays', (d) => pick(d, 20), 21],
	['a row of another list', (d) => void playQueue(d.player as unknown as Parameters<typeof playQueue>[0], [40, 41, 8, 42].map((n) => entry(n)), 1, musicOwner), 41],
	['Next', (d) => d.media.nextFromQueue(), 6],
	['Previous', (d) => d.media.previousFromTransport(), 4]
] as [string, (d: ReturnType<typeof devices>['computer']) => void, number][]) for (const change of ['a song is added', 'songs are moved and removed']) {
	test(`${press} that waits on a device that plays starts, and the queue keeps its changes, when ${change} meanwhile`, async () => {
		const { computer, player, wait, until, seen } = await waitingPick(act);
		if (change === 'a song is added') await enqueueTracks(player, [catalogued(30)]);
		else {
			computer.player.removeQueuedTrack(place(computer, edition(8)));
			computer.player.moveQueuedTrack(place(computer, edition(10)), place(computer, edition(15)));
		}
		let edited = queueOf(computer);
		if (song === 41) {
			const list = [40, 41, 8, 42].map((n) => edition(n)).filter((id) => id !== edition(8) || edited.includes(id));
			edited = edited.filter((id) => id !== edition(8));
			edited.splice(5, 0, ...list);
		}
		await until(() => at(computer) !== edition(5) && computer.playing());
		await wait(3_000);
		expect([at(computer), queueOf(computer), seen.unleased]).toEqual([edition(song), edited, 0]);
	});
}

test('Next on a device that plays starts what is next once its turn comes', async () => {
	const { computer, player, until } = await waitingPick((d) => d.media.nextFromQueue());
	computer.player.removeQueuedTrack(place(computer, edition(6)));
	await enqueueNext(player, [catalogued(30)]);
	await until(() => at(computer) !== edition(5) && computer.playing());
	expect([at(computer), queueOf(computer).slice(4, 8)]).toEqual([edition(30), [edition(5), edition(30), edition(7), edition(8)]]);
});

for (const press of ['Next', 'Previous'] as const) for (const during of ['waits for its turn', 'is being opened'] as const) {
	test(`${press} while the song that Play asked for ${during} starts the other song here, and the other device stays silent`, async () => {
		const { computer, phone, delay, step, until, seen } = owned();
		await playing(phone, 9, 10);
		await until(() => !!computer.connect.remote);
		computer.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
		computer.player.replaceQueue({ tracks: QUEUE, currentIndex: 4 });
		delay.grantMs = 1_000;
		void computer.media.playCurrent();
		await until(() => during === 'is being opened' ? computer.media.preparing : computer.connect.moving);
		expect(computer.media.preparing).toBe(during === 'is being opened');
		if (press === 'Next') computer.media.nextFromQueue();
		else computer.media.previousFromTransport();
		await until(computer.playing);
		for (let ms = 0; ms < 5_000; ms += 50) await step();
		expect([at(computer), computer.playing(), phone.playing(), seen.both, seen.unleased]).toEqual([edition(press === 'Next' ? 6 : 4), true, false, 0, 0]);
		expect(approvals(computer)).toBe(during === 'is being opened' ? 2 : 1);
	});
}

test.each(['queue', 'list'])('a song taken out of the queue while it waits does not start, and nobody stops for it (picked in the %s)', async (picked) => {
	const { computer, phone, step, sounding } = await waitingPick((d) => picked === 'queue' ? d.player.playQueued(20) : pick(d, 20));
	const started = approvals(computer);
	computer.player.removeQueuedTrack(20);
	computer.connect.changed();
	let silent = 0;
	for (let ms = 0; ms < 20_000; ms += 50) {
		await step();
		if (!sounding()[0] || !sounding()[1]) silent++;
	}
	expect([silent, at(computer), at(phone), approvals(computer) - started]).toEqual([0, edition(5), edition(10), 0]);
	expect([computer.connect.moving, computer.player.queueAnnouncement.text]).toEqual([false, 'Song 21a removed from the queue.']);
});

test.each(['remove', 'next'])('a shown pick waits through navigation but not removal (%s)', async (action) => {
	const { computer, server, tablet, wait } = await twoStreams();
	tablet.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
	tablet.player.replaceQueue({ tracks: QUEUE, currentIndex: 0 });
	server.offline.add(computer.id);
	tablet.player.playQueued(12);
	await wait(3_000);
	expect([tablet.playing(), at(tablet)]).toEqual([false, edition(13)]);
	if (action === 'remove') tablet.player.removeQueuedTrack(12);
	else tablet.media.nextFromQueue('system');
	tablet.connect.changed();
	server.offline.delete(computer.id);
	await wait(10_000);
	expect([tablet.playing(), at(tablet), computer.playing()]).toEqual([action === 'next', edition(14), action === 'remove']);
});

test.each([true, false])('Play next keeps the second copy waiting to start (shared object: %s)', async (shared) => {
	const { computer, phone, server, wait } = await twoStreams();
	server.streams = 1;
	await wait(8_000);
	const state = computer.queue.snapshot;
	const second = state.tracks.length;
	computer.player.replaceQueue({ ...state, tracks: [...state.tracks, shared ? state.tracks[20]! : entry(21)] });
	server.offline.add(phone.id);
	computer.player.playQueued(second);
	await wait(3_000);
	expect([computer.playing(), at(computer)]).toEqual([true, edition(5)]);
	await enqueueNext(computer.player as never, [catalogued(21)]);
	computer.connect.changed();
	expect(queueOf(computer)[5]).toBe(edition(21));
	server.offline.delete(phone.id);
	await wait(20_000);
	expect([computer.playing(), at(computer), phone.playing()]).toEqual([true, edition(21), false]);
	expect(computer.queue.snapshot.currentIndex).toBe(second);
});

test.each([
	{ pick: 1, remove: false, expected: 4 },
	{ pick: 3, remove: false, expected: 2 },
	{ pick: 1, remove: true, expected: 3 },
	{ pick: 3, remove: true, expected: 2 }
])('Play next moves one copy past another before the current song (pick $pick, remove moved copy: $remove)', async ({ pick, remove, expected }) => {
	const { computer, phone, server, wait } = await twoStreams();
	server.streams = 1;
	await wait(8_000);
	const state = computer.queue.snapshot, tracks = [...state.tracks];
	tracks[3] = entry(2);
	computer.player.replaceQueue({ ...state, tracks });
	server.offline.add(phone.id);
	computer.player.playQueued(pick);
	await wait(3_000);
	const started = approvals(computer);
	await enqueueNext(computer.player as never, [catalogued(2)]);
	computer.connect.changed();
	expect(computer.queue.snapshot.tracks[4]).toBe(tracks[1]);
	expect(computer.queue.snapshot.tracks[2]).toBe(tracks[3]);
	if (remove) {
		expect(computer.player.removeQueuedTrack(4)).toBe(true);
		computer.connect.changed();
	}
	server.offline.delete(phone.id);
	await wait(20_000);
	const canceled = remove && pick === 1;
	expect([computer.playing(), phone.playing(), at(computer), approvals(computer) - started])
		.toEqual([true, canceled, edition(canceled ? 5 : 2), canceled ? 0 : 1]);
	expect(computer.queue.snapshot.currentIndex).toBe(expected);
});

for (const source of ['queue', 'catalogue']) for (const edit of ['keep another copy', 'add it back']) {
	test(`a waiting playlist pick keeps its start after removing a different row (${source}, ${edit})`, async () => {
		const { computer, phone, server, wait } = await twoStreams();
		server.streams = 1;
		await wait(8_000);
		const player = computer.player as unknown as Parameters<typeof playQueue>[0];
		if (edit === 'keep another copy') {
			const state = player.queue.snapshot, tracks = [...state.tracks];
			tracks[6] = entry(6);
			player.replaceQueue({ ...state, tracks });
		}
		server.offline.add(phone.id);
		if (source === 'queue') void playQueue(player, [entry(6), entry(21), entry(22)], 1, musicOwner);
		else {
			const rows = [catalogued(21), catalogued(6)];
			void playTracks(player, rows, rows[0], edition(21) as PickedId);
		}
		await wait(3_000);
		expect(player.removeQueuedTrack(5)).toBe(true);
		if (edit === 'add it back') await enqueueNext(player, [catalogued(6)]);
		computer.connect.changed();
		server.offline.delete(phone.id);
		await wait(20_000);
		expect([computer.playing(), at(computer), phone.playing()]).toEqual([true, edition(21), false]);
		expect(player.queue.snapshot.currentIndex).toBe(6);
		expect(queueOf(computer).slice(4, 7)).toEqual([edition(5), edition(6), edition(21)]);
	});
}

test.each(['queue', 'list'])('removing a waiting pick from the %s does not start another copy after a plan reduction', async (source) => {
	const { computer, phone, server, wait } = await twoStreams();
	server.streams = 1;
	await wait(8_000);
	const state = computer.queue.snapshot;
	computer.player.replaceQueue({ ...state, tracks: [...state.tracks, entry(21)] });
	server.offline.add(phone.id);
	if (source === 'queue') computer.player.playQueued(20);
	else void playQueue(computer.player as unknown as Parameters<typeof playQueue>[0], computer.queue.snapshot.tracks, 20, musicOwner);
	await wait(3_000);
	const started = approvals(computer);
	computer.player.removeQueuedTrack(20);
	computer.connect.changed();
	server.offline.delete(phone.id);
	await wait(20_000);
	expect([computer.playing(), phone.playing(), at(computer), approvals(computer) - started]).toEqual([true, true, edition(5), 0]);
});

test('a waiting pick survives when an album enriches its artist and adds a song', async () => {
	const { computer, tablet, server, wait } = await twoStreams();
	server.offline.add(computer.id);
	pick(tablet, 12);
	await wait(3_000);
	await enqueueTracks(tablet.player as unknown as Parameters<typeof playQueue>[0], [
		{ ...catalogued(13), artist_mbid: mbid(70) }, catalogued(30)
	]);
	tablet.connect.changed();
	server.offline.delete(computer.id);
	await wait(10_000);
	expect([at(tablet), tablet.playing(), computer.playing()]).toEqual([edition(13), true, false]);
	expect(queueOf(tablet).at(-1)).toBe(edition(30));
});

test('a song added right after a press on a silent device stays in the queue', async () => {
	const { computer, tablet, until } = await twoStreams();
	tablet.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
	tablet.player.replaceQueue({ tracks: QUEUE, currentIndex: 0 });
	tablet.player.playQueued(12);
	await enqueueTracks(tablet.player as unknown as Parameters<typeof playQueue>[0], [catalogued(30)]);
	await until(tablet.playing);
	expect([at(tablet), queueOf(tablet).at(-1), computer.playing()]).toEqual([edition(13), edition(30), false]);
});

test('once the plan has room for one only, the device whose song ends first stops there, and the other one plays on', async () => {
	const { server, computer, phone, step, wait, sounding } = await twoStreams();
	computer.media.audio!.currentTime = 80;
	server.streams = 1;
	let over = 0;
	for (let ms = 0; ms < 150_000; ms += 50) {
		await step();
		const [a, b] = sounding();
		if (a && b && (at(computer) !== edition(5) || at(phone) !== edition(10))) over++;
	}
	expect([over, sounding()[0], sounding()[1], at(computer), at(phone)]).toEqual([0, false, true, edition(5), edition(11)]);
	expect(server.handoff).toBeUndefined();
	void computer.media.playCurrent();
	await wait(10_000);
	expect([sounding()[0], sounding()[1]]).toEqual([true, false]);
});

test('once the plan has room for one only, a device that plays asks before its next song may sound over one out of reach', async () => {
	const rig = await lostAlone(), { server, computer, wait, until } = rig;
	server.streams = 2;
	pick(computer, 4);
	await until(computer.playing);
	await wait(50_000);
	expect(computer.connect.pending).toBeUndefined();
	server.streams = 1;
	await wait(8_000);

	// What plays goes on while the pick waits, and after Cancel.
	pick(computer, 20);
	await wait(10_000);
	expect([rig.sounds(), rig.choice(), at(computer), rig.starts()]).toEqual([[true, true], [true, true], edition(5), 1]);
	computer.connect.cancelPending();
	await wait(5_000);
	expect([rig.sounds(), rig.choice(), rig.said()]).toEqual([[true, true], [false, false], 'Canceled.']);
	pick(computer, 20);
	await until(() => !!computer.connect.pending?.offered);
	computer.connect.playAnyway();
	await until(() => at(computer) === edition(21) && computer.playing());
	// The member has said so for this device, until it is heard of again.
	pick(computer, 14);
	await until(() => at(computer) === edition(15) && computer.playing());
	expect(rig.choice()).toEqual([false, false]);
});

for (const press of ['a row', 'Play', 'Play on their own paused songs'] as const) test(`with two streams, two devices that press ${press} at once for the last place both get to play`, async () => {
	const rig = owned(1), { server, computer, phone, step, until, seen } = rig, tablet = rig.all[2]!, own = press.endsWith('songs');
	server.streams = 2;
	for (const [d, index] of [[phone, 9], [tablet, 14]] as const) {
		d.queue.adoptCatalogueTracks(QUEUE.map(({ id }) => id));
		d.player.replaceQueue({ tracks: QUEUE, currentIndex: index });
		if (!own) continue;
		await playing(d, index, 33);
		await step(1_000);
		d.media.pauseCurrent();
		d.connect.changed();
		await until(() => server.silent(d.id));
	}
	await playing(computer, 4, 5);
	await until(() => [phone, tablet].every((d) => d.connect.remote?.device_id === computer.id && d.connect.others.length === 2));
	rig.watch();
	for (const [d, index] of [[phone, 9], [tablet, 14]] as const) press === 'a row' ? pick(d, index) : void d.media.playCurrent();
	await until(() => phone.playing() && tablet.playing());
	for (let ms = 0; ms < 5_000; ms += 50) await step();
	// The second one needs a turn, and the device whose song began first makes room for it.
	expect([rig.sounding(), at(phone), at(tablet), seen.both]).toEqual([[false, true, true], edition(10), edition(15), 0]);
	expect([phone, tablet].some((d) => d.connect.moving || d.player.queueAnnouncement.text.startsWith('Could not'))).toBe(false);
	if (own) expect([phone, tablet].map((d) => Math.round(seen.from.get(d.id)!))).toEqual([34, 34]);
});

for (const offset of [0, 300, 600]) test(`with two streams, no older "paused" reaches the API after a start beside another device (${offset} ms)`, async () => {
	const rig = owned(), { server, computer, phone, step, until } = rig;
	server.streams = 2;
	await playing(computer, 4, 5);
	await until(() => phone.connect.remote?.device_id === computer.id && !!rig.peer(phone, computer));
	server.syncInMs = () => 700;
	let sent = 0, started = false, late = 0;
	const grant = phone.fetchFn.getMockImplementation()!, handle = server.handle.bind(server);
	phone.fetchFn.mockImplementation(async (path, init) => {
		const { check, play_id } = JSON.parse(String(init?.body));
		if (!check && !play_id) started = true;
		return grant(path, init);
	});
	server.syncInMs = () => { sent++; return 700; };
	server.handle = (device, path, body, ...rest) => {
		if (started && device === phone.id && path.endsWith('/sync') && body!.state.paused) late++;
		return handle(device, path, body, ...rest);
	};
	for (const before = sent; sent < before + 2;) await step();
	for (let ms = 0; ms < offset; ms += 50) await step();
	pick(phone, 9);
	await until(phone.playing);
	for (let ms = 0; ms < 3_000; ms += 50) await step();
	expect([started, late, computer.playing()]).toEqual([true, 0, true]);
});

test('with two streams, a device that was out of reach goes on beside the other one', async () => {
	const { server, computer, phone, wait, until, seen } = await twoStreams();
	server.offline.add(computer.id);
	await wait(50_000);
	expect([computer.playing(), phone.playing()]).toEqual([false, true]);
	server.offline.delete(computer.id);
	await until(computer.playing);
	await wait(5_000);
	expect([phone.playing(), at(computer), at(phone), server.handoff, seen.both, seen.unleased]).toEqual([true, edition(5), edition(10), undefined, 0, 0]);
});

test('a page that learns of a move from its first answer, and plays on, asks before it plays again after a pause', async () => {
	const { server, computer, phone, tick, join } = devices();
	const handle = server.handle.bind(server);
	let deaf = true;
	server.handle = (device, path, ...rest) => {
		const answer = handle(device, path, ...rest);
		if (!deaf || device === computer.id || device === phone.id || path !== '/v1/me/devices/sync') return answer;
		// The last answer that is lost is the one that carried the pause.
		deaf = !server.handoff;
		throw new TypeError('Failed to fetch');
	};
	const tablet = join();
	await playing(tablet, 0, 10);
	await tick(6_000);
	expect(phone.connect.remote?.device_id).toBe(tablet.id);
	void phone.connect.playHereFromRemote();
	for (let i = 0; i < 1_300 && !tablet.connect.others.length; i++) await tick(20);
	expect([tablet.playing(), server.handoff]).toEqual([true, expect.objectContaining({ destination: phone.id, delivered: false })]);
	tablet.media.pauseCurrent();
	for (let i = 0; i < 300 && server.handoff!.waits.includes(tablet.id); i++) await tick(10);
	expect(server.handoff!.waits).not.toContain(tablet.id);
	void tablet.media.playCurrent();
	let both = 0;
	for (let at = 0; at < 10_000; at += 50) { await tick(50); if (tablet.playing() && phone.playing()) both++; }
	expect([tablet.playing() !== phone.playing(), both]).toEqual([true, 0]);
});

for (const gone of [false, true]) test(`an unconfirmed move ${gone ? 'comes back here once the API has dropped a buffered device' : 'never claims local playback while a buffered device has not answered'}`, async () => {
	const { computer, phone, server, tick, move, join, peer } = devices();
	await playing(computer, 0, 10);
	await move(computer, phone);
	await tick(4_000);
	if (gone) {
		server.offline.add(phone.id);
		server.offline.add(computer.id);
		await tick(130_000);
	}
	const a = join(), b = join();
	await playing(a, 4, 27);
	await tick(5_000);
	server.offline.add(phone.id);
	const messages = vi.spyOn(a.player, 'announceQueue');
	void a.connect.transferTo(peer(a, b));
	await tick(40_000);
	expect([a.playing(), b.playing(), phone.playing()]).toEqual([gone, false, !gone]);
	expect(messages.mock.calls.some(([text]) => text.includes('Playing here'))).toBe(gone);
	expect(messages).toHaveBeenCalledWith(expect.stringMatching(/^Could not confirm playback/), true);
});

test.each([0, 3_500])('a transferred player can resume after takeover and pause (reply delayed %i ms)', async (delay) => {
	const rig = owned();
	const { computer, phone, step, until, peer } = rig;
	await playing(computer, 0, 10);
	await until(() => !!peer(computer, phone));
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => phone.playing() && !computer.connect.moving);
	phone.media.pauseCurrent();
	await until(() => !!peer(computer, phone).state?.paused);
	const place = phone.media.audio!.currentTime;
	await playing(computer, 3, 5);
	await until(() => !!phone.connect.remote);
	computer.media.pauseCurrent();
	await until(() => !!peer(phone, computer).state?.paused);
	rig.server.replyMs = delay;
	const posted = vi.spyOn(rig.server, 'handle');
	rig.watch();
	void phone.media.playCurrent();
	for (let i = 0; i < 200; i++) await step();
	expect(posted.mock.calls.filter(([, path]) => path.endsWith('/handoff'))).toHaveLength(1);
	expect([rig.sounding(), rig.seen.both, phone.ids()]).toEqual([[false, true], 0, QUEUE.map(({ id }) => id)]);
	expect(rig.seen.from.get(phone.id)).toBeCloseTo(place, 0);
	expect(phone.requests().map((r) => r.play_id)).toEqual([undefined, 'lease-2', undefined]);
});

test.each([true, false])('an unrelated peer cannot turn a missing private play into a fresh start (paused %s)', async (paused) => {
	const { computer, phone, tick, server } = devices();
	await computer.player.setPrivateListening(true);
	await playing(computer, 0, 27);
	computer.media.pauseCurrent();
	await computer.player.setPrivateListening(false);
	await playing(phone, 3, 5);
	if (paused) phone.media.pauseCurrent();
	await tick(5_000);
	server.holder = computer.id;
	const src = computer.src(), grant = computer.delayGrant();
	const play = computer.media.playCurrent();
	await tick(3_000);
	await grant.started;
	grant.reply(Response.json({ code: 'not_found', message: 'Not found', retryable: false }, { status: 404 }));
	await tick(7_000);
	await play;
	expect([computer.starts, computer.src(), computer.playing(), computer.media.audio?.currentTime]).toEqual([[true], src, false, 27]);
	expect(computer.requests().filter((body) => body.track_id).map((body) => body.play_id)).toEqual([undefined, 'play-1']);
});

for (const stale of [3, 4]) test('losing the delivered sync preserves the private play over a stale track ' + stale, async () => {
	const { computer, phone, server, tick, peer } = devices();
	await playing(phone, stale, 7);
	phone.media.pauseCurrent();
	await computer.player.setPrivateListening(true);
	await playing(computer, 4, 27);
	const src = computer.src(), ids = computer.ids();
	await tick(5_000);
	const handle = server.handle.bind(server);
	let dropped = 0;
	server.handle = (device, path, ...args) => {
		const already = server.handoff?.delivered;
		const reply = handle(device, path, ...args);
		if (device === phone.id && !already && server.handoff?.delivered) {
			dropped++;
			throw new TypeError('Lost sync reply');
		}
		return reply;
	};
	void computer.connect.transferTo(peer(computer, phone));
	await tick(36_000);
	expect(dropped).toBe(1);
	expect(computer.player.queueAnnouncement.text).toBe('Could not move playback. Playing here.');
	expect(phone.requests()).toHaveLength(1);
	expect(computer.requests().filter((r) => r.track_id)).toEqual([
		{ session_id: computer.id, track_id: edition(5) },
		{ session_id: computer.id, track_id: edition(5), play_id: 'play-1' }
	]);
	expect([computer.starts, computer.src(), computer.media.audio?.currentTime, computer.ids()]).toEqual([[true], src, 27, ids]);
	expect([computer.playing(), phone.playing()]).toEqual([true, false]);
});

for (const reverse of [false, true]) for (const when of ['immediately', 'reported', 'reconnected', 'lost push']) {
	test(`ordinary Play returns the resumed edits (reverse ${reverse}, ${when})`, async () => {
		const outage = when === 'reconnected' || when === 'lost push';
		const rig = owned();
		const { computer, phone, server, step, until, peer, seen } = rig;
		const [a, b] = reverse ? [phone, computer] : [computer, phone];
		await playing(a, 0, 10);
		await until(() => !!peer(a, b));
		const handle = server.handle.bind(server);
		if (when === 'lost push') {
			server.handle = (device, path, ...args) => {
				const result = handle(device, path, ...args);
				if (path.endsWith('/handoff')) throw new TypeError('Lost push');
				return result;
			};
		}
		void a.connect.transferTo(peer(a, b));
		await until(() => b.playing() && !a.connect.moving && b.ids().length === QUEUE.length);
		server.handle = handle;
		b.player.moveQueuedTrack(25, 1);
		const order = b.ids();
		b.media.audio!.currentTime = 27;
		b.media.pauseCurrent();
		await until(() => !!peer(a, b).state?.paused);
		void b.media.playCurrent();
		await until(() => b.playing() && (when === 'immediately' || !!a.connect.remote));
		rig.watch();
		if (outage) {
			server.offline.add(b.id);
			for (let i = 0; i < 1_000; i++) await step();
		}
		void a.media.playCurrent();
		if (outage) {
			for (let i = 0; i < 100; i++) await step();
			expect([a.playing(), b.playing()]).toEqual([false, false]);
			server.offline.delete(b.id);
			b.connect.refresh();
		}
		await until(() => a.playing());
		expect([seen.both, seen.unleased, b.playing()]).toEqual([0, 0, false]);
		expect(a.ids()).toEqual(order);
		expect(order[1]).toBe(edition(25));
		expect(seen.from.get(a.id)).toBeCloseTo(b.media.audio!.currentTime, 2);
		expect(seen.from.get(a.id)).toBeGreaterThanOrEqual(27);
	});
}

for (const displaced of [false, true]) for (const lost of [false, true]) {
	test(`polling receives the start before the handoff reply (displaced ${displaced}, lost ${lost})`, async () => {
		const rig = owned();
		const { computer, phone, server, step, until, peer, seen } = rig;
		await playing(computer, 0, 10);
		if (displaced) {
			computer.media.pauseCurrent();
			await playing(phone, 3, 5);
			await until(() => !!computer.connect.remote);
		} else {
			await until(() => !!peer(computer, phone));
			void computer.connect.transferTo(peer(computer, phone));
			await until(() => phone.playing() && !computer.connect.moving);
		}
		phone.media.audio!.currentTime = 27;
		phone.media.pauseCurrent();
		await until(() => !!peer(computer, phone).state?.paused);
		await step(2_500);
		const target = displaced ? computer : phone;
		const notice = vi.spyOn(target.player, 'announceQueue');
		const handle = server.handle.bind(server);
		let moves = 0;
		server.replyMs = 3_500;
		server.handle = (device, path, ...args) => {
			const result = handle(device, path, ...args);
			if (!path.endsWith('/handoff')) return result;
			moves++;
			if (lost) throw new TypeError('Lost handoff reply');
			return result;
		};
		rig.watch();
		void target.media.playCurrent();
		for (let i = 0; i < 180; i++) await step();
		expect(moves).toBe(1);
		expect(notice).not.toHaveBeenCalled();
		expect([seen.both, seen.unleased, rig.sounding(), target.connect.moving]).toEqual([0, 0, [displaced, !displaced], false]);
		expect(seen.from.get(target.id)).toBeCloseTo(displaced ? 10 : 27, 2);
		expect(target.requests().map((r) => r.play_id)).toEqual(displaced ? [undefined, 'lease-1', undefined] : [undefined, 'lease-2', 'lease-2']);
	});
}

// The same missing acknowledgment can mean that the receiver never got a start (above) or is still sounding offline.
for (const reverse of [false, true]) for (const seconds of [35, 50]) for (const pause of [false, true]) {
	test(`Play waits for a receiver offline before its first acceptance (reverse ${reverse}, ${seconds}s, pause ${pause})`, async () => {
		const rig = owned();
		const { computer, phone, server, step, until, peer, seen } = rig;
		const [a, b] = reverse ? [phone, computer] : [computer, phone];
		await playing(a, 0, 10);
		await until(() => !!peer(a, b));
		void a.connect.transferTo(peer(a, b));
		await until(() => b.playing());
		server.offline.add(b.id);
		b.player.moveQueuedTrack(25, 1);
		b.media.audio!.currentTime = 27;
		if (pause) b.media.pauseCurrent();
		const order = b.ids();
		for (let i = 0; i < seconds * 20; i++) await step();
		rig.watch();
		void a.media.playCurrent();
		for (let i = 0; i < 100; i++) await step();
		expect([a.playing(), b.playing(), a.requests().length]).toEqual([false, !pause && seconds < 43, 1]);
		server.offline.delete(b.id);
		b.connect.refresh();
		await until(() => a.playing() && a.ids().length === order.length);
		expect([b.playing(), seen.both, seen.unleased, a.ids()]).toEqual([false, 0, 0, order]);
		expect(seen.from.get(a.id)).toBeCloseTo(b.media.audio!.currentTime, 2);
	});
}

for (const move of ['pull', 'immediate pause', 'immediate next']) {
	test('ordinary Play follows receiver edits after local resume and ' + move, async () => {
		const rig = owned();
		const { computer: a, phone: b, until, peer, seen } = rig;
		await playing(a, 0, 10);
		await until(() => !!b.connect.remote && !!peer(a, b));
		if (move === 'pull') void b.connect.playHereFromRemote();
		else void a.connect.transferTo(peer(a, b));
		await until(() => b.playing() && b.ids().length === QUEUE.length);
		if (move === 'pull') await until(() => !b.connect.moving && !!a.connect.remote);
		b.player.moveQueuedTrack(22, 1);
		b.player.moveQueuedTrack(25, 2);
		if (move !== 'immediate pause') {
			b.media.nextFromQueue();
			await until(() => b.playing() && b.ids()[0] === 'ed05b');
		}
		const order = b.ids();
		b.media.audio!.currentTime = 27;
		b.media.pauseCurrent();
		await until(() => !!peer(a, b).state?.paused && !a.connect.moving && !b.connect.moving);
		void b.media.playCurrent();
		await until(() => b.playing() && !!a.connect.remote);
		rig.watch();
		void a.media.playCurrent();
		await until(() => a.playing() && a.ids().length >= order.length);
		expect([b.playing(), seen.both, seen.unleased, a.ids()]).toEqual([false, 0, 0, order]);
		expect(a.requests().at(-1)?.track_id).toBe(order[0]);
		expect(seen.from.get(a.id)).toBeCloseTo(b.media.audio!.currentTime, 2);
	});
}

test.each(['push', 'pull'])('remote Pause and Play resume the transferred grant after a %s', async (move) => {
	const rig = owned();
	const { computer: a, phone: b, until, peer, step, seen } = rig;
	await playing(a, 0, 10);
	await until(() => !!b.connect.remote && !!peer(a, b));
	if (move === 'pull') void b.connect.playHereFromRemote();
	else void a.connect.transferTo(peer(a, b));
	await until(() => b.playing() && !!a.connect.remote && !a.connect.moving && !b.connect.moving);
	await a.connect.control('pause');
	await until(() => !b.playing());
	const at = b.media.audio!.currentTime;
	await step(4_000);
	const say = vi.spyOn(b.player, 'announceQueue');
	rig.watch();
	await a.connect.control('play');
	await until(() => b.playing() && !b.connect.moving);
	expect([a.playing(), seen.both, seen.unleased, say.mock.calls]).toEqual([false, 0, 0, []]);
	expect(b.requests().map((r) => r.play_id)).toEqual([undefined, 'lease-2', 'lease-2']);
	expect(seen.from.get(b.id)).toBeCloseTo(at, 2);
});

for (const reverse of [false, true]) for (const during of ['lost reply', 'pending resume', 'expiry', 'expired', 'lost return', 'missed acceptance']) {
	test(`Play returns the confirmed paused edition during ${during} (reverse ${reverse})`, async () => {
		const rig = owned();
		const { computer, phone, server, step, until, peer, seen } = rig;
		const [a, b] = reverse ? [phone, computer] : [computer, phone];
		const tracks = [entry(5), ...QUEUE.filter((t) => t.id !== 'ed05a'), entry(25), entry(5), entry(6), entry(5, 'b')];
		await playing(a, 0, 10, tracks);
		await until(() => !!peer(a, b));
		void a.connect.transferTo(peer(a, b));
		const missed = during === 'missed acceptance';
		await until(() => b.playing() && (missed || !a.connect.moving) && b.ids().length === tracks.length);
		if (missed) server.offline.add(a.id);
		b.player.moveQueuedTrack(b.ids().indexOf('ed05b'), 1);
		b.player.moveQueuedTrack(28, 21);
		b.media.nextFromQueue();
		await until(() => b.playing() && b.ids()[0] === 'ed05b');
		b.media.audio!.currentTime = 27;
		b.media.pauseCurrent();
		if (missed) await until(() => server.handoff?.waits.length === 0);
		else await until(() => !!peer(a, b)?.state?.paused && peer(a, b)?.state?.position_ms === 27_000);
		const order = b.ids();
		expect([order.length, order[0], order.at(-1)]).toEqual([29, 'ed05b', 'ed05b']);
		if (during === 'lost reply' || during === 'lost return' || missed) {
			const target = during === 'lost return' ? a : b;
			const send = server.handle.bind(server);
			let dropped = false;
			server.handle = (device, path, ...args) => {
				const pending = server.handoff?.delivered === false;
				const reply = send(device, path, ...args);
				if (device === target.id && pending && server.handoff?.delivered) {
					dropped = true;
					throw new TypeError('Lost the sync carrying the start');
				}
				return reply;
			};
			void target.media.playCurrent();
			await until(() => dropped && !target.connect.moving);
			server.handle = send;
			if (missed) {
				server.offline.delete(a.id);
				a.connect.refresh();
				await until(() => !a.connect.moving && peer(a, b)?.state?.position_ms === 27_000);
			}
			expect([a.playing(), b.playing(), a.requests().length]).toEqual([false, false, 1]);
		} else if (during === 'pending resume') {
			server.latencyMs = 60;
			void b.media.playCurrent();
			await until(() => server.handoff?.seq === 2);
			expect(server.handoff?.delivered).toBe(false);
			server.latencyMs = 0;
		} else {
			server.offline.add(b.id);
			const duration = during === 'expired' ? 52_500 : 43_750;
			for (let ms = 0; ms < duration; ms += 50) await step();
			if (during === 'expiry') server.commandMs = 1_500;
		}
		rig.watch();
		void a.media.playCurrent();
		if (server.offline.has(b.id)) {
			for (let ms = 0; ms < 5_000; ms += 50) await step();
			expect([a.playing(), b.playing(), a.requests().length]).toEqual([false, false, 1]);
			server.offline.delete(b.id);
			b.connect.refresh();
		}
		await until(() => a.playing() && a.ids().length === order.length);
		expect([b.playing(), seen.both, seen.unleased, a.ids()]).toEqual([false, 0, 0, order]);
		expect(a.requests().map((r) => r.track_id)).toEqual(['ed05a', 'ed05b']);
		expect(seen.from.get(a.id)).toBeCloseTo(27, 2);
	});
}

for (const ask of ['push', 'pull']) for (const lost of ['start', 'read']) for (const press of ['Play', 'move']) {
	test(`a ${ask} whose receiver never starts frees both players for the next ${press} (lost ${lost})`, async () => {
		const { server, computer, phone, tick, peer } = devices();
		await playing(computer, 4, 40);
		await tick(2_500);
		let lose = true;
		const handle = server.handle.bind(server);
		server.handle = (device, path, ...args) => {
			const reply = handle(device, path, ...args);
			const hit = lost === 'start' ? path === '/v1/me/devices/sync' && server.handoff?.delivered : path.startsWith('/v1/tracks/');
			if (lose && device === phone.id && hit) { lose = false; throw new TypeError('Failed to fetch'); }
			return reply;
		};
		const move = () => void (ask === 'push' ? computer.connect.transferTo(peer(computer, phone)) : phone.connect.playHereFromRemote());
		move();
		await tick(6_000);
		expect([lose, computer.playing(), phone.playing()]).toEqual([false, true, false]);
		expect([computer.connect.moving, phone.connect.moving]).toEqual([false, false]);
		if (press === 'Play') void computer.media.playCurrent(); else move();
		const [to, other] = press === 'Play' ? [computer, phone] : [phone, computer];
		for (let ms = 0; ms < 35_000; ms += 100) {
			await tick(100);
			expect(other.playing() && to.playing()).toBe(false);
			if (ms >= 5_000) expect([other.playing(), to.playing()]).toEqual([false, true]);
		}
		expect(to.ids()).toEqual(QUEUE.slice(4).map(({ id }) => id));
		expect(to.media.audio!.currentTime).toBe(40);
	});
}

test('a tablet that sends the computer\'s music to a phone can play it on the computer again when the phone never starts', async () => {
	const { server, computer, phone, tick, peer, join } = devices();
	const tablet = join();
	await playing(computer, 4, 40);
	await tick(4_500);
	server.beforeRead = async () => { throw new TypeError('Failed to fetch'); };
	void tablet.connect.transferTo(peer(tablet, phone));
	await tick(6_000);
	expect([computer.playing(), phone.playing(), tablet.connect.moving]).toEqual([true, false, false]);
	expect(tablet.connect.remote?.device_id).toBe(computer.id);
	await tablet.connect.control('play');
	await tick(6_000);
	expect([computer.playing(), phone.playing(), computer.media.audio!.currentTime]).toEqual([true, false, 40]);
	expect(computer.ids()).toEqual(QUEUE.slice(4).map(({ id }) => id));
});

test('two undelivered starts do not replace the original play with an older paused queue', async () => {
	const rig = owned();
	const { computer, phone, server, step, until, peer, seen } = rig;
	await playing(phone, 3, 7);
	phone.media.pauseCurrent();
	await playing(computer, 4, 27);
	computer.media.pauseCurrent();
	const order = computer.ids();
	await until(() => !!peer(computer, phone) && !!peer(phone, computer));
	const send = server.handle.bind(server);
	let lost = 0;
	server.handle = (device, path, ...args) => {
		const delivered = server.handoff?.delivered;
		const reply = send(device, path, ...args);
		if (device === phone.id && !delivered && server.handoff?.delivered) {
			lost++;
			throw new TypeError('Lost start');
		}
		return reply;
	};
	void computer.connect.transferTo(peer(computer, phone));
	await until(() => lost === 1 && !computer.connect.moving);
	void phone.media.playCurrent();
	await until(() => lost === 2 && !phone.connect.moving);
	// The computer hears on its next check that the phone never started.
	await step(2_500);
	server.handle = send;
	expect(rig.sounding()).toEqual([false, false]);
	rig.watch();
	void computer.media.playCurrent();
	await until(computer.playing);
	expect([phone.playing(), seen.both, seen.unleased, computer.ids()]).toEqual([false, 0, 0, order]);
	expect([seen.from.get(computer.id), computer.requests().at(-1)?.play_id]).toEqual([27, 'lease-2']);
});

// A song as a list on the page has it, for a member who queues it on that device.
const listed = (n: number) => musicOwner.own<CatalogueTrack>({ mbid: mbid(n), track_id: edition(n), title: `Song ${n}a`, artist: 'Fixture Band', artist_mbid: null,
	release_mbid: null, release: null, year: null, duration_ms: 200_000, medium_no: null, track_no: null, art_url: null, available: true });

/** A queue that has moved to the phone and plays there, with everything after its fourth song still loading. */
async function pendingMove(tracks = QUEUE) {
	const rig = devices();
	const slow = Promise.withResolvers<void>();
	await playing(rig.computer, 0, 27, tracks);
	rig.server.beforeRead = async (path) => { if (path.endsWith(mbid(5))) await slow.promise; };
	await rig.move(rig.computer, rig.phone);
	expect(rig.phone.ids()).toEqual(tracks.slice(0, 4).map(({ id }) => id));
	return { ...rig, finish: async () => { slow.resolve(); await rig.tick(20_000); } };
}

test('replacing a queue even with the same current object discards its pending entries', async () => {
	const { phone, finish } = await pendingMove();
	const [first, , third] = phone.queue.snapshot.tracks;
	phone.player.replaceQueue({ tracks: [first!, third!], currentIndex: 0 });
	await finish();
	expect(phone.ids()).toEqual([edition(1), edition(3)]);
});

test('a move, removal of the old first song and a new selection keep the unfinished queue', async () => {
	const { phone, tick, finish } = await pendingMove();
	phone.media.nextFromQueue();
	await tick(1_000);
	phone.player.removeQueuedTrack(0);
	phone.player.moveQueuedTrack(2, 1);
	await finish();
	expect(phone.ids()).toEqual([edition(2), edition(4), edition(3), ...QUEUE.slice(4).map(({ id }) => id)]);
});

test('removing every song that has loaded keeps those that still load', async () => {
	const { phone, finish } = await pendingMove();
	phone.media.pauseCurrent();
	for (let i = 0; i < 4; i++) phone.player.removeQueuedTrack(0);
	expect(phone.queue.snapshot.tracks).toEqual([]);
	await finish();
	expect(phone.ids()).toEqual(QUEUE.slice(4).map(({ id }) => id));
	expect(phone.playing()).toBe(false);
});

test('a song picked from a list keeps the songs that still load', async () => {
	const { phone, tick, finish } = await pendingMove();
	void playQueue(phone.player as unknown as Parameters<typeof playQueue>[0], [entry(30)], 0, musicOwner);
	await tick(2_000);
	await finish();
	expect(phone.queue.snapshot.tracks.map(({ id }) => id)).toEqual([edition(1), edition(30), ...QUEUE.slice(1).map(({ id }) => id)]);
	expect(phone.ids()[0]).toBe(edition(30));
});

test.each([['once', QUEUE], ['twice', [entry(1), entry(2), entry(1), ...QUEUE.slice(2)]]])('Play next of the moved song, queued %s, keeps the songs still loading', async (copies, tracks) => {
	const { phone, tick, finish } = await pendingMove(tracks);
	phone.media.nextFromQueue();
	await tick(1_000);
	await enqueueNext(phone.player as never, [listed(1)]);
	await finish();
	const expected = copies === 'twice' ? tracks : [entry(2), entry(1), ...tracks.slice(2)];
	expect(phone.queue.snapshot.tracks.map(({ id }) => id)).toEqual(expected.map(({ id }) => id));
});

test.each([1, 2, 3])('Play Next takes only the requested occurrences from the unfinished queue (requested %i)', async (copies) => {
	const list = [1, 2, 3, 4, 5, 6, 7, 8, 6, 9].map((n) => entry(n));
	const { phone, finish } = await pendingMove(list);
	await enqueueNext(phone.player as never, Array.from({ length: copies }, () => listed(6)));
	const next = Array(copies).fill(edition(6));
	expect(phone.ids()).toEqual([edition(1), ...next, edition(2), edition(3), edition(4)]);
	await finish();
	expect(phone.ids()).toEqual([edition(1), ...next, ...[2, 3, 4, 5, 7, 8, ...(copies === 1 ? [6] : []), 9].map((n) => edition(n))]);
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([edition(1)]);
	expect(phone.media.audio!.currentTime).toBe(27);
});

test('Play Next can supply missing credits before or after a repeat arrives without restarting playback', async () => {
	const { phone, tick, finish } = await pendingMove([1, 2, 1, 4, 5, 1, 7].map((n) => entry(n)));
	const credit = { ...listed(1), artist_mbid: mbid(91) };
	await enqueueNext(phone.player as never, [credit]);
	expect(phone.ids()).toEqual([1, 2, 1, 4].map((n) => edition(n)));
	expect(phone.queue.snapshot.tracks[2]?.artistMbid).toBe(mbid(91));
	expect(phone.requests()).toHaveLength(1);
	expect(phone.media.audio!.currentTime).toBe(27);
	phone.media.nextFromQueue();
	await tick(1_000);
	await enqueueNext(phone.player as never, [credit]);
	await finish();
	expect(phone.ids()).toEqual([2, 1, 4, 5, 1, 7].map((n) => edition(n)));
	expect(phone.queue.snapshot.tracks.filter(({ id }) => id === edition(1)).map(({ artistMbid }) => artistMbid)).toEqual([mbid(91), mbid(91), mbid(91)]);
});

test('an artist that Play Next supplies while another song starts stays with the repeat that still loads', async () => {
	const { phone, tick, finish } = await pendingMove([1, 2, 3, 4, 1, 5, 7].map((n) => entry(n)));
	const grant = phone.delayGrant();
	phone.player.playQueued(3);
	await grant.started;
	await enqueueNext(phone.player as never, [{ ...listed(1), artist_mbid: mbid(91) }]);
	grant.reply(undefined);
	await tick(1_000);
	await finish();
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([edition(1), edition(4)]);
	expect(phone.ids()).toEqual([4, 1, 5, 7].map((n) => edition(n)));
	expect(phone.queue.snapshot.tracks.filter(({ id }) => id === edition(1)).map(({ artistMbid }) => artistMbid)).toEqual([mbid(91), mbid(91)]);
});

/** A phone whose own Library has `songs`, without their artists. `artist` answers the phone's lookups. */
async function libraryMove(songs: number[], order: (library: Track[]) => Track[], artist: (n: number) => Response | object, skip?: (track: Track) => boolean) {
	const rig = devices(true, skip);
	const { server, computer, phone } = rig;
	const library = rowsFromLibrary(songs.map((n) => ({ id: mbid(n), title: `My song ${n}`, artist: 'Band' }))).map(queuedRow);
	phone.queue.adoptCatalogueTracks(library.map(({ id }) => id));
	phone.player.replaceQueue({ tracks: library, currentIndex: 0 });
	const asked: number[] = [];
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...args) => {
		const n = Number(/^\/v1\/tracks\/.*?(\d{1,12})$/.exec(path)?.[1]);
		if (device !== phone.id || !songs.includes(n)) return handle(device, path, ...args);
		asked.push(n);
		const answer = artist(n);
		// The catalogue can prefer another edition of the same recording.
		return answer instanceof Response ? answer : Response.json({ ...listed(n), track_id: mbid(n + 50), ...answer });
	};
	const tracks = order(library);
	await playing(computer, 0, 27, tracks);
	return { ...rig, library, tracks, asked };
}

test('a Library song that arrives without its artist learns it, and stays the edition that the member has', async () => {
	const { computer, phone, move, library } = await libraryMove([5], (own) => [entry(1), ...own, entry(2)], () => ({ artist_mbid: mbid(90) }));
	await move(computer, phone);
	expect(phone.queue.snapshot.tracks[1]).toEqual({ ...library[0], artistMbid: mbid(90) });
	expect(phone.ids()).toEqual([edition(1), mbid(5), edition(2)]);
	expect(phone.requests()).toHaveLength(1);
});

test('playback does not wait for the artists of Library songs', async () => {
	const { server, computer, phone, move, tracks } = await libraryMove([1, 2, 3, 4, 5, 6], (own) => own, () => ({ artist_mbid: mbid(90) }));
	server.beforeRead = () => new Promise(() => {});
	await move(computer, phone);
	expect([computer.playing(), phone.playing(), phone.media.audio!.currentTime]).toEqual([false, true, 27]);
	expect(phone.ids()).toEqual(tracks.map(({ id }) => id));
	expect(phone.queue.snapshot.tracks.every((track) => track.artistUnknown)).toBe(true);
});

test('a slow lookup holds up the artist of no other Library song, and keeps what the player says', async () => {
	const { server, computer, phone, move, tick } = await libraryMove([1, 2, 3, 4, 5, 6], (own) => own, () => ({ artist_mbid: mbid(90) }));
	const slow = Promise.withResolvers<void>();
	server.beforeRead = async (path) => { if (path.endsWith(mbid(3))) await slow.promise; };
	await move(computer, phone);
	await tick(1_000);
	const unknown = () => phone.queue.snapshot.tracks.filter((track) => track.artistUnknown).map(({ id }) => id);
	expect(unknown()).toEqual([mbid(3)]);
	phone.player.announceQueue('Added to queue.', true);
	slow.resolve();
	await tick(1_000);
	expect(unknown()).toEqual([]);
	expect(phone.player.queueAnnouncement.text).toBe('Added to queue.');
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([mbid(1)]);
});

test.each([1, 3])('an outage while the artist of song %i is looked up keeps playback and every repeat, and ends in its credit', async (refused) => {
	let offline = true;
	const { computer, phone, move, tick, library, tracks } = await libraryMove([1, 2, 3, 4, 5, 6], (own) => [...own, own[refused - 1]!], (n) => n !== refused ? { artist_mbid: mbid(90) }
		: offline ? Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 }) : { artist_mbid: mbid(91) });
	await move(computer, phone);
	expect([phone.playing(), phone.media.audio!.currentTime]).toEqual([true, 27]);
	expect(phone.ids()).toEqual(tracks.map(({ id }) => id));
	for (const at of [refused - 1, tracks.length - 1]) expect(phone.queue.snapshot.tracks[at]).toEqual({ ...library[refused - 1], artistUnknown: true });
	for (let i = 0; i < 2; i++) {
		const audio = phone.media.audio!;
		Object.assign(audio, { currentTime: audio.duration, ended: true, paused: true });
		for (const type of ['pause', 'ended']) audio.dispatchEvent(new Event(type));
		await tick(2_000);
	}
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([1, 2, 3].map(mbid));
	phone.media.pauseCurrent();
	offline = false;
	await tick(40_000);
	expect(phone.playing()).toBe(false);
	expect(phone.requests()).toHaveLength(3);
	expect(phone.queue.snapshot.tracks).toEqual(tracks.map((track) => ({ ...track, artistMbid: track.id === mbid(refused) ? mbid(91) : mbid(90) })));
});

for (const outage of [false, true]) test.each([
	['no artist', () => ({}), undefined], ['no such song', () => new Response(null, { status: 404 }), undefined],
	['a refusal', () => new Response(null, { status: 403 }), true], ['another recording', () => ({ mbid: mbid(9), artist_mbid: mbid(90) }), true]
] as const)(`the catalogue answers with %s once${outage ? ', after an outage' : ''}, and is not asked again`, async (_, answer, unknown) => {
	let failing: boolean = outage;
	const { computer, phone, move, tick, asked, tracks } = await libraryMove([1, 2, 3, 4], (own) => [...own, own[1]!], (n) => {
		if (n !== 2) return { artist_mbid: mbid(90) };
		if (failing) { failing = false; return new Response(null, { status: 503 }); }
		return answer();
	});
	await move(computer, phone);
	await tick(90_000);
	expect(phone.ids()).toEqual(tracks.map(({ id }) => id));
	expect([1, 4].map((at) => phone.queue.snapshot.tracks[at]!.artistUnknown)).toEqual([unknown, unknown]);
	expect(asked.filter((n) => n === 2)).toHaveLength(outage ? 2 : 1);
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([mbid(1)]);
});

test('a lone paused device resumes its loaded song offline and halts when another took over on reconnect', async () => {
	const { computer, phone, server, step, until } = owned();
	// Only the computer stays signed in so it knows it is alone.
	phone.window.dispatchEvent(new Event('pagehide'));
	server.forget(phone.id);
	await playing(computer, 0, 12);
	await until(() => computer.playing());
	await step(2_500);
	computer.media.pauseCurrent();
	expect(computer.playing()).toBe(false);

	const own = computer.fetchFn.getMockImplementation()!;
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') throw new TypeError('Failed to fetch');
		return own(path, init);
	});
	await computer.media.playCurrent();
	expect([computer.playing(), computer.player.queueAnnouncement.text]).toEqual([true, 'Playing Song 1a.']);

	// HTTP refusals never bypass the server lease check, even when alone.
	computer.media.pauseCurrent();
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') return Response.json({ code: 'unavailable', message: 'Down', retryable: true }, { status: 503 });
		return own(path, init);
	});
	await computer.media.playCurrent();
	expect([computer.playing(), computer.player.queueAnnouncement.text]).toEqual([false, 'Could not start playback.']);

	// Resume offline again, then let another device take over while the computer cannot reach the API.
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') throw new TypeError('Failed to fetch');
		return own(path, init);
	});
	await computer.media.playCurrent();
	expect(computer.playing()).toBe(true);
	server.offline.add(computer.id);
	phone.window.dispatchEvent(new Event('pageshow'));
	await playing(phone, 3, 5);
	await until(phone.playing);
	// Reconnect: the computer learns the other device took the lease and stops.
	computer.fetchFn.mockImplementation(own);
	server.offline.delete(computer.id);
	computer.window.dispatchEvent(new Event('online'));
	await until(() => !computer.playing());
	expect([computer.playing(), phone.playing()]).toEqual([false, true]);
});

test('a paused device beside another page stays paused when /v1/plays is unreachable', async () => {
	const { computer, phone, step, until } = owned();
	await playing(computer, 0, 12);
	computer.media.pauseCurrent();
	await playing(phone, 3, 5);
	phone.media.pauseCurrent();
	await until(() => computer.connect.others.some(({ device_id }) => device_id === phone.id));
	const own = computer.fetchFn.getMockImplementation()!;
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') throw new TypeError('Failed to fetch');
		return own(path, init);
	});
	await computer.media.playCurrent();
	await step(200);
	expect([computer.playing(), computer.player.queueAnnouncement.text]).toEqual([false, 'Could not start playback.']);
});

test('a lone device started via handoff resumes its loaded song offline after its pause sync completes', async () => {
	const { computer, phone, server, step, until } = owned();
	// Start on phone first, then take over on computer so computer has delivered.seq === seen.
	await playing(phone, 0, 12);
	await until(phone.playing);
	pick(computer, 3);
	await until(() => computer.playing() && !phone.playing());
	// Phone leaves so computer is alone again.
	phone.window.dispatchEvent(new Event('pagehide'));
	server.forget(phone.id);
	await until(() => computer.connect.others.length === 0);
	// Pause while online and let the pause sync finish (self-yields via AsksAfterPause).
	computer.media.pauseCurrent();
	await step(1_000);
	expect(computer.playing()).toBe(false);

	const own = computer.fetchFn.getMockImplementation()!;
	server.offline.add(computer.id);
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') throw new TypeError('Failed to fetch');
		return own(path, init);
	});
	const resuming = computer.media.playCurrent();
	await step(2_000);
	await resuming;
	expect([computer.playing(), computer.player.queueAnnouncement.text]).toEqual([true, 'Playing Song 4a.']);

	// HTTP refusals still leave the device paused even when alone and self-yielded.
	computer.media.pauseCurrent();
	await step(1_000);
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') return Response.json({ code: 'unavailable', message: 'Down', retryable: true }, { status: 503 });
		return own(path, init);
	});
	const refused = computer.media.playCurrent();
	await step(2_000);
	await refused;
	expect([computer.playing(), computer.player.queueAnnouncement.text]).toEqual([false, 'Could not start playback.']);

	// Resume offline again, then let phone take over while computer is offline; reconnect must halt computer.
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') throw new TypeError('Failed to fetch');
		return own(path, init);
	});
	const again = computer.media.playCurrent();
	await step(2_000);
	await again;
	expect(computer.playing()).toBe(true);
	phone.window.dispatchEvent(new Event('pageshow'));
	await playing(phone, 1, 5);
	await until(phone.playing);
	computer.fetchFn.mockImplementation(own);
	server.offline.delete(computer.id);
	computer.window.dispatchEvent(new Event('online'));
	await until(() => !computer.playing());
	expect([computer.playing(), phone.playing()]).toEqual([false, true]);
});

test('a device yielded to another device stays paused offline even after that device leaves', async () => {
	const { computer, phone, server, step, until } = owned();
	await playing(computer, 0, 12);
	await until(computer.playing);
	// Hand off to phone so computer holds yielded.to === phone.id.
	pick(phone, 3);
	await until(() => phone.playing() && !computer.playing());
	phone.window.dispatchEvent(new Event('pagehide'));
	server.forget(phone.id);
	await until(() => computer.connect.others.length === 0);
	const own = computer.fetchFn.getMockImplementation()!;
	server.offline.add(computer.id);
	computer.fetchFn.mockImplementation(async (path, init) => {
		if (String(path) === '/v1/plays') throw new TypeError('Failed to fetch');
		return own(path, init);
	});
	const resuming = computer.media.playCurrent();
	await step(2_000);
	await resuming;
	expect(computer.playing()).toBe(false);
});

/** The computer, a phone and a tablet, with the music on `from` and a move of it from the computer's picker to the third one. */
async function moveOut(from: 'here' | 'phone', fails: boolean) {
	const rig = owned(1), { server, computer, phone, all, peer, until, step } = rig, tablet = all[2]!;
	const [source, target] = from === 'here' ? [computer, phone] : [phone, tablet];
	await playing(source, 0, 10);
	await until(() => rig.computer.connect.others.length === 2 && (from === 'here' || computer.connect.remote?.device_id === phone.id));
	if (fails) server.offline.add(target.id);
	const wait = async (ms: number) => { for (let at = 0; at < ms; at += 50) await step(); };
	return { ...rig, tablet, source, target, wait, move: () => void computer.connect.transferTo(peer(computer, target)),
		on: () => [computer, phone, tablet].filter((device) => device.playing()).map((device) => device === computer ? 'computer' : device === phone ? 'phone' : 'tablet') };
}

for (const from of ['here', 'phone'] as const) for (const fails of [false, true]) for (const after of [50, 2_500]) {
	test(`a row pressed here ${after} ms after a move from ${from} that ${fails ? 'fails' : 'works'} is what plays`, async () => {
		const { computer, seen, watch, move, wait, on } = await moveOut(from, fails);
		watch();
		move();
		await wait(after);
		pick(computer, 21);
		await wait(50_000);
		expect([on(), computer.ids()[0], seen.both, computer.connect.moving]).toEqual([['computer'], QUEUE[21]!.id, 0, false]);
	});
}

test.each([['Next', false, 1], ['Next, then a pause', true, 1], ['a pause', true, 0]] as const)('%s pressed here during a move from here decides what plays when it fails', async (_, pauses, at) => {
	const { computer, move, wait, on } = await moveOut('here', true);
	move();
	await wait(1_000);
	expect(on()).toEqual([]);
	if (at) computer.media.nextFromQueue();
	if (pauses) computer.media.pauseCurrent();
	await wait(40_000);
	expect([on(), computer.ids()[0]]).toEqual([pauses ? [] : ['computer'], QUEUE[at]!.id]);
});

test.each([['Play', 'play', true, 0], ['Next', 'next', false, 1]] as const)('%s in the bar just before a move that fails counts: the phone plays on', async (_, press, paused, at) => {
	const { computer, phone, move, wait, on } = await moveOut('phone', true);
	if (paused) {
		await computer.connect.control('pause');
		await wait(3_000);
		expect(on()).toEqual([]);
	}
	await computer.connect.control(press);
	move();
	await wait(45_000);
	expect([on(), phone.ids()[0]]).toEqual([['phone'], QUEUE[at]!.id]);
});

/** Music that the phone plays comes here, and its songs take `readMs` to look up. */
async function moveIn(way: 'Play here' | 'sent by the phone', readMs: number) {
	const rig = await moveOut('phone', false), { server, computer, phone, peer, until, watch } = rig;
	server.readMs = readMs;
	watch();
	if (way === 'Play here') void computer.connect.playHereFromRemote();
	else void phone.connect.transferTo(peer(phone, computer));
	await until(() => server.handoff?.delivered === true);
	return rig;
}

for (const way of ['Play here', 'sent by the phone'] as const) {
	for (const [readMs, after] of [[400, 100], [4_000, 2_500]] as const) test(`a row picked while moved music loads here keeps playing (${way}, after ${after} of ${readMs} ms)`, async () => {
		const { computer, seen, wait, on } = await moveIn(way, readMs);
		await wait(after);
		pick(computer, 21);
		await wait(150);
		expect([computer.playing(), computer.ids()[0]]).toEqual([true, QUEUE[21]!.id]);
		const starts = approvals(computer);
		await wait(40_000);
		expect([on(), computer.ids().slice(0, 5), approvals(computer), seen.both, computer.connect.moving]).toEqual([['computer'], QUEUE.slice(21).map(({ id }) => id), starts, 0, false]);
	});

	for (const works of [true, false]) test(`a row picked just before moved music has loaded here ${works ? 'plays, however slowly it starts' : 'leaves that music to play when it is refused'} (${way})`, async () => {
		const { computer, seen, wait, on } = await moveIn(way, 400);
		const grant = computer.fetchFn.getMockImplementation()!;
		computer.fetchFn.mockImplementation(async (path, init) => {
			if (String(path) !== '/v1/plays' || JSON.parse(String(init?.body)).track_id !== QUEUE[21]!.id) return grant(path, init);
			await new Promise((done) => setTimeout(done, 3_000));
			return works ? grant(path, init) : new Response(null, { status: 503 });
		});
		await wait(200);
		pick(computer, 21);
		await wait(40_000);
		expect([on(), computer.ids()[0], seen.both]).toEqual([['computer'], QUEUE[works ? 21 : 0]!.id, 0]);
	});

	test(`of two rows picked while moved music loads here, the last one plays (${way})`, async () => {
		const { computer, wait, on } = await moveIn(way, 1_000);
		await wait(100);
		pick(computer, 21);
		await wait(300);
		pick(computer, 9);
		await wait(40_000);
		expect([on(), computer.ids()[0]]).toEqual([['computer'], QUEUE[9]!.id]);
	});

	test(`moved music that loads slowly here plays when nothing is picked (${way})`, async () => {
		const { computer, seen, wait, on } = await moveIn(way, 4_000);
		await wait(40_000);
		expect([on(), computer.ids()[0], seen.both, computer.connect.moving]).toEqual([['computer'], QUEUE[0]!.id, 0, false]);
	});
}

for (const latency of [0, 50, 200]) for (const [presses, plays] of [['nothing', true], ['Pause', false], ['Pause, Play', true], ['Pause, Play, Pause', false]] as const) for (const after of [50, 2_000]) {
	test(`${presses} pressed here ${after} ms into a move from here decides whether the music goes on when the move fails (${latency} ms each way)`, async () => {
		const { server, computer, move, wait, on } = await moveOut('here', true);
		server.latencyMs = latency;
		move();
		await wait(after);
		if (after < latency) expect(computer.playing()).toBe(true);
		for (const press of presses.split(', ')) {
			if (press === 'Pause') computer.media.pauseCurrent();
			else if (press === 'Play') void computer.media.playCurrent();
			await wait(200);
		}
		await wait(50_000);
		expect(on()).toEqual(plays ? ['computer'] : []);
	});
}

type Press = 'Pause' | 'Play' | 'a row';
const PRESSES: Press[][] = [['Pause'], ['a row'], ['Pause', 'Play'], ['Play', 'Pause'], ['a row', 'Pause'], ['Pause', 'a row']];
async function pressHere({ computer, wait }: Awaited<ReturnType<typeof moveOut>>, presses: readonly Press[]) {
	for (const press of presses) {
		if (press === 'a row') pick(computer, 21);
		else if (press === 'Play') void computer.media.playCurrent();
		else computer.media.pauseCurrent();
		await wait(300);
	}
}

for (const way of ['taken with Play here', 'sent by the phone'] as const) for (const slow of ['songs', 'approval'] as const) for (const presses of PRESSES) {
	test(`music ${way}, ${presses.join(', then ')} pressed here while its ${slow} load: the last press decides`, async () => {
		const rig = await moveOut('phone', false), { server, computer, phone, delay, peer, until, watch, wait, on, seen } = rig;
		if (slow === 'songs') server.readMs = 2_000;
		else delay.grantMs = 2_000;
		if (way === 'sent by the phone') void phone.connect.transferTo(peer(phone, computer));
		else void computer.connect.playHereFromRemote();
		await until(() => server.handoff?.delivered === true);
		await wait(100);
		watch();
		await pressHere(rig, presses);
		// Longer than an unanswered handoff counts, so a device that made way has had time to come back.
		await wait(45_000);
		// A row that was paused before its approval came was never selected.
		const row = presses.includes('a row') && (slow === 'songs' || presses.at(-1) === 'a row');
		expect([on(), computer.ids()[0], seen.both, computer.connect.moving]).toEqual([presses.at(-1) === 'Pause' ? [] : ['computer'], QUEUE[row ? 21 : 0]!.id, 0, false]);
	});
}

for (const fails of [true, false]) for (const [when, latency, after] of [['before', 300, 50], ['after', 0, 1_000]] as const) for (const presses of PRESSES) {
	test(`${presses.join(', then ')} pressed here ${when} the API has a move from here that ${fails ? 'fails' : 'works'}: the last press decides`, async () => {
		const rig = await moveOut('here', fails), { server, computer, watch, move, wait, on, seen } = rig;
		server.latencyMs = latency;
		watch();
		move();
		await wait(after);
		expect(computer.playing()).toBe(when === 'before');
		await pressHere(rig, presses);
		await wait(50_000);
		const row = presses.includes('a row'), silent = presses.at(-1) === 'Pause';
		// Play and Pause here say nothing about the other device. Only a row keeps the music here when the move works.
		expect([on(), computer.ids()[0], seen.both, computer.connect.moving])
			.toEqual([!fails && !row ? ['phone'] : silent ? [] : ['computer'], QUEUE[row ? 21 : 0]!.id, 0, false]);
	});
}

for (const how of ['is refused', 'loses its reply', 'cannot start there'] as const) for (const sounds of [true, false]) for (const latency of [0, 200]) for (const presses of [[], ['Play'], ...PRESSES.slice(2, 4)] as Press[][]) {
	test(`${presses.join(', then ') || 'nothing'} pressed here during a move of ${sounds ? 'playing' : 'paused'} music that ${how}: the last press decides (${latency} ms each way)`, async () => {
		const rig = await moveOut('here', how !== 'is refused'), { server, computer, watch, move, wait, on, seen } = rig;
		if (!sounds) computer.media.pauseCurrent();
		await wait(4_000);
		server.latencyMs = latency;
		const handle = server.handle.bind(server);
		let asked = 0;
		server.handle = (device, path, ...rest) => {
			if (device !== computer.id || !path.endsWith('/handoff') || path.includes(computer.id) || asked++) return handle(device, path, ...rest);
			if (how === 'is refused') return Response.json({ code: 'unavailable', message: 'Unavailable', retryable: true }, { status: 503 });
			const reply = handle(device, path, ...rest);
			if (how === 'loses its reply') throw new TypeError('Failed to fetch');
			return reply;
		};
		watch();
		move();
		await wait(50);
		await pressHere(rig, presses);
		await wait(50_000);
		const plays = presses.length ? presses.at(-1) === 'Play' : sounds;
		expect([asked, on(), computer.ids()[0], seen.both, computer.connect.moving]).toEqual([1, plays ? ['computer'] : [], QUEUE[0]!.id, 0, false]);
	});
}

for (const move of ['Play here', 'a move from here that fails', 'a move from here that works'] as const) for (const latency of [0, 300]) for (const then of ['', 'Pause', 'another row', 'another row and Pause'] as const) {
	test(`the queue is edited while a song picked in it during ${move} opens${then && `, then ${then}`}: the last press decides (${latency} ms each way)`, async () => {
		const rig = await moveOut(move === 'Play here' ? 'phone' : 'here', move.endsWith('fails')), { server, computer, delay, until, watch, wait, on, seen } = rig;
		const { player } = computer, tracks = () => player.queue.snapshot.tracks;
		server.latencyMs = latency;
		delay.grantMs = 3_000;
		watch();
		if (move === 'Play here') {
			void computer.connect.playHereFromRemote();
			await until(() => tracks().length > 8 && approvals(computer) > 0);
		} else rig.move();
		await wait(100);
		const song = tracks()[5]!.id, other = tracks()[7]!.id, before = approvals(computer);
		player.playQueued(5);
		await until(() => approvals(computer) > before);
		expect(player.moveQueuedTrack(6, 3)).toBe(true);
		await wait(200);
		const silent = then.endsWith('Pause');
		if (then.startsWith('another row')) player.playQueued(7);
		if (silent) computer.media.pauseCurrent();
		await wait(60_000);
		expect([on(), seen.both, computer.connect.moving]).toEqual([silent ? [] : ['computer'], 0, false]);
		if (!silent) expect(currentTrack(player.queue.snapshot)?.id).toBe(then ? other : song);
	});
}

for (const fails of [true, false]) for (const when of ['waits for its turn', 'opens'] as const) for (const shared of [true, false]) for (const [name, edit, at, song] of [
	['it moves', (player) => player.moveQueuedTrack(5, 12), 12, 6],
	['its other copy moves before it', (player) => player.moveQueuedTrack(9, 2), 6, 6],
	['a newer row is picked and moves down', (player) => { player.playQueued(7); return player.moveQueuedTrack(9, 2); }, 8, 8],
	['it is taken out', (player) => player.removeQueuedTrack(5), undefined, 7]
] as [string, (player: ReturnType<typeof devices>['computer']['player']) => boolean, number | undefined, number][]) {
	test(`a repeated song is picked during a move from here that ${fails ? 'fails' : 'works'}, and while it ${when}, ${name} (one object: ${shared})`, async () => {
		const rig = await moveOut('here', fails), { server, computer, delay, until, watch, wait, on, seen } = rig, { player, queue } = computer;
		const tracks = [...queue.snapshot.tracks];
		tracks[9] = shared ? tracks[5]! : { ...tracks[5]! };
		player.replaceQueue({ ...queue.snapshot, tracks });
		server.latencyMs = 300;
		// The answer to the first start comes long after the edit.
		delay.grantMs = 3_000;
		watch();
		rig.move();
		await wait(100);
		const before = approvals(computer);
		player.playQueued(5);
		computer.connect.changed();
		if (when === 'opens') await until(() => approvals(computer) > before);
		else await wait(100);
		const asked = computer.requests().length;
		expect(approvals(computer) > before).toBe(when === 'opens');
		expect(edit(player)).toBe(true);
		computer.connect.changed();
		await wait(60_000);
		expect([currentTrack(queue.snapshot)?.id, seen.both, computer.connect.moving]).toEqual([edition(song), 0, false]);
		if (at === undefined) expect(computer.requests().slice(asked).map(({ track_id }) => track_id)).not.toContain(edition(6));
		else expect([on(), queue.snapshot.currentIndex]).toEqual([['computer'], at]);
	});
}

test.each([['k', 1], ['k', 2], [' ', 1], [' ', 2]] as const)('the key "%s" pressed here %i times during a move that fails counts like the buttons', async (key, times) => {
	const { server, computer, move, wait, on } = await moveOut('here', true);
	server.latencyMs = 300;
	move();
	await wait(50);
	for (let press = 0; press < times; press++) {
		// The first press pauses the song that still plays, and the second one plays it.
		const event = { key, target: { tagName: 'BODY' }, preventDefault() {} } as unknown as KeyboardEvent;
		handleAppShortcut(event, Object.create(computer.player, { connect: { value: computer.connect } }) as AppPlayer, { isOpen: () => false, open() {} }, { querySelector: () => null, querySelectorAll: () => [] } as unknown as Document);
		await wait(100);
	}
	await wait(50_000);
	expect(on()).toEqual(times === 2 ? ['computer'] : []);
});

test.each(['Play here', 'a row'] as const)('Pause pressed while %s waits for the phone to stop leaves both silent, and Play then goes on here', async (what) => {
	const rig = await moveOut('phone', false), { server, computer, phone, watch, wait, on, seen } = rig;
	phone.media.audio!.currentTime = 40;
	server.latencyMs = 300;
	watch();
	if (what === 'a row') pick(computer, 21);
	else void computer.connect.playHereFromRemote();
	await wait(300);
	expect(on()).toEqual(['phone']);
	await pressHere(rig, ['Pause']);
	await wait(45_000);
	expect([on(), computer.ids()[0]]).toEqual([[], QUEUE[what === 'a row' ? 21 : 0]!.id]);
	void computer.media.playCurrent();
	await wait(5_000);
	expect([on(), computer.ids()[0], seen.both]).toEqual([['computer'], QUEUE[what === 'a row' ? 21 : 0]!.id, 0]);
	const place = computer.media.audio!.currentTime;
	if (what === 'a row') expect(place).toBeLessThan(6);
	else expect(place).toBeGreaterThanOrEqual(40);
});

test('music that the phone sends here plays, although a Play of this device was paused just before', async () => {
	const { server, computer, phone, peer, until, wait, on } = await moveOut('phone', false);
	void computer.connect.playHereFromRemote();
	await wait(50);
	const own = server.handoff!.seq;
	computer.media.pauseCurrent();
	void phone.connect.transferTo(peer(phone, computer));
	await until(() => server.handoff!.seq > own);
	await wait(20_000);
	expect([on(), computer.ids()[0]]).toEqual([['computer'], QUEUE[0]!.id]);
});

const hideArtist = (track: Track) => !!track.artistUnknown || track.artistMbid === mbid(90);

async function finishSong({ media }: ReturnType<typeof devices>['phone']) {
	const audio = media.audio!;
	Object.assign(audio, { currentTime: audio.duration, ended: true, paused: true });
	for (const type of ['pause', 'ended']) audio.dispatchEvent(new Event(type));
	await vi.advanceTimersByTimeAsync(1_000);
}

test('an unnamed edition keeps the recording artist and is skipped when hidden', async () => {
	const { server, computer, phone, move } = devices(true, hideArtist);
	const handle = server.handle.bind(server);
	server.handle = (device, path, ...args) => path.endsWith(mbid(5))
		? Response.json({ ...listed(5), artist_mbid: mbid(90) }) : handle(device, path, ...args);
	await playing(computer, 0, 27, [entry(1), entry(5, 'b'), entry(2)]);
	await move(computer, phone);
	await finishSong(phone);
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([edition(1), edition(2)]);
	expect(phone.queue.snapshot.tracks[1]).toMatchObject({ title: 'Unknown track', id: edition(5, 'b'), artistMbid: mbid(90) });
});

test.each(['allowed', 'hidden', 'pause', 'pick', 'move'])('a transferred song ends before the artist answers: %s', async (action) => {
	const { server, computer, phone, move, tick } = await libraryMove([5], (own) => [entry(1), ...own],
		() => ({ artist_mbid: mbid(action === 'hidden' ? 90 : 91) }), hideArtist);
	const slow = Promise.withResolvers<void>();
	server.beforeRead = async (path) => { if (path.endsWith(mbid(5))) await slow.promise; };
	await move(computer, phone);
	await finishSong(phone);
	expect(phone.playing()).toBe(false);
	if (action === 'pause') phone.media.pauseCurrent();
	if (action === 'pick') await playing(phone, 0, 0, [entry(3)]);
	if (action === 'move') {
		await move(phone, computer);
		expect(computer.playing()).toBe(true);
	}
	const before = phone.requests().length;
	slow.resolve();
	await tick(6_000);
	expect(phone.requests().slice(before).map(({ track_id }) => track_id)).toEqual(action === 'allowed' ? [mbid(5)] : []);
	expect(phone.playing()).toBe(action === 'allowed' || action === 'pick');
});

test('failed lookups stay blocked until a retry skips the hidden artist and finds an allowed song', async () => {
	let offline = true;
	const { computer, phone, move, tick } = await libraryMove([5, 6], (own) => [entry(1), ...own],
		(n) => offline ? new Response(null, { status: 503 }) : { artist_mbid: mbid(n === 5 ? 90 : 91) }, hideArtist);
	await move(computer, phone);
	await finishSong(phone);
	await tick(40_000);
	expect(phone.playing()).toBe(false);
	expect(phone.requests()).toHaveLength(1);
	offline = false;
	await tick(40_000);
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([edition(1), mbid(6)]);
	expect(phone.playing()).toBe(true);
});

test('a radio asked for before a move keeps out of the queue that the move brought', async () => {
	const { computer, phone, tick, move } = devices();
	const songs = Promise.withResolvers<unknown>();
	const get = vi.fn(() => songs.promise);
	const { owner } = createTestListener({ get });
	await playing(computer, 1, 27);
	const order = computer.ids();
	const started = startRadio(phone.player as never, [owner.own({ kind: 'track' as const, mbid: mbid(9) })], 'Song 9');
	await tick(1);
	expect(get).toHaveBeenCalledOnce();
	await move(computer, phone);
	expect(phone.ids()).toEqual(order);
	songs.resolve({ items: [listed(9), listed(10)] });
	await started;
	await tick(5_000);
	expect(phone.ids()).toEqual(order);
	expect(phone.requests().map(({ track_id }) => track_id)).toEqual([order[0]]);
	expect([computer.playing(), phone.playing(), phone.media.audio!.currentTime]).toEqual([false, true, 27]);
});
