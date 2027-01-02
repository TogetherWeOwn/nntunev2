import { untrack } from 'svelte';
import { fromStore } from 'svelte/store';
import { ApiClient, ApiError, holdOwner } from '../api/client.js';
import { isMbid, readBoundAlbum as readAlbum, readBoundTrack as readTrack, songKey, type CatalogueTrack, type SavedSong } from '../catalogue/client.js';
import type { DeviceTrackId, PlayId, RecordingId } from '../catalogue/ids.js';
import { queuedTrack } from '../catalogue/play.js';
import type { createPlayerController } from './controller.svelte.js';
import { activeDevice, describeDevice, isPlaying, nameDevices, positionAfter } from './devices.js';
import { claimPlay, sendControl } from '../latest.js';
import type { DeviceCommand, DeviceQueue, DevicesApi, DeviceState, DeviceSync, MemberDevice, PendingCommand, SoloDevice } from './devicesApi.js';
import type { Chosen, Press } from './mediaController.js';
import { currentTrack, mergeTrackIdentity, recordingOf, selectTrack, type LoadingEntry, type QueueState, type Track } from './queue.js';

type Player = ReturnType<typeof createPlayerController>;
type Api = DevicesApi & Pick<ApiClient, 'get'>;
/** What a move still owes the queue that it brought: songs that load, and the artists of Library songs that came without one. */
type PendingQueue = {
	owner: symbol;
	onSync: () => void;
	append?: () => void;
	/** What the catalogue said: a track that names the artist, null for no artist, or undefined if it will never tell. */
	artists: Map<RecordingId, Track | null | undefined>;
	/** Recordings to ask for again, those that waited longest first. */
	failed: Set<RecordingId>;
	/** Recordings whose answer has not come yet. */
	asking: Set<RecordingId>;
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
function queueId(track: Track): DeviceTrackId {
	const wire = wireId(track);
	const release = /^\/v1\/art\/release\/([^/]+)\/(?:250|500|1200)$/.exec(track.artworkUrl ?? '')?.[1];
	return release && isMbid(release) && track.recordingMbid && isMbid(track.recordingMbid) && isMbid(track.id) && wire !== track.id
		? `${release}--${wire}` : wire;
}

function queueEntry(id: DeviceTrackId) {
	const [release, candidate, extra] = id.split('--');
	if (candidate && release && extra === undefined && isMbid(release)) {
		const { recording, edition } = parseWire(candidate);
		if (edition && isMbid(recording) && isMbid(edition)) {
			return { wire: candidate, edition, song: { mbid: recording, release_mbid: release } };
		}
	}
	const { recording, edition } = parseWire(id);
	return { wire: id, edition, song: { mbid: recording, release_mbid: undefined } };
}

const QUICK_MS = 400;
// The API refuses a device's sync within 250 ms of its last one, timed when each reaches the database. The last one got
// there before its reply came back, so a sync that starts this long after that reply is never refused.
const PACE_MS = 260;
const RETRY_MS = 15_000;
// A start elsewhere waits until this device has heard of it, which without device sync takes a report to the start route.
const REPORT_MS = 5_000;
const THROTTLED_MS = 1_000;
const HIDDEN_MS = 15_000;
// The API delivers a handoff for 30 s. A move waits that long, and a little more for the report that follows, for the
// target to start; once it gives up, that handoff can no longer start anything.
const COMMAND_HOLD_MS = 30_000;
const CONFIRM_MS = COMMAND_HOLD_MS + 2_000;
// A device that has to wait longer asks again before its handoff runs out. A device that comes back in between would find
// nobody waiting for it and play on.
const RENEW_MS = COMMAND_HOLD_MS - 5_000;
// A device syncs every 2 s beside another one, so one that was paused would have said within this time that it plays.
const QUIET_MS = 2_500;
// With no answer for this long the API cannot be asked, and playback must not hang on that. Two slow syncs fit in it.
const UNHEARD_MS = 8_000;
// The API lets another device start 45 s after the last sync it got from this one. One that plays beside others stops by
// itself before then, counted from when it sent that sync, because what it has loaded can sound for minutes without a network.
const RIGHT_MS = 43_000;
// A device that waits for another one's report syncs every QUICK_MS, so by then it has seen it and asked.
const HEARD_MS = 1_500;
// Playback that stopped because the API could not be reached goes on by itself within this time. Later it would be a surprise.
const GO_ON_MS = 5 * 60_000;
// The API counts a device out this long after its last word. From then on the member can start here although one that played
// alone may still sound.
const LAPSED_MS = 45_000;
// A start asked for later than this after its last word no longer waits for it. One that waits already goes on waiting: only
// word of that device or the member starts it, never the clock. The API keeps the name an hour longer for that.
const DAY_MS = 24 * 60 * 60_000;
// What the member asked for waits this long for such a device. Later it would be a surprise.
const PICK_MS = 10 * 60_000;
// While that device is out of reach, this one syncs at the pace of a device beside another.
const AWAY_MS = 2_000;
// The API takes up to 2000 queue ids (the longest playlist) in a body of at most 320 KiB.
const QUEUE_MAX = 2_000;
const QUEUE_BYTES = 300_000;
const WIRE_ID = /^[A-Za-z0-9_-]{1,512}$/;
// Playback starts once the first entries are known; the rest of a long queue fills in behind it.
const FIRST_READ = 4;

const transferPrefix = (seq: number) => `${QUEUE_PREFIX}from-${seq}-`;

function boundedQueue(wires: readonly DeviceTrackId[], receivedTransfer: number): DeviceQueue {
	const ids: DeviceTrackId[] = [];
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

// Each move owns its misses. A confirmed absence can be skipped, a rejected read leaves a gap.
// Wait for its neighbours too, so retrying the gap never repeats successful reads.
function queueReader(client: Api, signal: AbortSignal, tracks: Track[]) {
	const local = new Map(tracks.map((track) => [wireId(track), track]));
	const found = new Map<string, Promise<CatalogueTrack | null>>();
	function lookup(song: SavedSong) {
		const key = songKey(song);
		const cached = found.get(key);
		if (cached) return cached;
		const request = readTrack(client, song, signal).catch((error) => {
			found.delete(key);
			throw error;
		});
		found.set(key, request);
		return request;
	}
	// A repeated recording has no single result for a release without a disc and track
	// number. The release page lists each position with its own playable ID.
	const releases = new Map<string, Promise<CatalogueTrack[]>>();
	function releaseTracks(release: string) {
		const cached = releases.get(release);
		if (cached) return cached;
		const request = readAlbum(client, release, signal)
			// Only a song that is in the queue already is taken from these, so Allow explicit content has had its say.
			.then(({ album, tracks }) => album.release_mbid === release ? tracks as CatalogueTrack[] : [])
			.catch((error) => {
				if (error instanceof ApiError && error.status === 404) return [];
				releases.delete(release);
				throw error;
			});
		releases.set(release, request);
		return request;
	}
	async function resolve(id: DeviceTrackId): Promise<Track | null> {
		const { wire, edition, song } = queueEntry(id);
		const cached = local.get(wire);
		// Playback does not wait for the artist of a Library song. `askArtists` looks it up meanwhile.
		if (cached && !(cached.titleIsFallback && song.release_mbid)) return cached.artistMbid ? cached : { ...cached, artistUnknown: true };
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
		const track = edition && row.track_id !== edition
			? mergeTrackIdentity({ id: edition, recordingMbid: song.mbid, title: 'Unknown track', titleIsFallback: true, artist: '', streamUrl: '' }, queuedTrack(row))
			: queuedTrack(row);
		return wireId(track) === wire ? track : null;
	}
	return async (ids: DeviceTrackId[]) => {
		const rows = await Promise.allSettled(ids.map(resolve));
		return rows.map((row) => row.status === 'fulfilled' ? row.value : undefined);
	};
}

const STOP_STATUSES = new Set([401, 403, 404, 412]);
const PIN_MS = 6_000;

const defaultApi = ({ owner, binding }: NonNullable<Player['device']>): Api => {
	const client = new ApiClient({ baseUrl: '', session: { owner, binding } });
	let loaded: DevicesApi | undefined;
	let loading: Promise<DevicesApi> | undefined;
	const load = () => (loading ??= import('./devicesApi.js').then((mod) => (loaded = mod.createDevicesApi(client))));
	/** A report, command or handoff can carry the listener's songs, so none is sent once the browser may have someone else's cookie. A sign-off carries none and is not held back. */
	const send = async <T>(ask: (api: DevicesApi) => Promise<T>) => {
		const api = await load(), sent = await holdOwner(owner, () => ask(api), 0);
		if (!sent) throw new Error('Account changed');
		return sent.reply;
	};
	return {
		get: client.get.bind(client),
		syncDevices: (body, signal) => send((api) => api.syncDevices(body, signal)),
		sendDeviceCommand: (deviceId, command) => send((api) => api.sendDeviceCommand(deviceId, command)),
		requestHandoff: (deviceId, body) => send((api) => api.requestHandoff(deviceId, body)),
		// pagehide cannot wait for this chunk to download; with none loaded, nothing was ever reported.
		forgetDevice: async (deviceId, visit) => loaded ? loaded.forgetDevice(deviceId, visit)
			: loading ? (await loading).forgetDevice(deviceId, visit) : undefined
	};
};

/** What the member asked to start here and can take back. `held` once it waits for a device that may sound out of reach, `sent`
 * once its handoff may exist, and `anyway` once they said to start although that device may sound. The play that is selected
 * here is `gone` while nobody is known to have replaced it, and `displaced` when the API confirmed another device's start.
 * `press` is the last press here when it was asked for. */
type Asked = { seq: number; since: number; press: Press; held?: boolean; sent?: boolean; anyway?: boolean; displaced?: boolean; canceled?: boolean; gone?: boolean };
/** `seq` stays 0 while its handoff is not known, and `queue` holds a pick that is not selected yet. Once `shown`, a new pick is selected at once.
 * Before that, one more of the member's own `pauses` takes it back. */
type Picked = Asked & { play: () => Promise<void>; pauses: number; queue?: Chosen; shown?: boolean; selected?: symbol };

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
	// Another device that played alone when the API last heard of it, with when that was here. Undefined with an API that does not say.
	let solo = $state.raw<(SoloDevice & { at: number }) | null>();
	// What waits here, and for how long nobody has heard of that device.
	let wanted = $state.raw<Asked>(), holding = $state.raw(false), silent = $state.raw(0), insisted = $state.raw(false);
	// How often Play was pressed since that wait began.
	let called = $state.raw(0);
	const pending = $derived(holding && solo ? { label: solo.label, kind: solo.kind, away: silent > HIDDEN_MS + QUIET_MS && !insisted, offered: silent >= LAPSED_MS && !insisted } : undefined);
	const playing = $derived(player.transportStatus === 'playing' || player.transportStatus === 'starting' || player.transportStatus === 'retrying');
	const others = $derived(nameDevices(devices.filter((device) => !device.is_self)));
	const active = $derived(playing ? undefined : activeDevice(others));
	const remote = $derived(active ?? others.find((device) => device.device_id === resumableId && device.state?.track_id));

	let api: Api | undefined;
	let mine: NonNullable<Player['device']> | undefined;
	let lifetime = new AbortController();
	let timer: ReturnType<typeof setTimeout> | undefined, due = 0, replied = 0;
	// The report on its way that says this device is silent.
	let resting: Promise<unknown> | undefined;
	let request: AbortController | undefined, again = false, answer = false, stopped = false, throttled = false;
	let pinned: { id: string; until: number; paused?: boolean; volume?: number } | undefined;
	let commands = Promise.resolve();
	const known = new Map<string, CatalogueTrack | null>();
	let owed = false;
	let fastUntil = 0;
	let hint = RETRY_MS;
	let moving = $state.raw(false);
	// The last press here when the member sent playback away from here, until that move is over.
	let leaving: Press | undefined;
	// The confirmation that failed belongs to this grant. A poll can deliver the move before its POST returns.
	let missingGrant: string | undefined;
	let accepted = 0;
	let currentMove: DeviceSync['handoff'] = null;
	let receivedTransfer = 0;
	let follow: { id: string; seq: number; confirmed: boolean } | undefined;
	// A paused grant can still be valid while the other device loads. It no longer authorizes a local resume.
	let yielded: { grant: string; to: string; until: number } | undefined;
	/** Play that waits for the next sync. One more of the member's own `pauses` takes it back. */
	let pressed: { pauses: number } | undefined;
	let fallback: number | undefined;
	// What the member picked here waits for its turn.
	let picked: Picked | undefined;
	// What plays here started, or goes on, although such a device may sound: the member said so. Until that device is heard of,
	// or another one takes over, a pause does not make them say it again.
	let risked = false;
	// The handoff of a start that the member no longer wanted. Until its number is known, the next one here can only be that.
	let dropped = 0, refusing = 0;
	let aging: ReturnType<typeof setTimeout> | undefined;
	// When this page last ran a sync while something waits. A page that slept in between has let its request lapse, and coming
	// back is no wish to start it.
	let awake = 0;
	// The handoff whose turn this device took itself, because the device that held it up could not be reached. It is -1
	// after a start without any, until the API has that start on record.
	let taken = 0;
	// The device that the newest handoff stopped. It gets its playback back if the start then fails or never comes: `until`
	// is how long a failed start counts, and `asked` is the handoff that this was asked for. It has no `id` while only a
	// comparison with the devices `before` that handoff can tell which one it is.
	let silenced: { id?: string; before: MemberDevice[]; until: number; asked: number } | undefined;
	// The handoff that cut off playback here, until some start succeeds. Another device can ask for this one's playback back
	// without knowing whether it was paused, and only this device knows.
	let interrupted: { seq: number; press: Press } | undefined;
	// The member asks for playback here.
	let resuming = false;
	// The API lists this page with its track. A page that signed off can come back with everything else it knew.
	let listed = false;
	// It has signed off and is not back yet.
	let away = false;
	// How often this page has signed off. A sign-off can arrive long after the browser has brought the page back, so it names
	// the visit that it ends, and all that the page says later belongs to the next one.
	let visit = 0;
	// The visit whose number no sync carries: the first, which the API assumes, or one in which it refused the number, as an
	// API from before it does.
	let uncounted = 0;
	// It has signed off, and the API has not answered it since.
	let returned = false;
	// Syncs in a row that got no answer.
	let failures = 0;
	// When this device sent the last sync that got an answer, and whether another page was there. Undefined once it started
	// without asking.
	let renewed: { wall: number; monotonic: number; beside: boolean } | undefined;
	let expiry: ReturnType<typeof setTimeout> | undefined;
	// Until when the start route has this device down as one that plays, while device sync gives no answer.
	let vouched = 0;
	// When this device last asked whether another start has replaced its play.
	let doubted = 0;
	// Playback that stopped because that time ran out. It goes on once the API answers, unless somebody paused it or another
	// device started. The first answer only puts this pause on record, so that whoever waited for it asks first.
	let lapsed: { grant: string; pauses: number; until: number; back?: boolean } | undefined;
	// How many devices the member's plan lets play at once, and how many it did when the newest handoff made room.
	let streams = 1, madeFor = 1;
	// How long ago an older page last said that it plays. It is not in the list, but it stops for a handoff like any other.
	let older: number | undefined;
	// A wait on one other device: each sync it spans runs quickly and hands over that device's row as the API sent it,
	// null once it is no longer live.
	let watch: { id: string; check: (row: MemberDevice | null) => void; failed: () => void; cancel: () => void } | undefined;
	// The newest handoff this device has heard of. Only its destination may start from it: every other device drops any
	// start it has not yet made, and reports itself playing until that start has finished or stopped.
	let seen = 0;
	// The newest handoff the last reply settled here, repeated on each sync: only a pause sent after that answers it.
	// Undefined with an API from before this field, which refuses it.
	let heard: number | undefined = 0;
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
	const runnable = () => !stopped && !away && (!hidden() || playing || owed || !!player.selection.track);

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
			let pending = of.loading && of.transfer === filling?.owner ? of.loading.map(({ wire }) => wire) : [];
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
		if (request) again = true;
		else if (!timer || Date.now() + delay < due) schedule(delay);
	}

	/** Another device may sound out of reach: it played alone when it was last heard of, less than a day ago. */
	const unsure = () => !!solo && performance.now() - solo.at < DAY_MS;

	/** No time that passes makes this start safe. */
	const held = (asked: Asked | undefined) => !!asked?.held && !!solo && !asked.anyway;

	/** Whether the API has to wait for such a device. Otherwise it waits for a silent one only 45 s. When this changes while a
	 * request is on its way, that one is replaced: a device that the member knew nothing of can get lost meanwhile. */
	function waitsForSolo(asked: Asked): boolean {
		return solo !== undefined && !asked.anyway && (!solo || !!asked.held || unsure());
	}

	/** How long nobody has heard of the device that played alone. */
	function age(): void {
		clearTimeout(aging);
		silent = solo ? performance.now() - solo.at : 0;
		if (wanted && unsure()) holding = wanted.held = true;
		if (wanted && solo && silent < LAPSED_MS) aging = setTimeout(age, Math.min(1_000, LAPSED_MS - silent));
	}

	function meet(other: SoloDevice | null | undefined): void {
		// This API was replaced by an older one that would start here after 45 s, whatever still sounds.
		if (other === undefined && solo) drop(`Could not reach ${solo.label}. Nothing was started.`);
		solo = other && { ...other, at: performance.now() - other.seen_ago_ms };
		// It was heard of again, so it is waited for whatever the member said before.
		if (!other || other.seen_ago_ms < LAPSED_MS) {
			insisted = risked = false;
			if (wanted) wanted.anyway = false;
		}
		age();
	}

	const late = (asked: Asked) => Date.now() - asked.since > PICK_MS;

	function waits(asked?: Asked): void {
		wanted = asked;
		holding = !!asked?.held;
		insisted = !!asked?.anyway;
		called = 0;
		resuming = false;
		awake = Date.now();
		age();
	}

	/** Whether that playback still goes on here if it comes back. A pause pressed here since then asks for silence. */
	const goesBack = () => !!interrupted && !quiet(interrupted.press);

	/** `press` is the last one here while it still sounded, or waited to. */
	function interrupt(seq: number, press = wanted?.press ?? media.press): void {
		if (!goesBack()) interrupted = { seq, press };
	}

	/** The last press here is a Pause that came after `press`. */
	const quiet = (press: Press) => !media.press.plays && media.press.pauses !== press.pauses;

	/**
	 * Makes a start that was asked for at `press`. Whatever is pressed here meanwhile belongs to it: a pick plays instead, and a Pause
	 * leaves it silent. Otherwise it would end as one that failed, and the device that made way for it would play again.
	 */
	async function carryOut(press: Press, current: () => boolean, start: () => Promise<void> | undefined): Promise<void> {
		await start();
		for (let last = press; current() && last !== media.press;) {
			last = media.press;
			await last.done;
			// Play leaves the start to the move under way, and the Pause before it has ended that one.
			if (current() && last === media.press && last.plays && last.pauses !== press.pauses && !plays(1)) await media.playCurrent(() => undefined);
		}
	}

	/** Stops for another device. What the member picked here can still wait for its turn. */
	function halt(): void {
		media.pauseCurrent(false);
		if (picked) picked.pauses = media.pauses;
	}

	/** Takes back what waits here. A start for it that is on its way already does nothing here. */
	function drop(said?: string): void {
		const asked = wanted;
		if (!asked) return;
		asked.canceled = true;
		picked = interrupted = undefined;
		moving = false;
		waits();
		if (asked.seq) withdraw(asked.seq);
		else if (asked.sent) refusing = Date.now() + LAPSED_MS;
		watch?.cancel();
		if (said !== undefined) player.announceQueue(said, true);
		kick(0);
	}

	/** Whoever comes back then finds nobody waiting and plays on. */
	function withdraw(seq: number): void {
		refusing = 0;
		dropped = Math.max(dropped, seq);
		if (!mine || solo === undefined) return;
		void api?.requestHandoff(mine.id, { from: mine.id, local: true, after: seq, solo: 'cancel' }).catch(() => undefined);
	}

	function receive(reply: DeviceSync): void {
		const now = Date.now();
		meet(reply.solo);
		if (wanted && late(wanted)) drop(solo ? `Could not reach ${solo.label}. Nothing was started.` : 'Nothing was started.');
		else if (picked?.shown && !player.selection.track) drop('');
		if (pinned && pinned.until < now) pinned = undefined;
		const pin = pinned, joined = devices.length > 0, holder = playing ? mine?.id : active?.device_id, last = currentMove, before = devices;
		devices = reply.devices.map((device) => {
			if (!pin || pin.id !== device.device_id || !device.state) return device;
			let { state } = device;
			if (pin.paused !== undefined) { if (state.paused === pin.paused) pin.paused = undefined; else state = { ...state, paused: pin.paused }; }
			if (pin.volume !== undefined) { if (state.volume === pin.volume) pin.volume = undefined; else state = { ...state, volume: pin.volume }; }
			return state === device.state ? device : { ...device, state };
		});
		if (pin && pin.paused === undefined && pin.volume === undefined) pinned = undefined;
		receivedAt = performance.now();
		listed = reply.devices.some((device) => device.is_self && device.state?.track_id);
		older = reply.older_ago_ms;
		const limit = streams;
		streams = reply.max_streams ?? 1;
		if (reply.handoff) heard = reply.handoff.heard;
		if (queueToSend()) again = true;
		if (yielded && reply.devices.some((device) => device.device_id === yielded?.to && isPlaying(device))) yielded.until = 0;
		const handoff = reply.handoff;
		const moved = !!handoff && handoff.seq > seen && handoff.destination !== mine?.id;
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
			madeFor = Math.max(limit, streams);
			if (now < refusing && handoff.destination === mine?.id && !wanted) withdraw(seen);
			// It started here while nobody answered, and hears of this move only now. The start route knows which of the two came last.
			const unheard = taken !== 0 && playing && handoff.accepted && !reply.commands.some(({ kind }) => kind === 'pause');
			taken = 0;
			again = answer = true;
			startBy = handoff.destination === mine?.id ? Date.now() + COMMAND_HOLD_MS : 0;
			// Who goes on if this start fails: who played, or where the music comes from if that one has sounded since. After a
			// second press nobody plays yet, and the device that the first one stopped still counts, unless it is this destination.
			const { source, destination } = handoff, loading = last?.pending && !last.accepted ? last.destination : undefined;
			const played = source !== destination && sounded(source, handoff, before) ? source : holder;
			// It was given back here, and it goes nowhere from here.
			const returned = destination === mine?.id && source === destination && !picked && !resuming;
			if (played || !silenced?.id || (silenced.id === destination && loading && !returned)) {
				const from = played ?? loading;
				if (joined && from !== destination) silenced = { id: from, before, until: 0, asked: 0 };
				else if (played) silenced = undefined;
			}
			// An earlier start that failed says nothing about this one.
			if (silenced) silenced.until = 0;
			if (handoff.destination !== mine?.id && unheard) void ownPlay().then((may) => {
				if (may === 'yes') taken = -1;
				else if (may) halt();
			});
			else if (handoff.destination !== mine?.id) {
				if (plays() || resuming || picked || lapsed || playsOnArrival(reply.commands)) interrupt(handoff.seq);
				starts++;
				risked = false;
				// The reply that carried this move's pause can be lost. A page's first sync only shows how the last move ended.
				const missed = joined && (handoff.accepted || handoff.pending);
				if (player.selection.streamUrl && (media.preparing || !playing || missed || reply.commands.some(({ kind }) => kind === 'pause'))) {
					yielded = { grant: player.selection.streamUrl, to: handoff.destination, until: now + COMMAND_HOLD_MS };
				}
				if (starting || media.preparing || (missed && !lapsed)) {
					media.pauseCurrent(false);
					if (pressed) pressed.pauses = media.pauses;
				}
			}
		}
		const receiver = follow;
		if (receiver && handoff?.destination === receiver.id) {
			receiver.confirmed ||= !!handoff.accepted || (handoff.seq > receiver.seq && reply.devices.some((device) =>
				device.device_id === receiver.id && device.queue_rev?.startsWith(transferPrefix(receiver.seq))));
		}
		// Its receiver has started or answered, so nothing is loading there that Play here has to wait for. Its row alone cannot
		// tell once it is paused again.
		if (yielded && handoff && (handoff.accepted || !handoff.pending) && handoff.destination === yielded.to) yielded.until = 0;
		const session = mine;
		for (const command of reply.commands) {
			if (command.handoff !== undefined && (command.handoff < seen || command.handoff === taken || command.handoff <= dropped)) continue;
			// This one is silent already. That pause made way for another device and says nothing about going on here.
			if (moved && lapsed && command.kind === 'pause') continue;
			const own = command.handoff !== undefined && wanted && (!wanted.seq || wanted.seq === command.handoff) ? wanted : undefined;
			// Whatever the turn was asked for, this device plays what the member picked here.
			const chosen = own && own === picked ? picked : undefined;
			// A remote Play on a yielded grant asks for a handoff. Only its eventual mailbox start
			// may withhold the source track, which the API needs to deliver that very handoff.
			const delegated = command.kind === 'play' && !command.handoff && yielded && yielded.grant === player.selection.streamUrl;
			// Given back to a device that was paused all along.
			const unwanted = command.kind === 'play' && command.handoff !== undefined && !chosen && !playing && !resuming && !goesBack();
			const start = !delegated && !unwanted && (command.kind === 'play' || command.kind === 'transfer');
			const allowed = starts, ours = moving;
			if (start) starting++;
			const missing = missingGrant, displaced = wanted?.displaced;
			// A press from here on is newer than this start. One that was asked for here counts from its own press.
			const press = own?.press ?? media.press;
			if (command.handoff !== undefined) risked = !!wanted?.anyway;
			let over: ReturnType<typeof outgrown> | undefined, asked: Promise<void> | undefined;
			commands = commands.then(async () => {
				if (session !== mine || allowed !== starts || unwanted) return;
				// Somebody sent this music here from another device. What was asked for here has had its turn at the press.
				if (command.kind === 'transfer' && !ours) claimPlay();
				over = outgrown();
				const run = () => chosen ? startPicked(chosen) : apply(command, allowed, press, missing, displaced);
				await (start ? carryOut(press, () => session === mine && allowed === starts, run) : run());
			}).catch(() => undefined).finally(() => {
				if (!start) return;
				starting--;
				if (session !== mine) return;
				// A newer handoff went elsewhere while this start ran: it stops before this device reports itself paused.
				if (allowed !== starts) media.pauseCurrent(false);
				const sounding = player.transportStatus === 'playing' && media.audio?.paused === false;
				if (command.handoff === seen && allowed === starts && (sounding || quiet(press))) {
					accepted = seen;
					follow = undefined;
					if (command.kind === 'transfer') {
						receivedTransfer = seen;
						mineQueue = undefined;
					}
					// Playback can pause again before the first sync. Keep the listener's new place.
					if ((media.audio?.currentTime ?? 0) > 0) handed = undefined;
				}
				// The start is over by now, so whatever the member presses during this takes its own turn.
				if (command.handoff !== undefined && allowed === starts) asked = Promise.resolve(over?.()).then((refused) => {
					if (allowed !== starts) return;
					if (refused && !quiet(press)) void askAgain(chosen?.play ?? (command.kind === 'transfer' ? async () => restart(starts) : goOnHere), chosen?.queue);
					else settle(press);
				});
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
				interrupted = undefined;
				delivered = { seq: command.handoff, done: commands.then(() => asked) };
			}
		}
		// It was alone and played on without an answer for so long that the API dropped it. Whoever plays now started later.
		if (playing && full() && left() <= 0) halt();
		// A device that was not asked, or was given up on, still plays.
		else if (playing && taken && full(older !== undefined)) {
			taken = 0;
			void api?.requestHandoff(mine!.id, { from: mine!.id, local: true }).catch(() => undefined);
		} else if (taken < 0 && devices.some((device) => device.is_self && isPlaying(device))) taken = 0;
		// A page from before picks waited starts at once and asks nobody, and says so late or never when its syncs fail. The
		// start route knows whether that start replaced this play.
		else if (playing) {
			const heard = others.filter((device) => device.state?.paused === false).length >= streams;
			if ((heard || others.some((device) => device.seen_ago_ms > HIDDEN_MS + QUIET_MS)) && now - doubted >= (heard ? REPORT_MS : RETRY_MS)) {
				doubted = now;
				void ownPlay().then((may) => { if (may === 'missing') halt(); });
			}
		}
		// It has started. Once that device signs off, the API no longer says so.
		if (handoff?.accepted) silenced = undefined;
		if (handoff?.accepted && interrupted && handoff.seq >= interrupted.seq) interrupted = undefined;
		if (silenced && handoff) silenced.id ??= stoppedBy(handoff, silenced.before);
		// This device played on through that move, or another one plays without it. A later pause on either is the member's own.
		if (silenced?.id === mine?.id && !handoff?.pending && (playing || full())) silenced = undefined;
		if (silenced?.id && handoff && silenced.asked !== seen && !playing && !starting && !moving) {
			const owed = silenced, id = silenced.id, own = id === mine?.id, here = handoff.destination === mine?.id;
			// The API says that the start went out, and the reply that carried it never arrived.
			const lost = handoff.heard === seen && delivered?.seq !== seen;
			// Nobody took the turn that this device was stopped for. The API refuses if the start went out after all.
			const unused = !handoff.pending && !handoff.accepted;
			if (here ? own ? lost && goesBack() : lost || now < owed.until : own && unused) {
				owed.asked = seen;
				void api?.requestHandoff(id, { from: id, local: here, ...(!here && { after: seen }) }).catch((error) => {
					if (!(error instanceof ApiError) || error.status >= 500) owed.asked = 0;
				});
			}
		}
		if (lapsed) {
			const over = playing || starting || now > lapsed.until || lapsed.grant !== player.selection.streamUrl || lapsed.pauses !== media.pauses ||
				full(older !== undefined) || (unsure() && !risked);
			if (over) lapsed = undefined;
			// While another device asks or loads, this one waits: if that start fails, playback goes on here.
			else if (!moving && !handoff?.pending && others.filter(({ state }) => state && !state.paused).length < streams) {
				if (lapsed.back) void goOn();
				else {
					lapsed.back = true;
					kick(HEARD_MS);
				}
			}
		}
		if (!starting) filling?.onSync?.();
	}

	/**
	 * Whether another device has sounded since `before`, although nobody saw it play: its place has moved. One that had
	 * no song by then, or was not listed, can only be the one that the music comes from.
	 */
	function sounded(id: string | undefined, handoff: NonNullable<DeviceSync['handoff']>, before: MemberDevice[]): boolean {
		const now = others.find((device) => device.device_id === id)?.state, then = before.find((device) => device.device_id === id)?.state;
		return !!now?.track_id && (then?.track_id ? then.position_ms !== now.position_ms : id === handoff.source);
	}

	/** The device that a handoff stopped, once its report shows that it had sounded. */
	const stoppedBy = (handoff: NonNullable<DeviceSync['handoff']>, before: MemberDevice[]) =>
		others.find(({ device_id }) => device_id !== handoff.destination && sounded(device_id, handoff, before))?.device_id;

	/** Play was sent here just before a move away from here, whose own pause comes last. */
	function playsOnArrival(sent: readonly PendingCommand[]): boolean {
		const asked = sent.filter(({ kind, handoff }) => handoff === undefined && (kind === 'play' || kind === 'pause'));
		if (asked.at(-1)?.kind === 'pause') asked.pop();
		return asked.at(-1)?.kind === 'play';
	}

	/** It sounds, or will without another press: between two songs nothing sounds. */
	const plays = (own = 0) => playing || starting > own || media.preparing || media.advancing;

	/** How long this device may still sound without an answer. */
	const left = () => renewed ? RIGHT_MS - Math.max(Date.now() - renewed.wall, performance.now() - renewed.monotonic) : Infinity;

	/** Stops playback here once its time beside another page has run out. A machine that slept wakes up past the end, so it looks every second. */
	function expire(): void {
		clearTimeout(expiry);
		if (!renewed?.beside || !playing) return;
		if (left() > 0) { expiry = setTimeout(expire, Math.min(left(), 1_000)); return; }
		renewed = undefined;
		halt();
		const grant = player.selection.streamUrl;
		if (!grant || !mine) return;
		yielded = { grant, to: mine.id, until: 0 };
		lapsed = { grant, pauses: media.pauses, until: Date.now() + GO_ON_MS };
		player.announceQueue('Paused. Connection lost.', true);
	}

	/** What the start route says about the play that sounds here: 'missing' once a start elsewhere has replaced it. Undefined if it is over by then. */
	async function ownPlay(): Promise<'yes' | 'missing' | 'no' | undefined> {
		const grant = player.selection.streamUrl;
		if (!playing || !grant) return;
		const may = await player.holdsPlay();
		return playing && grant === player.selection.streamUrl ? may : undefined;
	}

	/**
	 * Device sync gives no answer, so the start route hears what this device does and says whether it has to stop. With
	 * `starts` it hears that before anything sounds.
	 */
	async function report(starts = false): Promise<'heard' | 'stop' | 'unknown' | undefined> {
		const session = mine, grant = player.selection.streamUrl, sentAt = { wall: Date.now(), monotonic: performance.now() }, state = localState(), now = visit, beside = !alone();
		if (starts) state.paused = false;
		if (state.paused ? sentAt.wall >= vouched : !(playing || starts) || !grant) return;
		// Without its queue, which cannot get there now, its song must not move.
		if (devices.find((device) => device.is_self)?.queue_rev !== ownQueue().rev) Object.assign(state, { track_id: null, position_ms: 0 });
		const said = await player.report(now, { label: self.label, kind: self.kind, state, ...(solo !== undefined && beside && { bounded: true }) });
		if (mine !== session || now !== visit) return;
		if (said !== 'unknown') {
			vouched = state.paused ? 0 : sentAt.wall + RIGHT_MS;
			returned = false;
		}
		if (said === 'stop') {
			if (playing && grant === player.selection.streamUrl) halt();
			// Whoever waits for this pause hears of it in the next report.
			kick();
			return said;
		}
		if (said === 'heard' && !state.paused) {
			renewed = { ...sentAt, beside };
			expire();
		}
		if (!request && Date.now() < vouched && (said === 'unknown' || !alone())) kick(REPORT_MS);
		return said;
	}

	/** The API answers again. Another start since then replaced this play, and then the API refuses. */
	async function goOn(): Promise<void> {
		const session = mine;
		if (!session) return;
		lapsed = undefined;
		moving = resuming = true;
		const moved = await handOff(session.id, undefined);
		// What the member asked for meanwhile has the turn now.
		if (wanted) return;
		if (moved === 'room') await startBeside(media.press);
		resuming = false;
		await delivered?.done;
		if (mine !== session || wanted) return;
		moving = false;
		if (playing) player.announceQueue('');
		kick(0);
	}

	/** A start here has ended. A pause and a tap that the browser asks for are no failure: then the member has the next word. */
	function settle(press: Press): void {
		if (!quiet(press) && (!player.selection.streamUrl || player.transportStatus === 'error')) {
			// A start that this device made in its own turn left the API's one unused. It may still come, and then this tries again.
			if (taken > 0) interrupt(taken);
			taken = 0;
			if (silenced) silenced.until = Date.now() + COMMAND_HOLD_MS;
		} else silenced = undefined;
	}

	async function sync(): Promise<void> {
		timer = undefined;
		const client = api, session = mine;
		if (!client || !session || !runnable()) return;
		if (wanted?.held && Date.now() - awake > COMMAND_HOLD_MS) drop('Nothing was started while this page was asleep.');
		awake = Date.now();
		if (request) { again = true; return; }
		const sent = request = new AbortController();
		owed = false;
		const sentAt = { wall: Date.now(), monotonic: performance.now() };
		let reply: DeviceSync | undefined, unanswered = false;
		// What it knows from the last reply. Until it knows of another page, nothing here stops it out of reach.
		const asked = watch, bounded = solo !== undefined && !!renewed?.beside;
		try {
			const own = queueToSend(), state = localState(), grant = player.selection.streamUrl;
			// A paused report releases the destination even if its reply is lost. Before resuming, put it
			// back under the handoff lock so an immediate disconnect cannot hide buffered playback.
			const releases = currentMove?.pending && currentMove.destination !== session.id && yielded?.grant !== grant;
			// Beside other devices the API then stops counting on this one, so it has to ask before it plays on.
			const beside = !alone() && yielded?.grant !== grant;
			if (state.paused && grant && (delivered?.seq === seen || beside || releases)) yielded = { grant, to: session.id, until: 0 };
			const answered = client.syncDevices({ device_id: session.id, label: self.label, kind: self.kind, state, queue_version: DEVICE_QUEUE_VERSION, accepted,
				...(heard !== undefined && { heard, ...(visit !== uncounted && { visit }) }), ...(bounded && { bounded }), ...(own && { queue: own }) }, sent.signal);
			resting = state.paused ? answered.catch(() => undefined) : undefined;
			const found = await answered;
			// A page that slept can find a reply on waking. After this long the API starts another device without it.
			if (Date.now() - sentAt.wall < RIGHT_MS) reply = found;
			else unanswered = true;
		} catch (error) {
			if (error instanceof ApiError && STOP_STATUSES.has(error.status)) stopped = true;
			else if (error instanceof ApiError && error.status === 429) throttled = true;
			else if (error instanceof ApiError && error.status === 400 && bounded) {
				meet(undefined);
				again = true;
			} else if (error instanceof ApiError && error.status === 400 && heard !== undefined) {
				// The API can know `heard` and not yet `visit`, so that one goes first.
				if (visit === uncounted) heard = undefined;
				else uncounted = visit;
				again = true;
			}
			else unanswered = !(error instanceof ApiError);
		}
		if (request !== sent) return;
		request = undefined;
		replied = Date.now();
		failures = reply ? 0 : failures + 1;
		if (reply) {
			vouched = 0;
			returned = false;
			receive(reply);
			// Only beside another device or an older page does the API ask for quick syncs.
			renewed = { ...sentAt, beside: reply.poll_hint_ms < RETRY_MS };
		} else {
			if (stopped) devices = [];
			if (!throttled) void report();
		}
		expire();
		if (asked && asked === watch) {
			if (reply) asked.check(reply.devices.find((device) => device.device_id === asked.id) ?? null);
			else asked.failed();
		// No other sync follows, so whoever began to wait during this one hears of it now.
		} else if (stopped) watch?.failed();
		const quick = again;
		again = false;
		if (reply) hint = Math.min(60_000, Math.max(1_000, reply.poll_hint_ms));
		// A sync that never reached the API (offline) tries again at the usual pace, so a player back online hears a pause
		// at once; an error the API answered with backs off.
		const pace = hidden() && !playing ? HIDDEN_MS : reply || unanswered ? hint : RETRY_MS;
		const now = Date.now();
		schedule(throttled ? (watch ? QUICK_MS : THROTTLED_MS) : answer ? 0
			: quick ? QUICK_MS : now < fastUntil || now < startBy ? (pending?.away ? AWAY_MS : QUICK_MS) : pace);
		throttled = answer = false;
	}

	function start(session: NonNullable<Player['device']>): () => void {
		api = makeApi(session);
		mine = session;
		stopped = false;
		lifetime = new AbortController();
		const client = api;
		const wake = () => { if (document.visibilityState === 'visible') kick(0); };
		const leave = () => {
			// This tells the API that the page is silent. If the browser brings it back, it has to ask before it sounds again.
			media.pauseCurrent(false);
			if (player.selection.streamUrl) yielded = { grant: player.selection.streamUrl, to: session.id, until: 0 };
			// What was picked here and still waits would otherwise start long after the browser brings the page back.
			if (picked || wanted?.held) {
				picked = undefined;
				moving = false;
				waits();
			}
			risked = false;
			listed = false;
			away = returned = true;
			// The browser can freeze a sync with the page, and until that one ended no other would be sent.
			request?.abort();
			request = undefined;
			void client.forgetDevice(session.id, visit++).catch(() => undefined);
		};
		const online = () => kick(0);
		const back = () => { away = false; kick(0); };
		document.addEventListener('visibilitychange', wake);
		window.addEventListener('pagehide', leave);
		window.addEventListener('pageshow', back);
		// Another device may have started while nothing could reach this one, and what it had buffered plays on.
		window.addEventListener('online', online);
		const unclaim = player.reclaimWith(reclaim, () => alone() && !unsure() && !away && !returned &&
			(!yielded || (yielded.to === session.id && !(currentMove?.pending && currentMove.destination !== session.id))));
		kick(0);
		return () => {
			const live = !away && !stopped && session.owner.isCurrent();
			unclaim();
			document.removeEventListener('visibilitychange', wake);
			window.removeEventListener('pagehide', leave);
			window.removeEventListener('pageshow', back);
			window.removeEventListener('online', online);
			clearTimeout(timer);
			clearTimeout(expiry);
			clearTimeout(aging);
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
			request?.abort();
			request = undefined;
			if (live) void client.forgetDevice(session.id, visit++).catch(() => undefined);
			again = answer = false;
			seen = heard = startBy = failures = 0;
			delivered = undefined;
			devices = [];
			resumableId = picked = wanted = solo = silenced = renewed = lapsed = interrupted = undefined;
			taken = vouched = doubted = dropped = refusing = silent = called = 0;
			holding = insisted = risked = waiting = listed = away = returned = resuming = false;
			older = undefined;
		};
	}

	$effect(() => {
		const session = player.device;
		if (session) return untrack(() => start(session));
	});

	$effect(() => {
		void [player.selection.track?.id, playing, sound.current.volume, queued.current];
		untrack(changed);
	});

	/** What plays here is another song, or was paused or resumed. */
	function changed(): void {
		if (picked?.queue && !picked.queue()) drop();
		if (picked?.selected) {
			// A navigation press can select another row. Removing the waiting row cancels the start.
			if (!queue.withEntry(picked.selected)) drop();
			else picked.selected = queue.entry();
		}
		if (playing) { resumableId = undefined; waiting = false; }
		// Another device's newer press stops this one as well, and replaces the pick on its own.
		else if (picked && !picked.shown && !interrupted && picked.pauses !== media.pauses) drop('Canceled.');
		kick();
	}

	async function apply(command: PendingCommand, allowed: number, press: Press, missing: string | undefined, displaced = false): Promise<void> {
		owed = true;
		// A start the API handed here from this device's own track: it resumes while this tab still holds the member's
		// playback, and otherwise plays that track again from where it stopped, now that nothing else sounds.
		if (command.kind === 'play' && command.handoff !== undefined) {
			if (missing) {
				if ((command.displaced || displaced) && missing === player.selection.streamUrl) await restart(allowed, press);
				else player.announceQueue('Could not start playback.', true);
			} else if (!quiet(press)) {
				// A transferred player can discover the takeover during this very resume.
				// The same command already waited on the holder, so only a definite miss can restart it.
				await media.playCurrent(() => command.displaced && command.handoff !== fallback ? restart(allowed) : undefined);
			}
		}
		else if (command.kind === 'play') await media.playCurrent();
		// A pause for a move that was asked for here is part of that move.
		else if (command.kind === 'pause') {
			if (!moving) claimPlay(false);
			media.pauseCurrent(false);
		}
		else if (command.kind === 'next') media.nextFromQueue();
		else if (command.kind === 'previous') media.previousFromTransport();
		else if (command.kind === 'volume') media.sound.setVolume(command.args.level / 100);
		// An empty queue: the sender stored none, so this device plays on from its own copy.
		else await playHere(command.args.track_id, command.args.position_ms, command.args.queue.length ? command.args.queue : undefined, allowed, press);
		kick();
	}

	/** Goes on with what is selected here, as a new play if another device has had its place since. */
	async function goOnHere(): Promise<void> {
		const allowed = starts, held = await player.holdsPlay();
		if (allowed !== starts) return;
		await (held === 'missing' ? restart(allowed) : playSelection());
	}

	/** A new play of the song that is selected here, from its place. */
	function restart(allowed: number, press?: Press): Promise<void> | undefined {
		const track = player.selection.track, audio = media.audio;
		// A new play that was refused leaves no audio here, only the place that it was to start from.
		const place = audio ? audio.ended ? 0 : Math.round(audio.currentTime * 1000) : handed && handed.id === track?.id ? handed.ms : 0;
		return track ? playHere(wireId(track), place, undefined, allowed, press) : undefined;
	}

	async function playHere(trackId: DeviceTrackId, positionMs: number, ids: readonly DeviceTrackId[] | undefined, allowed: number, press = media.press): Promise<void> {
		const session = mine, client = api;
		if (!session || !client) return;
		const here = () => mine === session && !queue.purging && allowed === starts;
		player.ensurePlaybackSession();
		player.stopPlayback();
		waiting = false;
		priorSelection = player.selection.track;
		let base: QueueState;
		let read: ReturnType<typeof queueReader> | undefined;
		const named = (track?: Track) => !!track && wireId(track) === trackId;
		const held = named(queue.snapshot.tracks[queue.snapshot.currentIndex]) ? queue.snapshot.currentIndex : queue.snapshot.tracks.findIndex(named);
		if (!ids && held >= 0) {
			base = selectTrack(queue.snapshot, held);
		} else {
			const at = ids?.findIndex((id) => queueEntry(id).wire === trackId) ?? -1;
			const order = at >= 0 ? ids!.slice(at) : [trackId, ...(ids ?? [])];
			read = queueReader(client, lifetime.signal, queue.snapshot.tracks);
			const rows = await read(order.slice(0, FIRST_READ));
			// A song picked here while these loaded is what plays, unless it was refused.
			const pickedHere = () => media.press.picks !== press.picks;
			for (let last; pickedHere() && last !== media.press;) await (last = media.press).done?.catch(() => undefined);
			if (!here() || (pickedHere() && player.selection.streamUrl)) return;
			// Only upcoming entries can be skipped. A failed selection needs an explicit new move.
			if (!rows[0]) return void player.announceQueue('Could not start playback.', true);
			const gap = rows.indexOf(undefined);
			const end = gap < 0 ? rows.length : gap;
			const tracks = rows.slice(0, end).filter((track): track is Track => !!track);
			const loading = order.slice(end).map((id, position): LoadingEntry => {
				const { edition, song } = queueEntry(id);
				return { position, wire: id, id: edition ?? (song.mbid as string) };
			});
			queue.adoptCatalogueTracks(tracks.map((track) => track.id));
			base = { tracks, currentIndex: 0 };
			if (loading.length) base.loading = loading;
			if (loading.length || tracks.some((track) => track.artistUnknown)) base.transfer = Symbol();
		}
		if (!player.replaceQueue(base)) return;
		const current = queue.snapshot.tracks[queue.snapshot.currentIndex];
		if (!current || !named(current)) return;
		priorSelection = null;
		if (!queue.sourceForQueuedPlay(current.id)) return;
		// Resuming our own selection keeps any outstanding reads for that same queue.
		if (read) filling = base.transfer && arrival(base.transfer);
		const pending = filling;
		if (read && pending) askArtists(pending);
		handed = { id: current.id, ms: positionMs };
		media.captureShareSeek(media.beginShareInput(), { trackId: current.id, seconds: positionMs / 1000, restore: true }, here);
		if (!quiet(press)) await media.playCurrent(() => undefined);
		if (mine !== session) return;
		// Autoplay policy: a browser can refuse play() that no tap started, so this player offers the tap.
		waiting = here() && !quiet(press) && !!player.selection.streamUrl && (media.audio?.paused ?? true);
		resumableId = undefined;
		if (read && pending) void fillQueue(pending, read);
	}

	/** Whether the queue here is still the one that this move brought, whatever the member has edited in it. */
	const owns = (pending: PendingQueue) => filling === pending && !stopped && !queue.purging && queue.snapshot.transfer === pending.owner;

	function arrival(owner: symbol): PendingQueue {
		const pending: PendingQueue = { owner, artists: new Map(), failed: new Set(), asking: new Set(), after: 0, delay: THROTTLED_MS, onSync: () => {
			if (!owns(pending)) return;
			pending.append?.();
			nameArtists(pending);
			askArtists(pending);
		} };
		return pending;
	}

	/**
	 * Looks up the artists that Library songs lack, a few at a time. Each answer counts at once, so a slow one holds up no other song.
	 * A song whose lookup fails plays on, and is skipped only while an artist is hidden.
	 */
	function askArtists(pending: PendingQueue): void {
		const client = api;
		while (client && owns(pending) && pending.asking.size < FIRST_READ && Date.now() >= pending.after) {
			const unknown = new Set(queue.snapshot.tracks.filter((track) => track.artistUnknown).map(recordingOf));
			const fresh = [...unknown].filter((id) => !pending.artists.has(id) && !pending.failed.has(id));
			const id = [...fresh, ...[...pending.failed].filter((id) => unknown.has(id))].find((id) => !pending.asking.has(id));
			if (!id) return;
			pending.asking.add(id);
			void askArtist(pending, client, id);
		}
	}

	async function askArtist(pending: PendingQueue, client: Api, id: RecordingId): Promise<void> {
		const [row] = await Promise.allSettled([readTrack(client, id, lifetime.signal)]);
		pending.asking.delete(id);
		pending.failed.delete(id);
		const waits = Date.now() < pending.after;
		if (row.status === 'rejected' && !(row.reason instanceof ApiError && row.reason.status < 500 && row.reason.status !== 429)) {
			pending.failed.add(id);
			// Lookups that fail together count as one outage.
			if (waits) return;
			pending.after = Date.now() + pending.delay;
			pending.delay = Math.min(RETRY_MS, pending.delay * 2);
			return;
		}
		const found = row.status === 'fulfilled' ? row.value && queuedTrack(row.value) : undefined;
		// A refusal, or an answer about another recording, says nothing about this one.
		pending.artists.set(id, row.status === 'rejected' || (found && found.recordingMbid !== id) ? undefined : found?.artistMbid ? found : null);
		if (!waits) pending.delay = THROTTLED_MS;
		nameArtists(pending);
		askArtists(pending);
	}

	/** Writes the artists found into the queue, between grants like `fillQueue`. */
	function nameArtists(pending: PendingQueue): void {
		if (!owns(pending) || starting || media.preparing || media.advancing) return;
		const { snapshot } = queue;
		const tracks = snapshot.tracks.map((track) => {
			const found = track.artistUnknown && pending.artists.get(recordingOf(track));
			return found ? mergeTrackIdentity(track, found) : found === null ? { ...track, artistUnknown: undefined } : track;
		});
		if (tracks.some((track, index) => track !== snapshot.tracks[index])) player.enrichQueue({ ...snapshot, tracks });
	}

	// Start and advance grants depend on the queue revision. Append between grants, even on a
	// paused source, but never let a late response write into a replacement move.
	async function fillQueue(pending: PendingQueue, read: ReturnType<typeof queueReader>, delay = THROTTLED_MS) {
		const left = () => owns(pending) ? queue.snapshot.loading : undefined;
		const entries = left();
		if (!entries) return;
		const ready = new Map<number, Track | null>();
		let reading = true;
		// A later batch can be slow. Publish the ready prefix on the normal syncs as well as
		// at the end of the read, leaving everything beyond the first gap in the reported order.
		// Play Next can take a song out of its place meanwhile, so each one is known by its position.
		const append = () => {
			const loading = left();
			if (!loading || starting || media.preparing || media.advancing) return;
			const gap = loading.findIndex(({ position }) => !ready.has(position));
			const end = gap < 0 ? loading.length : gap;
			if (end) {
				delay = THROTTLED_MS;
				const more = loading.slice(0, end).flatMap(({ position, identity }) => {
					const track = ready.get(position);
					return track ? [identity ? mergeTrackIdentity(track, identity) : track] : [];
				});
				const { snapshot } = queue;
				if (more.length) queue.adoptCatalogueTracks(more.map((track) => track.id));
				player.replaceQueue({
					...snapshot, tracks: [...snapshot.tracks, ...more], loading: end < loading.length ? loading.slice(end) : undefined,
					currentIndex: snapshot.tracks.length || !more.length ? snapshot.currentIndex : 0
				});
			}
			if (reading) return;
			if (!left()) {
				pending.append = undefined;
				return;
			}
			// Retry on a successful device sync. No extra polling while disconnected.
			const after = Date.now() + delay;
			pending.append = () => {
				if (Date.now() >= after) void fillQueue(pending, read, Math.min(RETRY_MS, delay * 2));
			};
		};
		pending.append = append;
		for (let at = 0; left() && at < entries.length; at += FIRST_READ) {
			const batch = entries.slice(at, at + FIRST_READ);
			const rows = await read(batch.map(({ wire }) => wire));
			rows.forEach((track, index) => { if (track !== undefined) ready.set(batch[index]!.position, track); });
			if (rows.includes(undefined)) break;
		}
		reading = false;
		append();
		askArtists(pending);
	}

	const alone = () => !others.length && older === undefined;

	/** As many other devices play as the member's plan allows. */
	const full = (beside = false) => others.filter(isPlaying).length + Number(beside) >= streams;

	/**
	 * Whether an answer can still come. One that played or loaded may sound without a network, so it counts until the API
	 * drops it. So does the one that was `sent` a start and has not said what became of it, or any if that is not known.
	 */
	const reachable = (device: MemberDevice, sent: string | true | undefined) =>
		device.state?.paused === false || sent === true || device.device_id === sent || device.seen_ago_ms < QUIET_MS;

	/** The API hands playback only to a page it lists with a track, so a page that just opened or came back reports one first. */
	const announceSelf = (id: string, within: number) => observe(id, () => listed || undefined, within, alone() ? 2 : Infinity);

	async function playSelection(): Promise<void> {
		const allowed = starts;
		await media.playCurrent(() => undefined, true);
		if (allowed !== starts) return;
		// Autoplay policy: the press can be too long ago by now, so this player offers the tap.
		waiting = !!player.selection.streamUrl && (media.audio?.paused ?? true);
	}

	/** Starts here without waiting for the API's word. A handoff to another device still stops it. */
	function startAlone(press: Press, play: () => Promise<void> | undefined = playSelection, first?: Promise<unknown>): Promise<void> {
		const allowed = starts, current = () => allowed === starts;
		starting++;
		// The API's grant is the last word that this device has until its first report. Beside another one it must not play on without the next.
		renewed = alone() ? undefined : { wall: Date.now(), monotonic: performance.now(), beside: true };
		return commands = commands.then(() => first).then(() => current() ? carryOut(press, current, play) : undefined).catch(() => undefined).finally(() => {
			starting--;
			if (allowed !== starts) media.pauseCurrent(false);
			else settle(press);
		});
	}

	/**
	 * For a start in its turn: tells afterwards whether the API refused it because the plan has room for fewer devices than when
	 * that turn was made. The next sync says how many.
	 */
	function outgrown(): () => Promise<boolean> {
		const session = mine, before = player.selection.streamUrl, on = playing, { pauses } = media;
		return async () => {
			const { streamUrl } = player.selection;
			if (madeFor === 1 || waiting || (streamUrl && (streamUrl !== before || (playing && !on)))) return false;
			if (streams >= madeFor) await observe(session!.id, () => true, UNHEARD_MS, 2);
			if (mine !== session || picked || starting || media.preparing || playing !== on || streams >= madeFor || (on && media.pauses !== pauses)) return false;
			madeFor = streams;
			return true;
		};
	}

	/** The API refused a start whose room is gone. It needs another turn, and until then whoever plays goes on. */
	function askAgain(play: () => Promise<void>, next?: Chosen): Promise<void> | undefined {
		player.announceQueue('');
		return take(play, next) ?? play();
	}

	/**
	 * A place is free. Nobody has to stop for this start, so the API needs no handoff on record. An older word that this device
	 * is silent must not arrive after the start, or the API would give its place away.
	 */
	async function startBeside(press: Press, play: () => Promise<void> = goOnHere, next?: Chosen): Promise<void> {
		const session = mine, before = player.selection.streamUrl, on = plays(), { pauses } = media;
		follow = undefined;
		taken = 0;
		risked = false;
		await startAlone(press, () => player.startBeside(play), Promise.race([resting, new Promise((done) => setTimeout(done, QUIET_MS))]));
		const { streamUrl, track } = player.selection;
		const over = () => mine !== session || quiet(press) || !!picked || !!wanted || media.preparing || (on ? media.pauses !== pauses : plays());
		if (over() || (streamUrl && streamUrl !== before)) return;
		// Another device was faster and has the last place now, or the plan has fewer, so this start needs a turn after all.
		if (await player.mayPlay((next ? songOf(next) : track)?.id) !== 'yes' || over()) return;
		await askAgain(play, next);
	}

	/** The song that a pick starts by now, or the one that is selected here. */
	const songOf = (next?: Chosen) => {
		const chosen = next?.();
		return next ? chosen && currentTrack(chosen) : player.selection.track;
	};

	/** The wait for another device can be long, so what was picked shows at once, unless a song plays here until the turn comes.
	 * The API also lists this page only with a track. */
	function selectPicked(turn: Picked): void {
		if (plays()) return;
		turn.shown = true;
		select(turn);
	}

	function select(turn: Picked): void {
		const next = turn.queue?.();
		if (!next) return;
		player.stopPlayback();
		if (player.replaceQueue(next)) {
			turn.play = playSelection;
			turn.selected = queue.entry();
		}
		turn.queue = undefined;
	}

	/** A pick that was paused before its turn came is only selected. */
	const startPicked = async (turn: Picked) => quiet(turn.press) ? select(turn) : turn.play();

	/** A pick, or the first Play on this page, starts in its turn while this device is silent. It waits only for devices that can
	 * still answer, or one gone for good would silence every pick. `unheard` goes on over the start route. Where this device
	 * plays, it asks only beside another one that may sound: the member's plan can have room for fewer by now. */
	function take(play = playSelection, next?: Chosen, unheard?: Asked): Promise<void> | undefined {
		if (!mine || stopped || starting) return;
		// This pick came after the member sent playback away from here. It takes its turn here, or that move would take it along.
		if (leaving && media.press.picks !== leaving.picks && plays()) halt();
		if (media.preparing || media.advancing) return;
		if (playing && !picked && (risked || !(others.some(isPlaying) || older !== undefined || unsure()))) return;
		waiting = false;
		// A press while one waits only changes what will play.
		if (picked) {
			Object.assign(picked, { selected: undefined, play, pauses: media.pauses, queue: next, since: Date.now(), anyway: false, press: media.press });
			waits(picked);
			if (picked.shown) selectPicked(picked);
			return Promise.resolve();
		}
		const turn: Picked = picked = { seq: 0, since: unheard?.since ?? Date.now(), anyway: unheard?.anyway, gone: unheard?.gone, play, pauses: media.pauses, queue: next, press: unheard?.press ?? media.press }, session = mine;
		moving = true;
		waits(turn);
		missingGrant = undefined;
		return (unheard ? arrangeUnheard(turn) : arrange(turn)).then(async (free) => {
			if (picked !== turn) return;
			picked = undefined;
			waits();
			if (free === 'room') await startBeside(turn.press, () => startPicked(turn), turn.queue);
			else if (free === true) {
				risked = !!turn.anyway;
				taken = currentMove?.destination === mine?.id ? seen : -1;
				await startAlone(turn.press, () => startPicked(turn));
			} else if (free === undefined) await delivered?.done;
			if (mine !== session || picked) return;
			moving = false;
			if (free === 'missing') {
				const back = reclaim('missing');
				if (back) return back;
			}
			if (free === false) player.announceQueue(active ? `Could not reach ${active.label}.` : 'Could not start playback.', true);
			else if (free === 'missing' || free === 'no') player.announceQueue('Could not start playback.', true);
			kick(0);
		});
	}

	/** Nobody who plays is asked to stop for a start that has to wait for another device anyway. False once nobody asks for it any more. */
	async function clear(asked: Asked, over: () => boolean): Promise<boolean> {
		// Without an answer this device does not know who plays. Then the request below finds out.
		const blocked = () => held(asked) && silent >= LAPSED_MS && failures < 2 && others.some(isPlaying);
		while (blocked()) {
			await observe(mine!.id, () => !blocked() || undefined, CONFIRM_MS, 2);
			if (over()) return false;
		}
		return true;
	}

	/**
	 * Asks for the turn. True when this device may start by itself, 'room' when it may beside the devices that play, and
	 * undefined when the API started it or a newer press went elsewhere.
	 */
	async function arrange(turn: Picked, again = false): Promise<boolean | 'room' | 'missing' | 'no' | undefined> {
		const client = api!, session = mine!;
		const over = () => client !== api || picked !== turn;
		// A page that believes it is alone may not have heard of another one yet. Two syncs in a row without an answer are enough.
		if (alone()) {
			const heardBack = await observe(session.id, () => true, UNHEARD_MS, 2);
			if (over()) return;
			if (!heardBack) return stopped || arrangeUnheard(turn);
			if (alone() && !seen && !held(turn)) return true;
		}
		// Nobody is asked to stop for a start that the API then refuses. What was selected here stays as well.
		let next: Chosen | undefined, song: string | undefined, may: 'yes' | 'room' | 'missing' | 'no';
		do {
			next = turn.queue;
			song = songOf(next)?.id;
			may = await player.mayPlay(song, !next);
			if (over()) return;
		} while (next !== turn.queue || song !== songOf(next)?.id);
		if (may !== 'yes') return may;
		selectPicked(turn);
		if (!listed) {
			const up = await announceSelf(session.id, UNHEARD_MS);
			if (over()) return;
			if (!up) return arrangeUnheard(turn);
		}
		if (!await clear(turn, over)) return;
		// The API delivers a handoff for 30 s and lists a device for 45 s after its last word, so one that said nothing is asked twice.
		let sent: string | true | undefined, previous = seen, holders: (string | undefined)[] = [], renew: number | undefined;
		for (let rounds = 2; rounds > 0;) {
			if (held(turn) && stopped) return false;
			if (renew === undefined) {
				previous = seen;
				holders = [currentMove?.destination, ...others.filter(isPlaying).map((device) => device.device_id)];
			}
			const began = Date.now(), last = renew ?? previous;
			if (currentMove?.pending && !currentMove.accepted && currentMove.destination !== session.id) sent = currentMove.destination;
			turn.seq = 0;
			let solos = waitsForSolo(turn), room = streams;
			for (let sure = true; ; sure = false) {
				solos = waitsForSolo(turn);
				room = streams;
				turn.sent = true;
				try {
					const seq = await client.requestHandoff(session.id, { from: session.id, local: true, ...(renew !== undefined && { after: renew }), ...(solos && { solo: 'wait' }) });
					if (turn.canceled) withdraw(seq);
					if (sure) turn.seq = seq;
					break;
				} catch (error) {
					if (over()) return;
					// The first request went out just now, or a newer press replaced it. The next sync tells.
					if (renew !== undefined && error instanceof ApiError && error.status === 409) break;
					// The API has dropped this page since its last sync, so it goes back on the list first.
					if (!again && error instanceof ApiError && error.status === 404) {
						listed = false;
						return arrange(turn, true);
					}
					if (error instanceof ApiError && error.status < 500) {
						if (!held(turn)) return true;
						break;
					}
					// Only the reply may be lost: the next sync shows whether the API has the request.
					const heardBack = await observe(session.id, () => true, UNHEARD_MS);
					if (over()) return;
					if (!heardBack) return arrangeUnheard(turn);
					if (seen > last || !sure) break;
				}
			}
			if (over()) return;
			// A move that this page has not seen came in between.
			if ((turn.seq || seen) > last + 1) sent = true;
			const asked = Date.now();
			const outcome = await observe(session.id, () => {
				if (delivered && delivered.seq > previous) return 'delivered' as const;
				if (seen > previous && (currentMove?.destination !== session.id || (turn.seq && seen > turn.seq))) return 'replaced' as const;
				// `heard` says that this start went out, so the reply that carried it was lost.
				if (seen > previous && currentMove?.heard === seen) return 'free' as const;
				if (solos !== waitsForSolo(turn) || streams < room) return 'changed' as const;
				if (held(turn)) return;
				if (!others.some((device) => reachable(device, sent)) && older === undefined && (alone() || Date.now() - asked >= QUIET_MS)) return 'free' as const;
				// The API still waits for a device that it no longer lists, when that one had the music. The next request leaves it out.
				if (holders.some((id) => id && id !== session.id && !others.some((device) => device.device_id === id))) return 'dropped' as const;
			}, held(turn) || rounds > 1 ? RENEW_MS - (asked - began) : CONFIRM_MS);
			if (over()) return;
			if (outcome === false) rounds -= held(turn) ? 0 : 1;
			else if (outcome !== 'dropped' && outcome !== 'changed') return outcome === 'free' ? true : undefined;
			renew = outcome === false || outcome === 'changed' ? turn.seq || (seen > previous ? seen : undefined) : undefined;
		}
		return false;
	}

	/**
	 * Device sync gives no answer, but starts go over another route, and there the API can ask the others to pause. If it
	 * cannot say, one that still played may go on for as long as it may sound without the API.
	 */
	async function arrangeUnheard(turn: Picked): Promise<boolean | 'room' | 'missing' | 'no' | undefined> {
		const client = api!, session = mine!, until = Date.now() + (others.some(isPlaying) || older !== undefined ? RIGHT_MS - UNHEARD_MS : 0);
		for (const asked = Date.now(); ;) {
			const { free, solo: other } = await player.stopOthers(songOf(turn.queue)?.id, visit);
			if (client !== api || picked !== turn) return;
			if (free !== 'unknown') returned = false;
			if (free === 'no') return 'no';
			if (free !== 'unknown') meet(other);
			if (picked !== turn) return;
			// Only another device's start explains why the play here is gone. Without one there is no new play of it.
			if (turn.gone && free !== 'wait' && !other) return 'no';
			turn.gone = false;
			const waits = held(turn);
			if (free === 'yes' && !waits) return true;
			const left = (free === 'wait' ? asked + RIGHT_MS : until) - Date.now();
			if (waits && late(turn)) return void drop(`Could not reach ${solo!.label}. Nothing was started.`);
			if (!waits && left <= 0) return true;
			selectPicked(turn);
			const heardBack = await observe(session.id, () => true, waits ? AWAY_MS : free === 'wait' ? THROTTLED_MS : left);
			if (client !== api || picked !== turn) return;
			if (heardBack) return arrange(turn);
		}
	}

	const send = (device: MemberDevice, command: DeviceCommand) => api?.sendDeviceCommand(device.device_id, command);

	/** Nobody is asked to stop for a start that the API then refuses. Only a play that this device still holds goes on, everything else needs a new one. */
	function mayStart(from: MemberDevice | undefined, resume: boolean) {
		if (!from?.state?.track_id) return player.mayPlay(player.selection.track?.id, resume);
		const { recording, edition } = parseWire(from.state.track_id);
		return player.mayPlay(edition ?? recording);
	}

	/**
	 * The API waits for fresh pause confirmations before starting the target, and a newer handoff supersedes this one. On
	 * refusal or timeout the source plays again if this move still owns it. 'room': this device can start beside the others.
	 */
	async function handOff(target: string, source: MemberDevice | undefined, displaced = false, again = false, accepted?: () => void):
		Promise<'room' | 'started' | 'observed' | 'delivered' | 'replaced' | 'unconfirmed' | 'unheard' | 'unanswered' | 'missing' | 'no' | false | undefined> {
		const client = api, session = mine;
		if (!client || !session) return undefined;
		// Nobody took this device's grant, so it can play on when device sync gives no answer. The start checks its lease again.
		const unheard = () => source || target !== session.id ? false : !displaced && yielded?.to === target ? 'unheard' : 'unanswered';
		// A page that believes it is alone checks every 15 s, so another one may have started since.
		if (!source && target === session.id && (!listed || alone())) {
			const up = await announceSelf(session.id, UNHEARD_MS);
			if (up !== true) return up === false ? unheard() : undefined;
		}
		const asked = target === session.id ? wanted : undefined;
		const over = () => client !== api || mine !== session || !!picked || (!!asked && wanted !== asked);
		const wasPlaying = source ? isPlaying(source) : target === session.id ? playing : plays();
		const since = Date.now(), { press } = media;
		const previous = seen, self = !source && target === session.id;
		if (self && others.some(isPlaying) && !full() && await player.mayPlay(player.selection.track?.id) === 'room') return over() ? undefined : 'room';
		// Its queue cannot be had any more, or the member no longer waits for it: then what is selected here plays.
		const lost = () => !!asked?.held && !held(asked);
		const goesOn = () => held(asked) && !stopped && failures < 2 && !over() && !late(asked!);
		let own = false;
		// Keep the previous move intact until its receiver answers. It may have started
		// and gone offline before reporting acceptance, or never received the start.
		if (self && !displaced && follow && !follow.confirmed && currentMove?.destination === follow.id && currentMove.pending && !currentMove.accepted) {
			const selection = player.selection.track;
			let answered: true | 'own' | 'replaced' | false | undefined;
			do answered = await observe(follow.id, () => {
				if (seen !== previous || selection !== player.selection.track) return 'replaced' as const;
				if (!currentMove?.pending || currentMove.accepted) return true;
				if (lost()) return 'own' as const;
			}); while (answered === false && goesOn());
			if (answered === false && held(asked) && failures) return unheard();
			if (answered !== true && answered !== 'own') return answered;
			own = answered === 'own';
		}
		const returning = self && !displaced && !playing && !own && follow?.confirmed ? follow.id : undefined;
		// Ask that receiver for its current pause, even after its row expires. If it missed a
		// background heartbeat, wait for a fresh report so the row cannot age out in transit.
		const peer = returning && others.find((device) => device.device_id === returning);
		if (returning && (!peer || !peer.state?.track_id || peer.seen_ago_ms + performance.now() - receivedAt >= HIDDEN_MS)) {
			const selection = player.selection.track;
			let ready: true | 'own' | 'replaced' | false | undefined;
			do ready = await observe(returning, (row) => {
				if (seen !== previous || selection !== player.selection.track) return 'replaced' as const;
				if (row?.state?.track_id && row.seen_ago_ms < Date.now() - since) return true;
				if (lost()) return 'own' as const;
			}); while (ready === false && goesOn());
			if (ready === false && held(asked) && failures) return unheard();
			if (ready !== true && ready !== 'own') return ready;
			own = ready === 'own';
		}
		const from = own ? session.id : returning ?? source?.device_id ?? session.id;
		if (self && asked && !await clear(asked, over)) return undefined;
		const hasStarted = (row: MemberDevice | null, seq: number) => {
			const state = row?.state;
			// It has sounded there. By now it can be paused, or further on in the queue.
			return currentMove?.accepted && currentMove.seq === seq && currentMove.destination === target && !!state?.track_id;
		};
		// The start went out, or lapsed, and the receiver has since reported silence: it can no longer play from this move.
		const failed = (seq: number) => currentMove?.seq === seq && !currentMove.pending && !currentMove.accepted;
		// Moving what plays adds no second device, whoever may sound out of reach. Only starting what is silent waits.
		const mode: Asked = asked ?? { seq: 0, since, press, anyway: risked || (source ? isPlaying(source) && source.device_id !== solo?.device_id : plays()) };
		let seq: number, began = Date.now(), solos = false, room = streams;
		try {
			const may = await mayStart(source ?? others.find((device) => device.device_id === from), self && !displaced && (!follow || own));
			if (over()) return undefined;
			if (may === 'missing' || may === 'no') return may;
			if (asked) asked.sent = true;
			began = Date.now();
			solos = waitsForSolo(mode);
			room = streams;
			seq = await client.requestHandoff(target, { from, local: own || (!source && !self),
				...(displaced ? { displaced: true } : self && follow && !own ? { follow: follow.id } : {}), ...(solos && { solo: 'wait' }) });
			accepted?.();
			if (asked) Object.assign(asked, { seq, displaced });
			if (asked?.canceled) withdraw(seq);
		} catch (error) {
			if (over()) return undefined;
			// A device that still loads its song can neither hand it over nor be known to have taken this one's play.
			const loaded = displaced ? taker : from !== target && ((row: MemberDevice | null) =>
				row && (seen === previous || currentMove?.destination === from) ? !!row.state?.track_id || undefined : false);
			if (!again && loaded && error instanceof ApiError && error.status === 404 && await observe(from, loaded, UNHEARD_MS))
				return over() ? undefined : handOff(target, source, displaced, true, accepted);
			// A missing response cannot tell us whether the server committed. The mailbox still can.
			if (error instanceof ApiError && error.status < 500) return false;
			if (target === session.id && delivered?.seq === seen && seen > previous) return 'delivered';
			const own = from === target && unheard();
			if (own && await observe(target, () => true, UNHEARD_MS) === false) return own;
			if (over()) return undefined;
			return observe(target, (row) => {
				if (seen <= previous) return;
				if (target === session.id && delivered?.seq === seen) return 'delivered' as const;
				if (hasStarted(row, seen)) return 'observed' as const;
				if (failed(seen)) return false;
			});
		}
		if (over()) return undefined;
		if (seen > seq) return 'replaced';
		if (!source && !self) {
			if (wasPlaying) interrupt(seq, press);
			media.pauseCurrent(false);
		}
		if (self && delivered?.seq === seq) return 'delivered';
		let outcome = await observe(target, (row) => {
			if (seen === seq && (streams < room || (asked && solos !== waitsForSolo(asked)))) return 'lapsing' as const;
			// The API gives up on a device that went quiet 45 s after its last word, and this request runs out before that.
			if ((source || held(asked)) && target === session.id && seen === seq && currentMove?.heard !== seq && Date.now() - began >= RENEW_MS
				&& (others.find((device) => device.device_id === from)?.seen_ago_ms ?? HIDDEN_MS) >= HIDDEN_MS) return 'lapsing' as const;
			if (seen > seq) return 'replaced' as const;
			if (target === session.id && delivered?.seq === seq) return 'delivered' as const;
			if (hasStarted(row, seq)) return 'started' as const;
			if (failed(seq)) return false;
		});
		while (outcome === 'lapsing') {
			began = Date.now();
			solos = waitsForSolo(mode);
			room = streams;
			// Refused if the start went out just now, or a newer press replaced it. The next sync tells.
			const next = await client.requestHandoff(target, { from: (seen === seq && currentMove?.source) || from, local: false, after: seq, ...(solos && { solo: 'wait' }) }).catch(() => undefined);
			if (next && asked) {
				asked.seq = next;
				if (asked.canceled) withdraw(next);
			}
			seq = next ?? seq;
			if (over()) return undefined;
			outcome = await observe(target, () => delivered?.seq === seq ? 'delivered' as const : seen > seq ? 'replaced' as const
				: streams < room ? 'lapsing' as const : asked && (solos !== waitsForSolo(asked) || (solo && Date.now() - began >= RENEW_MS)) ? 'lapsing' as const : undefined);
		}
		if (outcome === 'delivered' && source) {
			await delivered?.done;
			if (seen !== seq) return 'replaced';
			if (!playing && !waiting) resumableId = source.device_id;
		}
		if (outcome !== false || !wasPlaying) return outcome;
		// Acceptance only queues the fallback. Only its actual local start can announce playback.
		try {
			const back = await client.requestHandoff(from, { from, local: false, after: seq });
			if (over()) return undefined;
			if (from === session.id) fallback = back;
		} catch { /* The destination may already have taken it. */ }
		return 'unconfirmed';
	}

	/** A move that the member asks for here. It takes its turn once the API has it, so one that is refused leaves a waiting Play alone. */
	async function pressMove(target: string, source: MemberDevice | undefined) {
		const press = sendControl();
		try {
			const moved = await handOff(target, source, false, false, press.worked);
			// The reply was lost, but not the move.
			if (moved === 'observed' || moved === 'delivered') press.worked();
			return moved;
		} finally { press.finish(); }
	}

	/** Another device paused for a move that failed, so its Play stays on offer here. */
	function moveFailed(source: MemberDevice | undefined, notice: string): void {
		if (source) resumableId = source.device_id;
		player.announceQueue(notice, true);
	}

	/** This device made way for one that has not been heard since, as far as the last sync said. */
	const loadsElsewhere = () => !!yielded && Date.now() < yielded.until && active?.device_id !== yielded.to;

	/** That sync can be older than the other device's start, so Play asks for a new one before it gives way to a song that loads. */
	async function playOnceLoaded(session: typeof mine): Promise<void> {
		const press = pressed = { pauses: media.pauses };
		const heard = await observe(session!.id, () => true, UNHEARD_MS, 2);
		if (pressed !== press) return;
		pressed = undefined;
		if (heard && mine === session && media.pauses === press.pauses && !moving && !picked && !playing && !loadsElsewhere()) await media.playCurrent(undefined, undefined, false);
	}

	/**
	 * Play here with this device's own track: the API pauses whatever may be sounding, then hands this device its start.
	 * A missing play alone does not establish a takeover. Play waits for a move under way, and a pick replaces it.
	 */
	function reclaim(reason: 'start' | 'resume' | 'missing' | 'pick', play?: () => Promise<void>, next?: Chosen): Promise<void> | undefined {
		const holder = active, session = mine;
		if (!session) return;
		if (reason === 'pick') return take(play, next);
		if (moving) {
			// What waits is waiting already, so Play brings up what the member can do about it.
			if (pending) called++;
			return Promise.resolve();
		}
		if (reason === 'resume') {
			if (!yielded || yielded.grant !== player.selection.streamUrl) {
				if (risked || !unsure()) return;
			// A lost POST reply ends the picker wait early. Do not steal the move while the receiver loads.
			} else if (loadsElsewhere()) return playOnceLoaded(session);
		}
		if (reason !== 'missing' && (taken > 0 ? taken === seen : reason === 'start' && !holder && (!seen || (alone() && !follow)))) return take();
		const asked: Asked = { seq: 0, since: Date.now(), press: media.press, anyway: reason === 'resume' && risked };
		waits(asked);
		moving = resuming = true;
		return bringBack(reason === 'missing', asked).then(async (moved) => {
			if (wanted !== asked) return;
			const away = asked.held ? solo : undefined;
			waits();
			if (moved === undefined) return;
			// Device sync broke off while it waited. Nobody would hear of a start that goes out now.
			if (moved === false && asked.held && asked.seq) withdraw(asked.seq);
			const replaced = missingGrant;
			missingGrant = undefined;
			// Once its sign-off lands, the API would start another device beside a page that it does not know to be back.
			const said = moved === 'unheard' && returned ? await Promise.race([report(true), new Promise<void>((done) => setTimeout(done, UNHEARD_MS))]) : undefined;
			// The device that this start waited for has played, and can have replaced this one's play.
			const own = async () => quiet(asked.press) ? undefined : replaced ? restart(starts) : said === 'stop' || asked.held || moved === 'room' ? goOnHere() : playSelection();
			if (mine === session && (moved === 'unanswered' || said === 'stop' || (moved === 'unheard' && unsure() && !asked.anyway))) {
				moving = false;
				return take(own, undefined, asked);
			}
			if (moved === 'room' && mine === session) await startBeside(asked.press, own);
			else if (moved === 'unheard' && mine === session) {
				risked = !!asked.anyway;
				await startAlone(asked.press, own);
			}
			if (mine !== session) return;
			moving = false;
			if (moved === 'no') player.announceQueue('Could not start playback.', true);
			const who = away ?? holder;
			if (moved === false) player.announceQueue(who ? `Could not reach ${who.label}.` : 'Could not start playback.', true);
			kick(0);
		});
	}

	/** Whether another device can have taken this one's play. Undefined while the only one that can still loads its song. */
	const taker = () => !!solo || others.some(({ state }) => state?.track_id) || (others.some(({ state }) => state && !state.paused) ? undefined : false);

	/** Asks with the play this device holds, and once another one has replaced that, for a new one. */
	async function bringBack(missing: boolean, asked: Asked) {
		const target = mine!.id, moved = missing ? 'missing' : await handOff(target, undefined);
		if (moved !== 'missing') return moved;
		// This page may not have heard of the device that has its play now. Without device sync, the start route can name it.
		asked.gone = taker() === false && await observe(target, () => true, UNHEARD_MS, 2) === false;
		if (!asked.gone && !(taker() ?? await observe(target, taker, UNHEARD_MS))) return 'no';
		missingGrant = player.selection.streamUrl;
		return asked.gone ? 'unanswered' : handOff(target, undefined, true);
	}

	function pin(device: MemberDevice, patch: { paused?: boolean; volume?: number }): void {
		pinned = { ...(pinned?.id === device.device_id ? pinned : {}), ...patch, id: device.device_id, until: Date.now() + PIN_MS };
		devices = devices.map((row) => row.device_id === device.device_id && row.state ? { ...row, state: { ...row.state, ...patch } } : row);
	}

	/**
	 * What `accept` makes of `target`'s row on the syncs from now on. False after `within` or `most` syncs in a row without
	 * an answer, or once the API takes no more of them, and undefined if this player stops.
	 */
	function observe<T>(target: string, accept: (row: MemberDevice | null) => T | undefined, within = CONFIRM_MS, most = Infinity): Promise<T | false | undefined> {
		watch?.cancel();
		fastUntil = Date.now() + within;
		kick(0);
		return new Promise((resolve) => {
			const finish = (result: T | false | undefined) => {
				clearTimeout(limit);
				if (watch === me) watch = undefined;
				fastUntil = 0;
				resolve(result);
			};
			const limit = setTimeout(() => finish(false), within);
			const me = {
				id: target,
				failed: () => { if (stopped || failures >= most) finish(false); },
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
		changed,
		get available() { return !!player.device; },
		get label() { return self.label; },
		get kind() { return self.kind; },
		get playing() { return playing; },
		get others() { return others; },
		get remote() { return remote; },
		get activeId() { return playing ? mine?.id : active?.device_id; },
		get waiting() { return waiting; },
		get moving() { return moving; },
		/** What the member asked for waits for a device that played alone. Once it is `offered`, they can start here although that one may still sound. */
		get pending() { return pending; },
		/** Counts how often Play was pressed while that waits. */
		get called() { return called; },
		cancelPending(): void {
			claimPlay(false);
			drop(plays() ? 'Canceled.' : 'Canceled. Nothing plays here.');
		},
		/** Only a press on the offer comes here. It counts until that device is heard of again. */
		playAnyway(): void {
			if (!wanted || !pending?.offered) return;
			wanted.anyway = insisted = true;
			kick(0);
		},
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
			const row = known.has(recording) ? known.get(recording) : await readTrack(client, recording, lifetime.signal).catch(() => null);
			return row && row.mbid === recording && (!edition || row.track_id === edition) ? row : null;
		},

		async transferTo(device: MemberDevice): Promise<void> {
			if (moving || !mine || device.device_id === mine.id) return;
			const from = remote;
			if (device.device_id === from?.device_id) return;
			const current = queue.snapshot.tracks[queue.snapshot.currentIndex];
			const trackId = from ? from.state?.track_id : current && wireId(current);
			if (!trackId) return;
			// Only the start of something silent can add a second player to a device that may sound out of reach.
			if (unsure() && !risked && silent >= LAPSED_MS && !(from ? isPlaying(from) : plays())) {
				return player.announceQueue(`Could not reach ${solo!.label}. Nothing was started.`, true);
			}
			moving = true;
			const { press } = media;
			if (!from) leaving = press;
			const moved = await pressMove(device.device_id, from);
			leaving = undefined;
			if (moved === undefined) return;
			if (moved === 'no') player.announceQueue('Could not move playback.', true);
			const session = mine, owner = from?.device_id ?? session.id;
			const gaveBack = moved === 'replaced' && currentMove?.destination === owner && currentMove.source === owner;
			// The other device could not start it and gave it back.
			if (gaveBack) {
				if (!from) await observe(owner, () => delivered?.seq === seen || currentMove?.destination !== owner || undefined);
				await delivered?.done;
				if (mine !== session) return;
				player.announceQueue(playing ? 'Could not move playback. Playing here.' : 'Could not move playback.', true);
			}
			moving = false;
			if ((moved === 'started' || moved === 'observed') && !from) {
				follow = { id: device.device_id, seq: seen, confirmed: true };
				// Without our POST's sequence, keep the paused grant behind the handoff.
				if (moved === 'started') player.stopPlayback();
			}
			if (moved === false) moveFailed(from, 'Could not move playback.');
			// It took the move and has not been heard from since; it may be playing out of reach, so this one stays quiet.
			if (moved === 'unconfirmed') moveFailed(from, `Could not confirm playback on ${device.label}.`);
			// Play left the start to this move, which has ended without one.
			if (mine === session && !from && (gaveBack || !moved || moved === 'no') && media.press !== press && media.press.plays && !plays()) await media.playCurrent(undefined, undefined, false);
			kick(0);
		},

		async playHereFromRemote(): Promise<void> {
			const device = remote;
			if (moving || !mine || !device?.state?.track_id) return;
			moving = true;
			// Bringing over what plays adds no second device, unless that one is the one that may sound out of reach.
			const asked: Asked = { seq: 0, since: Date.now(), press: media.press, anyway: unsure() && isPlaying(device) && device.device_id !== solo?.device_id };
			waits(asked);
			const moved = await pressMove(mine.id, device);
			if (wanted !== asked) return;
			waits();
			if (moved === undefined) return;
			if (moved === false && asked.held && asked.seq) withdraw(asked.seq);
			if (moved === 'no') player.announceQueue('Could not start playback.', true);
			moving = false;
			if (moved === false || moved === 'unconfirmed') moveFailed(device, `Could not reach ${device.label}.`);
			kick(0);
		},

		async control(kind: 'play' | 'pause' | 'next' | 'previous'): Promise<void> {
			const device = remote, session = mine;
			if (moving || !session || !device?.state) return;
			const press = sendControl();
			try {
				await send(device, { kind });
				if (session !== mine) return;
				press.worked();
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
