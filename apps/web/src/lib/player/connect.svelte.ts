import { untrack } from 'svelte';
import { fromStore } from 'svelte/store';
import { ApiClient, ApiError } from '../api/client.js';
import { readTracks, type CatalogueTrack } from '../catalogue/client.js';
import type { DeviceTrackId, PlayId, RecordingId } from '../catalogue/ids.js';
import { queuedTrack } from '../catalogue/play.js';
import type { createPlayerController } from './controller.svelte.js';
import { activeDevice, describeDevice, isPlaying, nameDevices, positionAfter } from './devices.js';
import type { DeviceCommand, DevicesApi, DeviceState, DeviceSync, MemberDevice } from './devicesApi.js';
import { attempt, claimPlay, onAttemptEnd, sendControl } from '../latest.js';
import { selectTrack, type QueueState } from './queue.js';

type Player = ReturnType<typeof createPlayerController>;
type Api = DevicesApi & Pick<ApiClient, 'get'>;

const wireId = ({ id, recordingMbid }: { id: PlayId; recordingMbid?: RecordingId }): DeviceTrackId => recordingMbid && recordingMbid !== (id as string) ? `${recordingMbid}_${id}` : (id as string);
const parseWire = (wire: DeviceTrackId): { recording: RecordingId; edition?: PlayId } => {
	const at = wire.indexOf('_');
	return at < 0 ? { recording: wire as string } : { recording: wire.slice(0, at), edition: wire.slice(at + 1) };
};

const sameRecording = (a: DeviceTrackId | null | undefined, b: DeviceTrackId) => !!a && parseWire(a).recording === parseWire(b).recording;

const QUICK_MS = 400;
const RETRY_MS = 15_000;
const THROTTLED_MS = 1_000;
const HIDDEN_MS = 15_000;
const CONFIRM_MS = 20_000;
const TRANSFER_QUEUE = 20;
const STOP_STATUSES = new Set([401, 403, 404]);
const PIN_MS = 6_000;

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
	/** True once a song has sounded here since the last move began. */
	let startedHere = false;
	/** Gives playback back after a failed move, once every press of Play here has turned out to make no sound. */
	let giveBack: (() => void) | undefined;
	/** Songs a move started elsewhere after a newer choice here that has not started yet. They stop when it does. */
	let overtaken: { device: MemberDevice; ids: readonly DeviceTrackId[] } | undefined;
	/** The player a move paused, and whether it was playing, or a Play sent to it before the move has worked since. */
	let source: { readonly id: string; playing: boolean } | undefined;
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
		const unwatchSound = media.playbackStatus.subscribe((status) => {
			// 'starting' can still end in an error or a refusal, so only sound counts.
			if (status === 'playing') {
				startedHere = true;
				if (overtaken) pauseMoved(overtaken);
				overtaken = undefined;
			}
			// The status also changes while the audio element attaches. Reading player state there would attach it again and cancel its play().
			untrack(() => giveBack?.());
		});
		const unwatchAttempts = onAttemptEnd(() => giveBack?.());
		kick(0);
		return () => {
			document.removeEventListener('visibilitychange', wake);
			window.removeEventListener('pagehide', leave);
			window.removeEventListener('pageshow', back);
			clearTimeout(timer);
			unwatchSound();
			unwatchAttempts();
			overtaken = giveBack = source = undefined;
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
		else await attempt(playHere(command.args.track_id, command.args.position_ms, command.args.queue));
		kick();
	}

	async function playHere(trackId: DeviceTrackId, positionMs: number, ids?: readonly DeviceTrackId[]): Promise<void> {
		const session = mine, client = api;
		if (!session || !client) return;
		const here = () => mine === session && !queue.purging;
		claimPlay();
		player.ensurePlaybackSession();
		player.stopPlayback();
		let base: QueueState;
		const held = queue.snapshot.tracks.findIndex((track) => track.id === trackId || wireId(track) === trackId);
		if (!ids && held >= 0) {
			base = selectTrack(queue.snapshot, held);
		} else {
			const wanted = [...new Set([trackId, ...(ids ?? [])])].map(parseWire);
			const found = await readTracks(client, wanted.map(({ recording }) => recording), lifetime.signal, known).catch(() => known);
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
		media.captureShareSeek(media.beginShareInput(), { trackId: current.id, seconds: positionMs / 1000 }, here);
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

	/** Pauses `device` while it still plays one of the songs a move gave it, not one chosen there since. */
	function pauseMoved({ device, ids }: { device: MemberDevice; ids: readonly DeviceTrackId[] }): void {
		const session = mine, now = devices.find((row) => row.device_id === device.device_id);
		if (!now || !isPlaying(now) || !ids.some((id) => sameRecording(now.state!.track_id, id))) return;
		void send(device, { kind: 'pause' })?.catch(() => { if (session === mine) player.announceQueue(`Could not reach ${device.label}.`, true); });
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
					if (state && sameRecording(state.track_id, trackId) && !state.paused && state.state_ago_ms < Date.now() - sentAt) finish(true);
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
			return (await readTracks(client, [recording], lifetime.signal, known).catch(() => known)).get(recording) ?? null;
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
			// A song or control pressed here while the move is out wins over it, whether it works or fails.
			const move = sendControl();
			try {
				moving = true;
				overtaken = giveBack = undefined;
				if (!from) media.pauseForMove();
				startedHere = false;
				const held = source = from && { id: from.device_id, playing: wasPlaying };
				try {
					if (from) await send(from, { kind: 'pause' });
					if (session !== mine) return;
					if (startedHere && !move.isLatest()) { moving = false; return kick(0); }
					await send(device, { kind: 'transfer', args: { track_id: trackId, paused: false, position_ms, queue: ids } });
					if (session !== mine) return;
					move.worked();
					moved = await confirm(device, trackId);
				} catch {}
				if (session !== mine) return;
				moving = false;
				if (moved === undefined) return;
				if (moved) {
					if (move.isLatest()) {
						// A song picked before the move can still be loading here, or have started since.
						if (from) media.pauseForMove();
						else player.stopPlayback();
					}
					else if (startedHere) pauseMoved({ device, ids });
					else overtaken = { device, ids };
					return kick(0);
				}
				void send(device, { kind: 'pause' })?.catch(() => undefined);
				const back = giveBack = () => {
					if (giveBack !== back || (!startedHere && (player.transportStatus === 'starting' || move.trying(!!from)))) return;
					giveBack = undefined;
					// Next and Previous pressed while the move held this player choose what goes on. Only a pause asks for silence.
					const resumes = (held?.playing ?? wasPlaying) && !startedHere && !move.pausedSince();
					if (resumes) {
						if (from) void send(from, { kind: 'play' })?.catch(() => undefined);
						else void media.resumeAfterMove();
					}
					player.announceQueue(!resumes ? 'Could not move playback.'
						: from ? `Could not move playback. Still playing on ${from.label}.` : 'Could not move playback. Playing here.', true);
					kick(0);
				};
				back();
			} finally { move.finish(); }
		},

		async playHereFromRemote(): Promise<void> {
			const device = remote;
			const trackId = device?.state?.track_id;
			if (moving || !device || !trackId) return;
			overtaken = giveBack = undefined;
			const position = positionAfter(device, performance.now() - receivedAt);
			void send(device, { kind: 'pause' })?.catch(() => undefined);
			await attempt(playHere(trackId, position));
			kick(0);
		},

		async control(kind: 'play' | 'pause' | 'next' | 'previous'): Promise<void> {
			const device = remote, session = mine;
			if (moving || !session || !device?.state) return;
			const press = sendControl();
			overtaken = giveBack = undefined;
			try {
				await send(device, { kind });
				if (session !== mine) return;
				press.worked();
				// This Play was pressed before the move that is out, and has only now worked.
				if (kind === 'play' && moving && source?.id === device.device_id) source.playing = true;
			} catch {
				return player.announceQueue(`Could not reach ${device.label}.`, true);
			} finally { press.finish(); }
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
