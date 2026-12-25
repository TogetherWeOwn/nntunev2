import { untrack } from 'svelte';
import { fromStore } from 'svelte/store';
import { ApiClient, ApiError } from '../api/client.js';
import { isMbid, lookupTrack, readAlbum, readTracks, songKey, type CatalogueTrack, type SavedSong } from '../catalogue/client.js';
import type { DeviceQueueId, DeviceTrackId, PlayId, RecordingId } from '../catalogue/ids.js';
import { claimPlay, creditFields, queuedTrack } from '../catalogue/play.js';
import type { createPlayerController } from './controller.svelte.js';
import { activeDevice, describeDevice, isPlaying, nameDevices, positionAfter } from './devices.js';
import type { DeviceCommand, DeviceQueue, DevicesApi, DeviceState, DeviceSync, MemberDevice, PendingCommand } from './devicesApi.js';
import { recordingOf, selectTrack, withIdentity, type QueueState, type Track } from './queue.js';

type Player = ReturnType<typeof createPlayerController>;
type Api = DevicesApi & Pick<ApiClient, 'get'>;
type Credit = Track | 'absent' | NonNullable<Track['creditStatus']>;
type PendingQueue = {
	owner: symbol;
	onSync?: () => void;
	missing: Set<RecordingId>;
	credits: Map<RecordingId, Credit>;
	creditsReady?: boolean;
	after: number;
	delay: number;
};

const wireId = ({ id, recordingMbid }: { id: PlayId; recordingMbid?: RecordingId }): DeviceTrackId => recordingMbid && recordingMbid !== (id as string) ? `${recordingMbid}_${id}` : (id as string);
const parseWire = (wire: DeviceTrackId): { recording: RecordingId; edition?: PlayId } => {
	const at = wire.indexOf('_');
	return at < 0 ? { recording: wire as string } : { recording: wire.slice(0, at), edition: wire.slice(at + 1) };
};

// Only peers advertising this queue format can receive a release hint. State, grants and
// acknowledgements always use the original IDs. Artwork can suggest a lookup, never an identity.
const DEVICE_QUEUE_VERSION = 5;
const QUEUE_PREFIX = `q${DEVICE_QUEUE_VERSION}-`;
function queueId(track: Track): DeviceQueueId {
	const wire = wireId(track);
	const release = /^\/v1\/art\/release\/([^/]+)\/(?:250|500|1200)$/.exec(track.artworkUrl ?? '')?.[1];
	return release && isMbid(release) && track.recordingMbid && isMbid(track.recordingMbid) && isMbid(track.id) && wire !== (track.id as string)
		? `${release}--${wire}` : wire;
}

function queueEntry(id: DeviceQueueId): { wire: DeviceTrackId; edition?: PlayId; song: SavedSong } {
	const [release, candidate, extra] = id.split('--');
	if (candidate && release && extra === undefined && isMbid(release)) {
		const { recording, edition } = parseWire(candidate);
		if (edition && isMbid(recording) && isMbid(edition)) {
			return { wire: candidate, edition, song: { mbid: recording, release_mbid: release } };
		}
	}
	const wire: DeviceTrackId = id as string;
	const { recording, edition } = parseWire(wire);
	return { wire, edition, song: { mbid: recording, release_mbid: undefined } };
}

const QUICK_MS = 400;
// The API refuses a device's sync within 250 ms of its last one, timed when each reaches the database. The last one got
// there before its reply came back, so a sync that starts this long after that reply is never refused.
const PACE_MS = 260;
const RETRY_MS = 15_000;
const THROTTLED_MS = 1_000;
const HIDDEN_MS = 15_000;
// The API delivers a handoff for 30 s. A move waits that long, and a little more for the report that follows, for the
// target to start; once it gives up, that handoff can no longer start anything.
const COMMAND_HOLD_MS = 30_000;
const CONFIRM_MS = COMMAND_HOLD_MS + 2_000;
// The API takes up to 2000 queue ids (the longest playlist) in a body of at most 320 KiB.
const QUEUE_MAX = 2_000;
const QUEUE_BYTES = 300_000;
const WIRE_ID = /^[A-Za-z0-9_-]{1,512}$/;
// Playback starts once the first entries are known; the rest of a long queue fills in behind it.
const FIRST_READ = 4;

const transferPrefix = (seq: number) => `${QUEUE_PREFIX}from-${seq}-`;

function boundedQueue(wires: readonly DeviceQueueId[], receivedTransfer: number): DeviceQueue {
	const ids: DeviceQueueId[] = [];
	let bytes = 0, hash = 0x811c9dc5;
	for (const id of wires.slice(0, QUEUE_MAX)) {
		if (!WIRE_ID.test(id)) continue;
		if ((bytes += id.length + 3) > QUEUE_BYTES) break;
		ids.push(id);
		for (const char of `${id}\n`) hash = Math.imul(hash ^ char.charCodeAt(0), 0x01000193) >>> 0;
	}
	// A resume can replace the handoff before the sender saw its acceptance. Keep the
	// accepted transfer with the queue through edits, without acknowledging a later start.
	const prefix = receivedTransfer ? transferPrefix(receivedTransfer) : QUEUE_PREFIX;
	return { rev: `${prefix}${ids.length}-${hash.toString(36)}`, ids };
}

function creditFor(id: RecordingId, row: CatalogueTrack | null | undefined): Credit {
	if (row === null) return 'absent';
	if (row?.mbid !== id || row.unreadable_artist_id) return 'unverified';
	const credit = queuedTrack(row);
	return credit.artistMbid ? credit : 'absent';
}

function applyCredit(track: Track, credit: Credit): Track {
	if (typeof credit !== 'string') return withIdentity(track, credit);
	if (credit !== 'absent') return track.creditStatus === credit ? track : { ...track, creditStatus: credit };
	if (!track.creditStatus) return track;
	const { creditStatus, ...resolved } = track;
	return resolved;
}

const retryableCreditError = (error: unknown) => error instanceof ApiError
	? error.status >= 500 || error.status === 429
	: error instanceof TypeError;

function queueReader(client: Api, signal: AbortSignal, tracks: Track[]) {
	const pending: PendingQueue = {
		owner: Symbol(), missing: new Set(), credits: new Map(), after: 0, delay: THROTTLED_MS
	};
	for (const track of tracks) if (track.artistMbid) pending.credits.set(recordingOf(track), track);
	const local = new Map(tracks.map((track) => [wireId(track), track]));
	const found = new Map<string, ReturnType<typeof lookupTrack>>();
	function lookup(song: SavedSong) {
		const key = songKey(song);
		const cached = found.get(key);
		if (cached) return cached;
		const request = lookupTrack(client, song, signal).catch((error) => {
			found.delete(key);
			throw error;
		});
		found.set(key, request);
		return request;
	}
	async function cachedCredit(id: RecordingId): Promise<Credit> {
		const known = pending.credits.get(id);
		if (known) return known;
		if (pending.missing.has(id)) return 'unverified';
		try {
			return creditFor(id, await lookup({ mbid: id }));
		} catch (error) {
			if (signal.aborted) throw error;
			if (!retryableCreditError(error)) {
				if (!(error instanceof ApiError)) throw error;
				pending.credits.set(id, 'denied');
				return 'denied';
			}
			if (!pending.missing.size) pending.after = Date.now() + THROTTLED_MS;
			pending.missing.add(id);
			return 'unverified';
		}
	}
	// A repeated recording has no single result for a release without a disc and track
	// number. The release page lists each position with its own playable ID.
	const releases = new Map<string, Promise<CatalogueTrack[]>>();
	function releaseTracks(release: string) {
		const cached = releases.get(release);
		if (cached) return cached;
		const request = readAlbum(client, release, signal)
			// Read to name songs the member already queued, so Allow explicit content does not filter them.
			.then(({ album, tracks }) => album.release_mbid === release ? tracks as CatalogueTrack[] : [])
			.catch((error) => {
				if (error instanceof ApiError && error.status === 404) return [];
				releases.delete(release);
				throw error;
			});
		releases.set(release, request);
		return request;
	}
	async function resolve(id: DeviceQueueId): Promise<Track | null> {
		const { wire, edition, song } = queueEntry(id);
		const cached = local.get(wire);
		if (cached && !(cached.titleIsFallback && song.release_mbid)) {
			if (cached.artistMbid) return cached;
			return applyCredit(cached, await cachedCredit(song.mbid));
		}
		let row = await lookup(song);
		if (song.release_mbid && (!row?.available || row.release_mbid !== song.release_mbid)) {
			// A stale cover can point off the release. Only an exact match can recover a miss.
			const generic = await lookup({ mbid: song.mbid });
			if (generic?.track_id === edition) row = generic;
			else if (row && !row.available && row.mbid === song.mbid && edition) {
				const tracks = await releaseTracks(song.release_mbid);
				const matches = tracks.filter((t) => t.mbid === song.mbid && t.release_mbid === song.release_mbid && t.track_id === edition);
				row = matches.length === 1 ? matches[0]! : null;
			}
		}
		if (!row?.available || row.mbid !== song.mbid) return null;
		// A recording-only response can describe another edition. Keep the sender's playable ID
		// for the grant, without borrowing the other edition's title, duration, album or artwork.
		// Its artist belongs to the recording, and says whether the member hid the song.
		const { artistMbid } = creditFields(row);
		const track = edition && row.track_id !== edition
			? { id: edition, recordingMbid: song.mbid, title: 'Unknown track', titleIsFallback: true, artist: '', streamUrl: '', ...(artistMbid && { artistMbid }) }
			: queuedTrack(row);
		return wireId(track) === wire ? track : null;
	}
	async function read(ids: readonly DeviceQueueId[]) {
		const rows = await Promise.allSettled(ids.map(resolve));
		return rows.map((row) => row.status === 'fulfilled' ? row.value : undefined);
	}
	return { pending, read };
}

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
		requestHandoff: async (deviceId, body) => (await load()).requestHandoff(deviceId, body),
		// pagehide cannot wait for this chunk to download; with none loaded, nothing was ever reported.
		forgetDevice: async (deviceId) => loaded?.forgetDevice(deviceId)
	};
};

export function createDeviceConnect(player: Player, makeApi: (device: NonNullable<Player['device']>) => Api = defaultApi) {
	const { media, queue } = player;
	const sound = fromStore(media.sound.state);
	const queued = fromStore(queue);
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
	let timer: ReturnType<typeof setTimeout> | undefined, due = 0, replied = 0;
	let busy = false, again = false, answer = false, stopped = false, throttled = false;
	let pinned: { id: string; until: number; paused?: boolean; volume?: number } | undefined;
	let commands = Promise.resolve();
	const known = new Map<string, CatalogueTrack | null>();
	let owed = false;
	let fastUntil = 0;
	let hint = RETRY_MS;
	let moving = $state.raw(false);
	// The confirmation that failed belongs to this grant. A poll can deliver the move before its POST returns.
	let missingGrant: string | undefined;
	let accepted = 0;
	let currentMove: DeviceSync['handoff'] = null;
	let receivedTransfer = 0;
	let follow: { id: string; seq: number; confirmed: boolean } | undefined;
	// A paused grant can still be valid while the other device loads. It no longer authorizes a local resume.
	let yielded: { grant: string; to: string; until: number } | undefined;
	let fallback: number | undefined;
	// A wait on one other device: each sync it spans runs quickly and hands over that device's row as the API sent it,
	// null once it is no longer live.
	let watch: { id: string; check: (row: MemberDevice | null) => void; cancel: () => void } | undefined;
	// The newest handoff this device has heard of. Only its destination may start from it: every other device drops any
	// start it has not yet made, and reports itself playing until that start has finished or stopped.
	let seen = 0;
	let starts = 0, starting = 0;
	let delivered: { seq: number; done: Promise<void> } | undefined;
	let startBy = 0;
	let mineQueue: { of: QueueState; filling: typeof filling; hints: boolean; queue: DeviceQueue } | undefined;
	// Entries a start is still reading; until they land this device reports the order it is about to play.
	let filling: PendingQueue | undefined;
	// Where a start was handed its track; until the element has moved there this device reports that place.
	let handed: { id: string; ms: number } | undefined;
	// A later handoff can use the previous destination as its source. Its old selection must stay local
	// if the transfer failed before installing the sender's track.
	let priorSelection: Track | null = null;

	const hidden = () => document.visibilityState !== 'visible';
	const runnable = () => !stopped && (!hidden() || playing || owed || !!player.selection.track);

	/** Paused only when nothing here sounds or may yet start: a handoff waits on that report. */
	function localState(): DeviceState {
		const track = player.selection.track;
		const seconds = media.audio?.currentTime;
		const ms = Math.round((Number.isFinite(seconds) ? seconds! : 0) * 1000);
		if (handed && (handed.id !== track?.id || (player.transportStatus === 'playing' && ms > 0))) handed = undefined;
		if (playing || track !== priorSelection) priorSelection = null;
		// A pending start must hold up a competing handoff, but it cannot yet confirm playback to the sender.
		const reported = starting || (media.preparing && !media.advancing) || priorSelection ? null : track;
		return { track_id: reported ? wireId(reported) : null, position_ms: reported ? handed?.ms ?? ms : 0,
			paused: !playing && !media.preparing && !media.advancing && !starting, volume: Math.round(sound.current.volume * 100) };
	}

	function ownQueue(): DeviceQueue {
		const of = queue.snapshot;
		const hints = devices.length > 1 && devices.every((device) => device.is_self || device.queue_rev?.startsWith(QUEUE_PREFIX));
		if (mineQueue?.of !== of || mineQueue.filling !== filling || mineQueue.hints !== hints) {
			const ahead = of.currentIndex < 0 ? [] : of.tracks.slice(of.currentIndex).map(hints ? queueId : wireId);
			let pending = of.tail && of.transfer === filling?.owner ? of.tail.entries.map(({ wire }) => wire) : [];
			if (!hints) pending = pending.map((id) => queueEntry(id).wire);
			mineQueue = { of, filling, hints, queue: boundedQueue([...ahead, ...pending], receivedTransfer) };
		}
		return mineQueue.queue;
	}

	/** Sends this device's queue only to an API that stores queues and holds a different one. */
	function queueToSend(): DeviceQueue | undefined {
		const stored = devices.find((device) => device.is_self)?.queue_rev;
		const own = ownQueue();
		return stored !== undefined && stored !== own.rev ? own : undefined;
	}

	function schedule(delay: number): void {
		clearTimeout(timer);
		delay = Math.max(delay, replied + PACE_MS - Date.now());
		due = Date.now() + delay;
		timer = runnable() ? setTimeout(() => void sync(), delay) : undefined;
	}

	/** Syncs within `delay`, never later than a sync already due. */
	function kick(delay = QUICK_MS): void {
		if (!api) return;
		if (busy) again = true;
		else if (!timer || Date.now() + delay < due) schedule(delay);
	}

	function receive(reply: DeviceSync): void {
		const now = Date.now();
		if (pinned && pinned.until < now) pinned = undefined;
		const pin = pinned, joined = devices.length > 0;
		devices = reply.devices.map((device) => {
			if (!pin || pin.id !== device.device_id || !device.state) return device;
			let { state } = device;
			if (pin.paused !== undefined) { if (state.paused === pin.paused) pin.paused = undefined; else state = { ...state, paused: pin.paused }; }
			if (pin.volume !== undefined) { if (state.volume === pin.volume) pin.volume = undefined; else state = { ...state, volume: pin.volume }; }
			return state === device.state ? device : { ...device, state };
		});
		if (pin && pin.paused === undefined && pin.volume === undefined) pinned = undefined;
		receivedAt = performance.now();
		if (queueToSend()) again = true;
		if (yielded && reply.devices.some((device) => device.device_id === yielded?.to && isPlaying(device))) yielded.until = 0;
		const handoff = reply.handoff;
		currentMove = handoff;
		if (handoff && handoff.seq > seen) {
			if (handoff.source === mine?.id && handoff.destination !== mine?.id) {
				follow = { id: handoff.destination, seq: handoff.seq, confirmed: false };
			} else if (follow) {
				// Keep following the last player through its own resume and a return that never starts.
				const related = handoff.source === follow.id && (handoff.destination === follow.id || handoff.destination === mine?.id);
				if (!related) follow = undefined;
			}
			seen = handoff.seq;
			again = answer = true;
			startBy = handoff.destination === mine?.id ? Date.now() + COMMAND_HOLD_MS : 0;
			if (handoff.destination !== mine?.id) {
				starts++;
				// The reply that carried this move's pause can be lost. A page's first sync only shows how the last move ended.
				const missed = joined && (handoff.accepted || handoff.pending);
				if (player.selection.streamUrl && (media.preparing || !playing || missed || reply.commands.some(({ kind }) => kind === 'pause'))) {
					yielded = { grant: player.selection.streamUrl, to: handoff.destination, until: now + COMMAND_HOLD_MS };
				}
				if (starting || media.preparing || missed) media.pauseCurrent();
			}
		}
		const receiver = follow;
		if (receiver && handoff?.destination === receiver.id) {
			receiver.confirmed ||= !!handoff.accepted || (handoff.seq > receiver.seq && reply.devices.some((device) =>
				device.device_id === receiver.id && device.queue_rev?.startsWith(transferPrefix(receiver.seq))));
		}
		// Its receiver has answered, so nothing is loading there that Play here has to wait for.
		if (yielded && handoff && !handoff.pending && handoff.destination === yielded.to) yielded.until = 0;
		const session = mine;
		for (const command of reply.commands) {
			if (command.handoff !== undefined && command.handoff < seen) continue;
			// A remote Play on a yielded grant asks for a handoff. Only its eventual mailbox start
			// may withhold the source track, which the API needs to deliver that very handoff.
			const delegated = command.kind === 'play' && !command.handoff && yielded && yielded.grant === player.selection.streamUrl;
			const start = !delegated && (command.kind === 'play' || command.kind === 'transfer');
			const allowed = starts;
			if (start) starting++;
			const missing = missingGrant;
			commands = commands.then(() => session === mine && allowed === starts ? apply(command, allowed, missing) : undefined).catch(() => undefined).finally(() => {
				if (!start) return;
				starting--;
				// A newer handoff went elsewhere while this start ran: it stops before this device reports itself paused.
				if (allowed !== starts) media.pauseCurrent();
				const sounding = player.transportStatus === 'playing' && media.audio?.paused === false;
				if (command.handoff === seen && allowed === starts && sounding) {
					accepted = seen;
					follow = undefined;
					if (command.kind === 'transfer') {
						receivedTransfer = seen;
						mineQueue = undefined;
					}
					// Playback can pause again before the first sync. Keep the listener's new place.
					if ((media.audio?.currentTime ?? 0) > 0) handed = undefined;
				}
				if (fallback !== undefined && command.handoff === fallback && seen === fallback) {
					fallback = undefined;
					if (sounding) {
						player.announceQueue('Could not move playback. Playing here.', true);
					}
				}
				kick();
			});
			if (command.handoff !== undefined) {
				yielded = undefined;
				startBy = 0;
				delivered = { seq: command.handoff, done: commands };
			}
		}
		if (filling && queue.snapshot.transfer !== filling.owner) filling = undefined;
		const pending = filling;
		if (!starting && pending) {
			if (queue.snapshot.tail) pending.onSync?.();
			else pending.onSync = undefined;
			if (pending.creditsReady) publishCredits(pending);
			if (pending.missing.size && Date.now() >= pending.after) void retryCredits(pending);
			if (!queue.snapshot.tail && !pending.missing.size && !pending.creditsReady) filling = undefined;
		}
	}

	async function sync(): Promise<void> {
		timer = undefined;
		const client = api, session = mine;
		if (!client || !session || !runnable()) return;
		if (busy) { again = true; return; }
		busy = true;
		owed = false;
		let reply: DeviceSync | undefined, unanswered = false;
		const asked = watch;
		try {
			const own = queueToSend(), state = localState();
			// A paused report releases the destination even if its reply is lost. Before resuming, put it
			// back under the handoff lock so an immediate disconnect cannot hide buffered playback.
			if (state.paused && delivered?.seq === seen && player.selection.streamUrl) {
				yielded = { grant: player.selection.streamUrl, to: session.id, until: 0 };
			}
			reply = await client.syncDevices({ device_id: session.id, label: self.label, kind: self.kind, state, queue_version: DEVICE_QUEUE_VERSION, accepted,
				...(own && { queue: own }) }, lifetime.signal);
		} catch (error) {
			if (error instanceof ApiError && STOP_STATUSES.has(error.status)) stopped = true;
			else if (error instanceof ApiError && error.status === 429) throttled = true;
			else unanswered = !(error instanceof ApiError);
		}
		busy = false;
		replied = Date.now();
		if (client !== api) return;
		if (reply) receive(reply);
		else if (stopped) devices = [];
		if (reply && asked === watch) asked?.check(reply.devices.find((device) => device.device_id === asked.id) ?? null);
		const quick = again;
		again = false;
		if (reply) hint = Math.min(60_000, Math.max(1_000, reply.poll_hint_ms));
		// A sync that never reached the API (offline) tries again at the usual pace, so a player back online hears a pause
		// at once; an error the API answered with backs off.
		const pace = hidden() && !playing ? HIDDEN_MS : reply || unanswered ? hint : RETRY_MS;
		const now = Date.now();
		schedule(throttled ? (watch ? QUICK_MS : THROTTLED_MS) : answer ? 0
			: quick || now < fastUntil || now < startBy ? QUICK_MS : pace);
		throttled = answer = false;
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
		const unclaim = player.reclaimWith(reclaim);
		kick(0);
		return () => {
			unclaim();
			document.removeEventListener('visibilitychange', wake);
			window.removeEventListener('pagehide', leave);
			window.removeEventListener('pageshow', back);
			clearTimeout(timer);
			timer = undefined;
			watch?.cancel();
			filling = handed = undefined;
			priorSelection = null;
			moving = false;
			yielded = fallback = missingGrant = undefined;
			follow = mineQueue = undefined;
			accepted = receivedTransfer = 0;
			currentMove = null;
			lifetime.abort();
			api = mine = undefined;
			known.clear();
			busy = again = answer = false;
			seen = startBy = 0;
			delivered = undefined;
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
		void [player.selection.track?.id, playing, sound.current.volume, queued.current];
		untrack(() => { if (playing) { resumableId = undefined; waiting = false; } kick(); });
	});

	async function apply(command: PendingCommand, allowed: number, missing: string | undefined): Promise<void> {
		owed = true;
		// A start the API handed here from this device's own track: it resumes while this tab still holds the member's
		// playback, and otherwise plays that track again from where it stopped, now that nothing else sounds.
		if (command.kind === 'play' && command.handoff !== undefined) {
			const restart = () => {
				const track = player.selection.track, audio = media.audio;
				return track ? playHere(wireId(track), audio && !audio.ended ? Math.round(audio.currentTime * 1000) : 0, undefined, allowed) : undefined;
			};
			if (missing) {
				if (command.displaced && missing === player.selection.streamUrl) await restart();
				else player.announceQueue('Could not start playback.', true);
			} else {
				// A transferred player can discover the takeover during this very resume.
				// The same command already waited on the holder, so only a definite miss can restart it.
				await media.playCurrent(() => command.displaced && command.handoff !== fallback ? restart() : undefined);
			}
		}
		else if (command.kind === 'play') await media.playCurrent();
		else if (command.kind === 'pause') media.pauseCurrent();
		else if (command.kind === 'next') media.nextFromQueue();
		else if (command.kind === 'previous') media.previousFromTransport();
		else if (command.kind === 'volume') media.sound.setVolume(command.args.level / 100);
		// An empty queue: the sender stored none, so this device plays on from its own copy.
		else await playHere(command.args.track_id, command.args.position_ms, command.args.queue.length ? command.args.queue : undefined, allowed);
		kick();
	}

	async function playHere(trackId: DeviceTrackId, positionMs: number, ids: readonly DeviceQueueId[] | undefined, allowed: number): Promise<void> {
		const session = mine, client = api;
		if (!session || !client) return;
		// A start from another device takes its turn like a pick made here: whichever came last is what plays.
		const isLatest = claimPlay();
		const here = () => mine === session && !queue.purging && allowed === starts && isLatest();
		player.ensurePlaybackSession();
		player.stopPlayback();
		waiting = false;
		priorSelection = player.selection.track;
		let base: QueueState;
		let reader: ReturnType<typeof queueReader> | undefined;
		const named = (track?: Track) => !!track && wireId(track) === trackId;
		const held = named(queue.snapshot.tracks[queue.snapshot.currentIndex]) ? queue.snapshot.currentIndex : queue.snapshot.tracks.findIndex(named);
		if (!ids && held >= 0) {
			base = selectTrack(queue.snapshot, held);
		} else {
			const at = ids?.findIndex((id) => queueEntry(id).wire === trackId) ?? -1;
			const order = at >= 0 ? ids!.slice(at) : [trackId, ...(ids ?? [])];
			reader = queueReader(client, lifetime.signal, queue.snapshot.tracks);
			// Pause can arrive before there is a grant for the media controller to cancel.
			const intent = media.playIntent;
			const rows = await reader.read(order.slice(0, FIRST_READ));
			if (!here() || media.playIntent !== intent) return;
			if (!rows[0] || rows[0].creditStatus === 'denied') return void player.announceQueue('Could not start playback.', true);
			const gap = rows.indexOf(undefined);
			const end = gap < 0 ? rows.length : gap;
			const tracks = rows.slice(0, end).filter((track): track is Track => !!track);
			queue.adoptCatalogueTracks(tracks.map((track) => track.id));
			base = { tracks, currentIndex: 0 };
			if (end < order.length) {
				const entries = order.slice(end).map((wire, position) => {
					const { edition, song } = queueEntry(wire);
					return { wire, position, id: edition ?? (song.mbid as string) };
				});
				base.tail = { entries };
			}
			if (base.tail || reader.pending.missing.size) base.transfer = reader.pending.owner;
		}
		if (!player.replaceQueue(base)) return;
		const current = queue.snapshot.tracks[queue.snapshot.currentIndex];
		if (!current || !named(current)) return;
		priorSelection = null;
		const source = queue.sourceForQueuedPlay(current.id);
		if (!source) return;
		// Resuming our own selection keeps any outstanding reads for that same queue.
		if (reader) filling = base.transfer ? reader.pending : undefined;
		handed = { id: current.id, ms: positionMs };
		media.captureShareSeek(media.beginShareInput(), { trackId: current.id, seconds: positionMs / 1000 }, here);
		await media.playSelected(queue.snapshot, queue.snapshot.currentIndex, source);
		// A start that a newer move overtook still owns this queue; `fillQueue` checks that for itself.
		if (reader && base.tail) void fillQueue(reader);
		if (!here()) return;
		// Autoplay policy: a browser can refuse play() that no tap started, so this player offers the tap.
		waiting = !!player.selection.streamUrl && (media.audio?.paused ?? true);
		resumableId = undefined;
	}

	const ownsQueue = (pending: PendingQueue) => filling === pending && !stopped && !queue.purging &&
		queue.snapshot.transfer === pending.owner;

	function recoveredCredit(pending: PendingQueue, track: Track) {
		const credit = track.creditStatus && pending.credits.get(recordingOf(track));
		return credit ? applyCredit(track, credit) : track;
	}

	async function retryCredits(pending: PendingQueue) {
		const client = api, session = mine;
		if (!client || !session?.owner.isCurrent() || !ownsQueue(pending) || media.preparing || media.advancing) return;
		const { missing } = pending;
		const needed = new Set(queue.snapshot.tracks.filter((track) => track.creditStatus === 'unverified').map(recordingOf));
		const batch = [...missing].filter((id) => needed.has(id)).slice(0, FIRST_READ);
		if (!batch.length) {
			if (!queue.snapshot.tail) missing.clear();
			return;
		}
		pending.after = Infinity;
		const rows = await Promise.allSettled(batch.map((id) => lookupTrack(client, id, lifetime.signal)));
		if (!ownsQueue(pending) || !session.owner.isCurrent()) return;
		const before = missing.size;
		rows.forEach((result, index) => {
			const id = batch[index]!;
			missing.delete(id);
			if (result.status === 'fulfilled') pending.credits.set(id, creditFor(id, result.value));
			else if (retryableCreditError(result.reason)) missing.add(id);
			else pending.credits.set(id, 'denied');
		});
		const progress = missing.size < before;
		pending.delay = progress ? THROTTLED_MS : Math.min(RETRY_MS, pending.delay * 2);
		pending.after = Date.now() + pending.delay;
		if (!progress) return;
		pending.creditsReady = true;
		publishCredits(pending);
	}

	function publishCredits(pending: PendingQueue) {
		if (!ownsQueue(pending) || !mine?.owner.isCurrent() || starting || media.preparing || media.advancing) return;
		pending.creditsReady = false;
		const snapshot = queue.snapshot;
		const tracks = snapshot.tracks.map((track) => recoveredCredit(pending, track));
		if (tracks.some((track, i) => track !== snapshot.tracks[i])) player.replaceQueue({ ...snapshot, tracks });
	}

	// Start and advance grants depend on the queue revision. Append between grants, even on a
	// paused source, but never let a late response write into a replacement move.
	async function fillQueue(reader: ReturnType<typeof queueReader>, delay = THROTTLED_MS) {
		const { pending, read } = reader;
		const owns = () => ownsQueue(pending) && !!queue.snapshot.tail;
		const entries = queue.snapshot.tail?.entries;
		if (!entries || !owns()) return;
		const ready = new Map<number, Track | null>();
		let reading = true;
		// Play Next can take a position while its batch is in flight. Only publish the
		// contiguous prefix of positions still in the queue, including on intervening syncs.
		const append = () => {
			const { tail, tracks, currentIndex } = queue.snapshot;
			if (!tail || !owns() || starting || media.preparing || media.advancing) return;
			const more: Track[] = [];
			let count = 0;
			for (const { position, identity } of tail.entries) {
				const track = ready.get(position);
				if (track === undefined) break;
				if (track) more.push(recoveredCredit(pending, identity ? withIdentity(track, identity) : track));
				count++;
			}
			if (count) {
				delay = THROTTLED_MS;
				const remaining = tail.entries.slice(count);
				if (more.length) queue.adoptCatalogueTracks(more.map((track) => track.id));
				player.replaceQueue({ transfer: pending.owner, currentIndex, tracks: [...tracks, ...more],
					...(remaining.length && { tail: { ...tail, entries: remaining } }) });
			}
			if (reading) return;
			if (!owns()) {
				pending.onSync = undefined;
				return;
			}
			// Retry on a successful device sync. No extra polling while disconnected.
			const after = Date.now() + delay;
			pending.onSync = () => {
				if (Date.now() >= after) void fillQueue(reader, Math.min(RETRY_MS, delay * 2));
			};
		};
		pending.onSync = append;
		for (let at = 0; owns() && at < entries.length; at += FIRST_READ) {
			const batch = entries.slice(at, at + FIRST_READ);
			const rows = await read(batch.map(({ wire }) => wire));
			rows.forEach((track, i) => {
				if (track !== undefined) ready.set(batch[i]!.position, track);
			});
			if (rows.includes(undefined)) break;
		}
		reading = false;
		append();
	}

	const send = (device: MemberDevice, command: DeviceCommand) => api?.sendDeviceCommand(device.device_id, command);

	/**
	 * The API waits for fresh pause confirmations before starting the target. A newer handoff supersedes this one.
	 * On refusal or timeout, try to return playback to the source only while this move still owns it.
	 */
	async function handOff(target: string, source: MemberDevice | undefined, trackId?: DeviceTrackId, displaced = false):
		Promise<'started' | 'observed' | 'delivered' | 'replaced' | 'unconfirmed' | false | undefined> {
		const client = api, session = mine;
		if (!client || !session) return undefined;
		const wasPlaying = source ? isPlaying(source) : playing;
		const since = Date.now();
		const previous = seen, self = !source && target === session.id;
		// Keep the previous move intact until its receiver answers. It may have started
		// and gone offline before reporting acceptance, or never received the start.
		if (self && !displaced && follow && !follow.confirmed && currentMove?.destination === follow.id && currentMove.pending && !currentMove.accepted) {
			const selection = player.selection.track;
			const answered = await observe(follow.id, () => {
				if (seen !== previous || selection !== player.selection.track) return 'replaced' as const;
				if (!currentMove?.pending || currentMove.accepted) return true;
			});
			if (answered !== true) return answered;
		}
		const returning = self && !displaced && !playing && follow?.confirmed ? follow.id : undefined;
		// Ask that receiver for its current pause, even after its row expires. If it missed a
		// background heartbeat, wait for a fresh report so the row cannot age out in transit.
		const peer = returning && others.find((device) => device.device_id === returning);
		if (returning && (!peer || !peer.state?.track_id || peer.seen_ago_ms + performance.now() - receivedAt >= HIDDEN_MS)) {
			const selection = player.selection.track;
			const ready = await observe(returning, (row) => {
				if (seen !== previous || selection !== player.selection.track) return 'replaced' as const;
				if (row?.state?.track_id && row.seen_ago_ms < Date.now() - since) return true;
			});
			if (ready !== true) return ready;
		}
		const from = returning ?? source?.device_id ?? session.id;
		const hasStarted = (row: MemberDevice | null, seq: number) => {
			const state = row?.state;
			return currentMove?.accepted && currentMove.seq === seq && currentMove.destination === target && state && state.track_id === trackId &&
				!state.paused && state.state_ago_ms < Date.now() - since;
		};
		// The start went out, or lapsed, and the receiver has since reported silence: it can no longer play from this move.
		const failed = (seq: number) => currentMove?.seq === seq && !currentMove.pending && !currentMove.accepted;
		let seq: number;
		try {
			seq = await client.requestHandoff(target, { from, local: !source && !self,
				...(displaced ? { displaced: true } : self && follow ? { follow: follow.id } : {}) });
		} catch (error) {
			if (client !== api || mine !== session) return undefined;
			// A missing response cannot tell us whether the server committed. The mailbox still can.
			if (error instanceof ApiError && error.status < 500) return false;
			if (target === session.id && delivered?.seq === seen && seen > previous) return 'delivered';
			return observe(target, (row) => {
				if (seen <= previous) return;
				if (target === session.id && delivered?.seq === seen) return 'delivered' as const;
				if (hasStarted(row, seen)) return 'observed' as const;
				if (failed(seen)) return false;
			});
		}
		if (client !== api || mine !== session) return undefined;
		if (seen > seq) return 'replaced';
		if (!source && !self) media.pauseCurrent();
		if (self && delivered?.seq === seq) return 'delivered';
		const outcome = await observe(target, (row) => {
			if (seen > seq) return 'replaced' as const;
			if (target === session.id && delivered?.seq === seq) return 'delivered' as const;
			if (hasStarted(row, seq)) return 'started' as const;
			if (failed(seq)) return false;
		});
		if (outcome === 'delivered' && source) {
			await delivered?.done;
			if (seen !== seq) return 'replaced';
			if (!playing && !waiting) resumableId = source.device_id;
		}
		if (outcome !== false || !wasPlaying) return outcome;
		// Acceptance only queues the fallback. Only its actual local start can announce playback.
		try {
			const back = await client.requestHandoff(from, { from, local: false, after: seq });
			if (client !== api || mine !== session) return undefined;
			if (from === session.id) fallback = back;
		} catch { /* The destination may already have taken it. */ }
		return 'unconfirmed';
	}

	/** Another device paused for a move that failed, so its Play stays on offer here. */
	function moveFailed(source: MemberDevice | undefined, notice: string): void {
		if (source) resumableId = source.device_id;
		player.announceQueue(notice, true);
	}

	/**
	 * Play here with this device's own track: the API pauses whatever may be sounding, then hands this device its start.
	 * A missing play alone does not establish a takeover. A press while a move is under way waits for that move.
	 */
	function reclaim(reason: 'start' | 'resume' | 'missing'): Promise<void> | undefined {
		const holder = active, session = mine;
		if (!session) return;
		if (moving) return Promise.resolve();
		if (reason === 'resume') {
			if (!yielded || yielded.grant !== player.selection.streamUrl) return;
			// A lost POST reply ends the picker wait early. Do not steal the move while the receiver loads.
			if (Date.now() < yielded.until && holder?.device_id !== yielded.to) return Promise.resolve();
		}
		if (reason === 'start' && !holder && !seen) return;
		if (reason === 'missing' && !others.some((device) => device.state?.track_id)) return;
		moving = true;
		if (reason === 'missing') missingGrant = player.selection.streamUrl;
		return handOff(session.id, undefined, undefined, reason === 'missing').then((moved) => {
			if (session !== mine || moved === undefined) return;
			missingGrant = undefined;
			moving = false;
			if (moved === false) player.announceQueue(holder ? `Could not reach ${holder.label}.` : 'Could not start playback.', true);
			kick(0);
		});
	}

	function pin(device: MemberDevice, patch: { paused?: boolean; volume?: number }): void {
		pinned = { ...(pinned?.id === device.device_id ? pinned : {}), ...patch, id: device.device_id, until: Date.now() + PIN_MS };
		devices = devices.map((row) => row.device_id === device.device_id && row.state ? { ...row, state: { ...row.state, ...patch } } : row);
	}

	/** What `accept` makes of `target`'s row on the syncs from now on; false after CONFIRM_MS, undefined if this player stops. */
	function observe<T>(target: string, accept: (row: MemberDevice | null) => T | undefined): Promise<T | false | undefined> {
		watch?.cancel();
		fastUntil = Date.now() + CONFIRM_MS;
		kick(0);
		return new Promise((resolve) => {
			const finish = (result: T | false | undefined) => {
				clearTimeout(limit);
				if (watch === me) watch = undefined;
				fastUntil = 0;
				resolve(result);
			};
			const limit = setTimeout(() => finish(false), CONFIRM_MS);
			const me = {
				id: target,
				check: (row: MemberDevice | null) => {
					const result = accept(row);
					if (result !== undefined) finish(result);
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
			const { recording, edition } = parseWire(id);
			const local = queue.snapshot.tracks.find((track) => wireId(track) === id);
			if (local) return {
				mbid: recording, track_id: edition, title: local.title, artist: local.artist, artist_mbid: local.artistMbid ?? null,
				release: local.album ?? null, art_url: local.artworkUrl ?? null, duration_ms: local.durationMs ?? null,
				available: true, release_mbid: null, year: null, medium_no: null, track_no: null
			};
			const row = (await readTracks(client, [recording], lifetime.signal, known).catch(() => known)).get(recording);
			return row && row.mbid === recording && (!edition || row.track_id === edition) ? row : null;
		},

		async transferTo(device: MemberDevice): Promise<void> {
			if (moving || !mine || device.device_id === mine.id) return;
			const from = remote, session = mine;
			if (device.device_id === from?.device_id) return;
			const current = queue.snapshot.tracks[queue.snapshot.currentIndex];
			const trackId = from ? from.state?.track_id : current && wireId(current);
			if (!trackId) return;
			moving = true;
			const moved = await handOff(device.device_id, from, trackId);
			if (session !== mine) return;
			moving = false;
			if (moved === undefined) return;
			if ((moved === 'started' || moved === 'observed') && !from) {
				follow = { id: device.device_id, seq: seen, confirmed: true };
				// Without our POST's sequence, keep the paused grant behind the handoff.
				if (moved === 'started') player.stopPlayback();
			}
			if (moved === false) moveFailed(from, 'Could not move playback.');
			// It took the move and has not been heard from since; it may be playing out of reach, so this one stays quiet.
			if (moved === 'unconfirmed') moveFailed(from, `Could not confirm playback on ${device.label}.`);
			kick(0);
		},

		async playHereFromRemote(): Promise<void> {
			const device = remote, session = mine;
			if (moving || !session || !device?.state?.track_id) return;
			moving = true;
			const moved = await handOff(session.id, device);
			if (session !== mine) return;
			moving = false;
			if (moved === false || moved === 'unconfirmed') moveFailed(device, `Could not reach ${device.label}.`);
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
