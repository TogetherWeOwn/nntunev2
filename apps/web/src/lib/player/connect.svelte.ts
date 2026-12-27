import { untrack } from 'svelte';
import { fromStore } from 'svelte/store';
import { ApiClient, ApiError } from '../api/client.js';
import { isMbid, parseTrack, type CatalogueTrack } from '../catalogue/client.js';
import type { DeviceTrackId, PlayId, RecordingId } from '../catalogue/ids.js';
import { queuedTrack } from '../catalogue/play.js';
import type { createPlayerController } from './controller.svelte.js';
import { activeDevice, describeDevice, isPlaying, nameDevices, positionAfter } from './devices.js';
import type { DeviceCommand, DevicesApi, DeviceState, DeviceSync, MemberDevice } from './devicesApi.js';
import { selectTrack, type QueueState } from './queue.js';

type Player = ReturnType<typeof createPlayerController>;
type Api = DevicesApi & Pick<ApiClient, 'get'>;

const wireId = ({ id, recordingMbid }: { id: PlayId; recordingMbid?: RecordingId }): DeviceTrackId => recordingMbid && recordingMbid !== (id as string) ? `${recordingMbid}_${id}` : (id as string);
const parseWire = (wire: DeviceTrackId): { recording: RecordingId; edition?: PlayId } => {
	const at = wire.indexOf('_');
	return at < 0 ? { recording: wire as string } : { recording: wire.slice(0, at), edition: wire.slice(at + 1) };
};

const QUICK_MS = 400;
const RETRY_MS = 15_000;
const THROTTLED_MS = 1_000;
const HIDDEN_MS = 15_000;
const CONFIRM_MS = 20_000;
const TRANSFER_QUEUE = 20;
const STOP_STATUSES = new Set([401, 403, 404]);
const PIN_MS = 6_000;

async function fetchBoundTracks(
	client: Pick<ApiClient, 'get'>,
	ids: readonly RecordingId[],
	signal: AbortSignal,
	cache: Map<RecordingId, CatalogueTrack | null>
) {
	const todo = [...new Set(ids)].filter((mbid) => !cache.has(mbid));
	let next = 0;
	const lane = async () => {
		for (let mbid = todo[next++]; mbid; mbid = todo[next++]) {
			if (!isMbid(mbid)) { cache.set(mbid, null); continue; }
			try {
				cache.set(mbid, parseTrack(await client.get(`/v1/tracks/${mbid}`, undefined, signal)));
			} catch (cause) {
				if (cause instanceof ApiError && cause.status === 404) cache.set(mbid, null);
				else throw cause;
			}
		}
	};
	await Promise.all(Array.from({ length: Math.min(4, todo.length) }, lane));
	return cache;
}

const defaultApi = ({ owner, binding }: NonNullable<Player['device']>): Api => {
	const client = new ApiClient({ baseUrl: '', session: { owner, binding } });
	let loaded: DevicesApi | undefined;
	const load = async () => (loaded ??= (await import('./devicesApi.js')).createDevicesApi(client));
	return {
		get: client.get.bind(client),
		syncDevices: async (body, signal) => (await load()).syncDevices(body, signal),
		sendDeviceCommand: async (deviceId, command) => (await load()).sendDeviceCommand(deviceId, command),
		// pagehide cannot wait for this chunk to download; with none loaded, nothing was ever reported.
		forgetDevice: async (deviceId) => loaded?.forgetDevice(deviceId)
	};
};

export function createDeviceConnect(player: Player, makeApi: (device: NonNullable<Player['device']>) => Api = defaultApi) {
	const { media, queue } = player;
	const sound = fromStore(media.sound.state);
	const self = typeof navigator === 'undefined' ? { label: 'Browser', kind: 'desktop' as const }
		: describeDevice(navigator.userAgent, navigator.maxTouchPoints);

	let devices = $state.raw<MemberDevice[]>([]);
	let receivedAt = $state.raw(0);
	let resumableId = $state.raw<string>();
	let waiting = $state.raw(false);
	const playing = $derived(player.transportStatus === 'playing' || player.transportStatus === 'starting' || player.transportStatus === 'retrying');
	const others = $derived(nameDevices(devices.filter((device) => !device.is_self)));
	const active = $derived(playing ? undefined : activeDevice(others));
	const remote = $derived(active ?? others.find((device) => device.device_id === resumableId && device.state?.track_id));

	let api: Api | undefined;
	let mine: NonNullable<Player['device']> | undefined;
	let lifetime = new AbortController();
	let timer: ReturnType<typeof setTimeout> | undefined;
	let busy = false, again = false, stopped = false, throttled = false;
	let pinned: { id: string; until: number; paused?: boolean; volume?: number } | undefined;
	let commands = Promise.resolve();
	const known = new Map<string, CatalogueTrack | null>();
	let owed = false;
	let fastUntil = 0;
	let moving = $state.raw(false);
	let watch: { check: (rows: MemberDevice[]) => void; cancel: () => void } | undefined;

	const hidden = () => document.visibilityState !== 'visible';
	const runnable = () => !stopped && (!hidden() || playing || owed || !!player.selection.track);

	function localState(): DeviceState | undefined {
		const track = player.selection.track;
		if (!track) return undefined;
		const seconds = media.audio?.currentTime;
		return { track_id: wireId(track), position_ms: Math.round((Number.isFinite(seconds) ? seconds! : 0) * 1000),
			paused: !playing, volume: Math.round(sound.current.volume * 100) };
	}

	function schedule(delay: number): void {
		clearTimeout(timer);
		timer = runnable() ? setTimeout(() => void sync(), delay) : undefined;
	}

	function kick(delay = QUICK_MS): void {
		if (!api) return;
		if (busy) again = true;
		else schedule(delay);
	}

	function receive(reply: DeviceSync): void {
		const now = Date.now();
		if (pinned && pinned.until < now) pinned = undefined;
		const pin = pinned;
		devices = reply.devices.map((device) => {
			if (!pin || pin.id !== device.device_id || !device.state) return device;
			let { state } = device;
			if (pin.paused !== undefined) { if (state.paused === pin.paused) pin.paused = undefined; else state = { ...state, paused: pin.paused }; }
			if (pin.volume !== undefined) { if (state.volume === pin.volume) pin.volume = undefined; else state = { ...state, volume: pin.volume }; }
			return state === device.state ? device : { ...device, state };
		});
		if (pin && pin.paused === undefined && pin.volume === undefined) pinned = undefined;
		receivedAt = performance.now();
		watch?.check(devices);
		const session = mine;
		for (const command of reply.commands) commands = commands.then(() => (session === mine ? apply(command) : undefined)).catch(() => undefined);
	}

	async function sync(): Promise<void> {
		timer = undefined;
		const client = api, session = mine;
		if (!client || !session || !runnable()) return;
		if (busy) { again = true; return; }
		busy = true;
		owed = false;
		let reply: DeviceSync | undefined;
		try {
			const state = localState();
			reply = await client.syncDevices({ device_id: session.id, label: self.label, kind: self.kind, ...(state && { state }) }, lifetime.signal);
		} catch (error) {
			if (error instanceof ApiError && STOP_STATUSES.has(error.status)) stopped = true;
			else if (error instanceof ApiError && error.status === 429) throttled = true;
		}
		busy = false;
		if (client !== api) return;
		if (reply) receive(reply);
		else if (stopped) devices = [];
		const quick = again;
		again = false;
		const pace = hidden() && !playing ? HIDDEN_MS : reply ? Math.min(60_000, Math.max(1_000, reply.poll_hint_ms)) : RETRY_MS;
		schedule(throttled ? THROTTLED_MS : quick || Date.now() < fastUntil ? QUICK_MS : pace);
		throttled = false;
	}

	function start(session: NonNullable<Player['device']>): () => void {
		api = makeApi(session);
		mine = session;
		stopped = false;
		lifetime = new AbortController();
		const client = api;
		const wake = () => { if (document.visibilityState === 'visible') kick(0); };
		const leave = () => { void client.forgetDevice(session.id).catch(() => undefined); };
		const back = () => kick(0);
		document.addEventListener('visibilitychange', wake);
		window.addEventListener('pagehide', leave);
		window.addEventListener('pageshow', back);
		kick(0);
		return () => {
			document.removeEventListener('visibilitychange', wake);
			window.removeEventListener('pagehide', leave);
			window.removeEventListener('pageshow', back);
			clearTimeout(timer);
			watch?.cancel();
			moving = false;
			lifetime.abort();
			api = mine = undefined;
			known.clear();
			busy = again = false;
			devices = [];
			resumableId = undefined;
			waiting = false;
		};
	}

	$effect(() => {
		const session = player.device;
		if (session) return untrack(() => start(session));
	});

	$effect(() => {
		void [player.selection.track?.id, playing, sound.current.volume];
		untrack(() => { if (playing) { resumableId = undefined; waiting = false; } kick(); });
	});

	async function apply(command: DeviceCommand): Promise<void> {
		owed = true;
		if (command.kind === 'play') void media.playCurrent();
		else if (command.kind === 'pause') media.pauseCurrent();
		else if (command.kind === 'next') media.nextFromQueue();
		else if (command.kind === 'previous') media.previousFromTransport();
		else if (command.kind === 'volume') media.sound.setVolume(command.args.level / 100);
		else await playHere(command.args.track_id, command.args.position_ms, command.args.queue);
		kick();
	}

	async function playHere(trackId: DeviceTrackId, positionMs: number, ids?: readonly DeviceTrackId[]): Promise<void> {
		const session = mine, client = api;
		if (!session || !client) return;
		const here = () => mine === session && !queue.purging;
		player.ensurePlaybackSession();
		player.stopPlayback();
		let base: QueueState;
		const held = queue.snapshot.tracks.findIndex((track) => track.id === trackId || wireId(track) === trackId);
		if (!ids && held >= 0) {
			base = selectTrack(queue.snapshot, held);
		} else {
			const wanted = [...new Set([trackId, ...(ids ?? [])])].map(parseWire);
			const found = await fetchBoundTracks(client, wanted.map(({ recording }) => recording), lifetime.signal, known).catch(() => known);
			if (!here()) return;
			const tracks = wanted.flatMap(({ recording, edition }) => {
				const row = found.get(recording);
				return row?.available ? [{ ...queuedTrack(row), ...(edition && { id: edition }) }] : [];
			});
			if (tracks[0]?.recordingMbid !== parseWire(trackId).recording) return void player.announceQueue('Could not start playback.', true);
			queue.adoptCatalogueTracks(tracks.map((track) => track.id));
			base = { tracks, currentIndex: 0 };
		}
		if (!player.replaceQueue(base)) return;
		const current = queue.snapshot.tracks[queue.snapshot.currentIndex];
		const source = current && queue.sourceForQueuedPlay(current.id);
		if (!current || !source) return;
		media.captureShareSeek(media.beginShareInput(), { trackId: current.id, seconds: positionMs / 1000, restore: true }, here);
		await media.playSelected(queue.snapshot, queue.snapshot.currentIndex, source);
		if (!here()) return;
		// Autoplay policy: a browser can refuse play() that no tap started, so this player offers the tap.
		waiting = !!player.selection.streamUrl && (media.audio?.paused ?? true);
		resumableId = undefined;
	}

	const send = (device: MemberDevice, command: DeviceCommand) => api?.sendDeviceCommand(device.device_id, command);

	function pin(device: MemberDevice, patch: { paused?: boolean; volume?: number }): void {
		pinned = { ...(pinned?.id === device.device_id ? pinned : {}), ...patch, id: device.device_id, until: Date.now() + PIN_MS };
		devices = devices.map((row) => row.device_id === device.device_id && row.state ? { ...row, state: { ...row.state, ...patch } } : row);
	}

	function confirm(target: MemberDevice, trackId: DeviceTrackId): Promise<boolean | undefined> {
		const sentAt = Date.now();
		fastUntil = sentAt + CONFIRM_MS;
		kick(0);
		return new Promise((resolve) => {
			const finish = (result: boolean | undefined) => {
				clearTimeout(limit);
				if (watch === me) watch = undefined;
				fastUntil = 0;
				resolve(result);
			};
			const limit = setTimeout(() => finish(false), CONFIRM_MS);
			const me = {
				check: (rows: MemberDevice[]) => {
					const state = rows.find((row) => row.device_id === target.device_id)?.state;
					if (state && state.track_id && parseWire(state.track_id).recording === parseWire(trackId).recording && !state.paused && state.state_ago_ms < Date.now() - sentAt) finish(true);
				},
				cancel: () => finish(undefined)
			};
			watch = me;
		});
	}

	return {
		start,
		changed: () => kick(),
		get available() { return !!player.device; },
		get label() { return self.label; },
		get kind() { return self.kind; },
		get playing() { return playing; },
		get others() { return others; },
		get remote() { return remote; },
		get activeId() { return playing ? mine?.id : active?.device_id; },
		get waiting() { return waiting; },
		get moving() { return moving; },
		position: (device: MemberDevice, now: number, durationMs?: number) => positionAfter(device, now - receivedAt, durationMs),
		refresh: () => kick(0),
		track: async (id: DeviceTrackId): Promise<CatalogueTrack | null> => {
			const client = api;
			if (!client) return null;
			const { recording } = parseWire(id);
			return (await fetchBoundTracks(client, [recording], lifetime.signal, known).catch(() => known)).get(recording) ?? null;
		},

		async transferTo(device: MemberDevice): Promise<void> {
			if (moving || !mine || device.device_id === mine.id) return;
			const from = remote, session = mine;
			if (device.device_id === from?.device_id) return;
			const { tracks, currentIndex } = queue.snapshot;
			const current = tracks[currentIndex];
			const trackId = from ? from.state?.track_id : current && wireId(current);
			if (!trackId) return;
			const wasPlaying = from ? isPlaying(from) : playing;
			const seconds = media.audio?.currentTime;
			const position_ms = from ? positionAfter(from, performance.now() - receivedAt)
				: Math.round((Number.isFinite(seconds) ? seconds! : 0) * 1000);
			const ids = from ? [trackId] : tracks.slice(currentIndex, currentIndex + TRANSFER_QUEUE).map(wireId);
			let moved: boolean | undefined = false;
			moving = true;
			try {
				if (from) await send(from, { kind: 'pause' });
				else media.pauseCurrent();
				await send(device, { kind: 'transfer', args: { track_id: trackId, paused: false, position_ms, queue: ids } });
				moved = await confirm(device, trackId);
			} catch {}
			if (session !== mine) return;
			moving = false;
			if (moved === undefined) return;
			if (moved) {
				if (!from) player.stopPlayback();
				return kick(0);
			}
			void send(device, { kind: 'pause' })?.catch(() => undefined);
			if (wasPlaying) {
				if (from) void send(from, { kind: 'play' })?.catch(() => undefined);
				else void media.playCurrent();
			}
			player.announceQueue(!wasPlaying ? 'Could not move playback.'
				: from ? `Could not move playback. Still playing on ${from.label}.` : 'Could not move playback. Playing here.', true);
			kick(0);
		},

		async playHereFromRemote(): Promise<void> {
			const device = remote;
			const trackId = device?.state?.track_id;
			if (moving || !device || !trackId) return;
			const position = positionAfter(device, performance.now() - receivedAt);
			void send(device, { kind: 'pause' })?.catch(() => undefined);
			await playHere(trackId, position);
			kick(0);
		},

		async control(kind: 'play' | 'pause' | 'next' | 'previous'): Promise<void> {
			const device = remote, session = mine;
			if (moving || !device?.state) return;
			try {
				await send(device, { kind });
			} catch {
				return player.announceQueue(`Could not reach ${device.label}.`, true);
			}
			if (session !== mine) return;
			if (kind === 'play' || kind === 'pause') pin(device, { paused: kind === 'pause' });
			if (kind === 'pause') resumableId = device.device_id;
			kick(0);
		},

		async setVolume(level: number): Promise<void> {
			const device = remote;
			if (!device) return;
			const volume = Math.round(level);
			pin(device, { volume });
			await send(device, { kind: 'volume', args: { level: volume } })?.catch(() => undefined);
		},

		tapToPlay(): void {
			waiting = false;
			void media.playCurrent();
		}
	};
}
