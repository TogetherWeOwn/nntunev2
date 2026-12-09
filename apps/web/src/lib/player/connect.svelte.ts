import { untrack } from 'svelte';
import { fromStore } from 'svelte/store';
import { ApiClient, ApiError } from '../api/client.js';
import { readTracks, type CatalogueTrack } from '../catalogue/client.js';
import { queuedTrack } from '../catalogue/play.js';
import type { createPlayerController } from './controller.svelte.js';
import { activeDevice, describeDevice, nameDevices, positionAfter } from './devices.js';
import type { DeviceCommand, DevicesApi, DeviceState, DeviceSync, MemberDevice } from './devicesApi.js';
import { selectTrack, type QueueState } from './queue.js';

type Player = ReturnType<typeof createPlayerController>;
type Api = DevicesApi & Pick<ApiClient, 'get'>;

const QUICK_MS = 400;
const RETRY_MS = 15_000;
const THROTTLED_MS = 1_000;
// A transfer carries the track and what follows it; the target looks each one up.
const TRANSFER_QUEUE = 20;
// Routes that are off or no longer ours end the loop for this account session.
const STOP_STATUSES = new Set([401, 403, 404]);
// A command we just sent shows at once; the other player's own report catches up within seconds.
const PIN_MS = 6_000;

// The device calls load on first use, off the first-load chunks. Leaving a page cannot wait for a
// download, so `forgetDevice` is skipped when nothing was ever loaded (nothing was ever reported).
const defaultApi = ({ owner, binding }: NonNullable<Player['device']>): Api => {
	const client = new ApiClient({ baseUrl: '', session: { owner, binding } });
	let loaded: DevicesApi | undefined;
	const load = async () => (loaded ??= (await import('./devicesApi.js')).createDevicesApi(client));
	return {
		get: client.get.bind(client),
		syncDevices: async (body, signal) => (await load()).syncDevices(body, signal),
		sendDeviceCommand: async (deviceId, command) => (await load()).sendDeviceCommand(deviceId, command),
		forgetDevice: async (deviceId) => loaded?.forgetDevice(deviceId)
	};
};

/**
 * This tab's view of the member's other players. Plain polling: there is no realtime channel,
 * so the loop reports this player, reads the others, and runs the commands addressed to it.
 */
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
	let pinned: { id: string; paused: boolean; until: number } | undefined;
	let commands = Promise.resolve();
	const known = new Map<string, CatalogueTrack | null>();

	const runnable = () => !stopped && (document.visibilityState === 'visible' || playing);

	function localState(): DeviceState | undefined {
		const track = player.selection.track;
		if (!track) return undefined;
		const seconds = media.audio?.currentTime;
		return { track_id: track.id, position_ms: Math.round((Number.isFinite(seconds) ? seconds! : 0) * 1000),
			paused: !playing, volume: Math.round(sound.current.volume * 100) };
	}

	function schedule(delay: number): void {
		clearTimeout(timer);
		timer = runnable() ? setTimeout(() => void sync(), delay) : undefined;
	}

	/** Asks for a sync soon; bursts of local changes become one. */
	function kick(delay = QUICK_MS): void {
		if (!api) return;
		if (busy) again = true;
		else schedule(delay);
	}

	function receive(reply: DeviceSync): void {
		const now = Date.now();
		if (pinned && pinned.until < now) pinned = undefined;
		devices = reply.devices.map((device) => {
			if (!pinned || pinned.id !== device.device_id || !device.state) return device;
			if (device.state.paused === pinned.paused) { pinned = undefined; return device; }
			return { ...device, state: { ...device.state, paused: pinned.paused } };
		});
		receivedAt = performance.now();
		for (const command of reply.commands) commands = commands.then(() => apply(command)).catch(() => undefined);
	}

	async function sync(): Promise<void> {
		timer = undefined;
		const client = api, session = mine;
		if (!client || !session || !runnable()) return;
		if (busy) { again = true; return; }
		busy = true;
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
		// Over the per-device floor nothing was written; keep the last view and ask again after a second.
		schedule(throttled ? THROTTLED_MS : quick ? QUICK_MS : reply ? Math.min(60_000, Math.max(1_000, reply.poll_hint_ms)) : RETRY_MS);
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

	// Report soon after the track, play state or volume changes.
	$effect(() => {
		void [player.selection.track?.id, playing, sound.current.volume];
		untrack(() => { if (playing) resumableId = undefined; kick(); });
	});

	async function apply(command: DeviceCommand): Promise<void> {
		if (command.kind === 'play') void media.playCurrent();
		else if (command.kind === 'pause') media.pauseCurrent();
		else if (command.kind === 'next') media.nextFromQueue();
		else if (command.kind === 'previous') media.previousFromTransport();
		else if (command.kind === 'volume') media.sound.setVolume(command.args.level / 100);
		else await playHere(command.args.track_id, command.args.position_ms, command.args.queue);
		kick();
	}

	/**
	 * Starts a track on this player through the ordinary play path, so the grant, plan limits and
	 * private listening apply here exactly as for a tap on Play. Without `ids` the queue stays as it is
	 * when it already holds the track.
	 */
	async function playHere(trackId: string, positionMs: number, ids?: readonly string[]): Promise<void> {
		const session = mine, client = api;
		if (!session || !client) return;
		const here = () => mine === session && !queue.purging;
		player.stopPlayback();
		let base: QueueState;
		const held = queue.snapshot.tracks.findIndex((track) => track.id === trackId);
		if (!ids && held >= 0) {
			base = selectTrack(queue.snapshot, held);
		} else {
			const wanted = [...new Set([trackId, ...(ids ?? [])])];
			const found = await readTracks(client, wanted, lifetime.signal, known).catch(() => known);
			if (!here()) return;
			const tracks = wanted.flatMap((id) => { const row = found.get(id); return row?.available ? [queuedTrack(row)] : []; });
			if (tracks[0]?.id !== trackId) return void player.announceQueue('Could not start playback.', true);
			queue.adoptCatalogueTracks(tracks.map((track) => track.id));
			base = { tracks, currentIndex: 0 };
		}
		if (!player.replaceQueue(base)) return;
		const source = queue.sourceForQueuedPlay(trackId);
		if (!source) return;
		media.captureShareSeek(media.beginShareInput(), { trackId, seconds: positionMs / 1000 }, here);
		await media.playSelected(queue.snapshot, queue.snapshot.currentIndex, source);
		// A browser can refuse to start audio nobody tapped; the tap this player still needs is offered.
		waiting = here() && !!player.selection.streamUrl && (media.audio?.paused ?? true);
		resumableId = undefined;
	}

	const send = (device: MemberDevice, command: DeviceCommand) => api?.sendDeviceCommand(device.device_id, command);

	return {
		/** Starts the loop for one account session and returns what ends it; the player's own effect does this in the app. */
		start,
		/** Reports soon, as after a change to the track, play state or volume. */
		changed: () => kick(),
		get available() { return !!player.device; },
		get label() { return self.label; },
		get kind() { return self.kind; },
		get playing() { return playing; },
		get others() { return others; },
		get remote() { return remote; },
		/** The player that is, right now, the one making sound for this member. */
		get activeId() { return playing ? mine?.id : active?.device_id; },
		get waiting() { return waiting; },
		/** Where the other player's track has got to, `now` being a `performance.now()` reading. */
		position: (device: MemberDevice, now: number, durationMs?: number) => positionAfter(device, now - receivedAt, durationMs),
		refresh: () => kick(0),
		track: async (id: string): Promise<CatalogueTrack | null> => {
			const client = api;
			if (!client) return null;
			return (await readTracks(client, [id], lifetime.signal, known).catch(() => known)).get(id) ?? null;
		},

		/** Moves what this player has onto another: pause here, hand over the track and place, then let go. */
		async transferTo(device: MemberDevice): Promise<void> {
			const { tracks, currentIndex } = queue.snapshot;
			const track = tracks[currentIndex];
			if (!track || device.device_id === mine?.id) return;
			if (device.device_id === active?.device_id) return;
			const wasPlaying = playing;
			const seconds = media.audio?.currentTime;
			media.pauseCurrent();
			try {
				await send(device, { kind: 'transfer', args: { track_id: track.id, paused: false,
					position_ms: Math.round((Number.isFinite(seconds) ? seconds! : 0) * 1000),
					queue: tracks.slice(currentIndex, currentIndex + TRANSFER_QUEUE).map(({ id }) => id) } });
			} catch {
				player.announceQueue(`Could not play on ${device.label}.`, true);
				if (wasPlaying) void media.playCurrent();
				return;
			}
			player.stopPlayback();
			kick(0);
		},

		/** Brings the other player's track here, from where it has got to. */
		async playHereFromRemote(): Promise<void> {
			const device = remote;
			const trackId = device?.state?.track_id;
			if (!device || !trackId) return;
			const position = positionAfter(device, performance.now() - receivedAt);
			void send(device, { kind: 'pause' })?.catch(() => undefined);
			await playHere(trackId, position);
			kick(0);
		},

		/** Plays or pauses the player this tab is listening on. */
		async control(kind: 'play' | 'pause'): Promise<void> {
			const device = remote;
			if (!device?.state) return;
			try {
				await send(device, { kind });
			} catch {
				return player.announceQueue(`Could not reach ${device.label}.`, true);
			}
			pinned = { id: device.device_id, paused: kind === 'pause', until: Date.now() + PIN_MS };
			devices = devices.map((row) => row.device_id === device.device_id && row.state
				? { ...row, state: { ...row.state, paused: kind === 'pause' } } : row);
			if (kind === 'pause') resumableId = device.device_id;
			kick(0);
		},

		async setVolume(level: number): Promise<void> {
			const device = remote;
			if (device) await send(device, { kind: 'volume', args: { level: Math.round(level) } })?.catch(() => undefined);
		},

		/** The tap a browser needs before it lets this player start. */
		tapToPlay(): void {
			waiting = false;
			void media.playCurrent();
		}
	};
}
