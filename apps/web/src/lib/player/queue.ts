import type { DeviceQueueId, PlayId, RecordingId } from '../catalogue/ids.js';
import { MAX_SERIALIZED_CHARS } from './localStateBounds.js';

export interface Track {
	id: PlayId;
	title: string;
	titleIsFallback?: boolean;
	artist: string;
	album?: string;
	artistMbid?: string;
	creditStatus?: 'unverified' | 'denied';
	artistName?: string;
	recordingMbid?: RecordingId;
	streamUrl: string;
	artworkUrl?: string | null;
	durationMs?: number;
	suggestion?: Suggestion;
}

/** A Library song, or a queue saved by an older version, has only `id`, which can be either. */
export const recordingOf = (track: Track): RecordingId => track.recordingMbid ?? (track.id as string);

export type Suggestion = 'smart-shuffle' | 'autoplay';

interface QueueTail {
	entries: readonly { position: number; wire: DeviceQueueId; id: PlayId; identity?: Track }[];
}

export interface QueueState {
	/** Outstanding entries and missing credits belong to this move, including through edits. */
	transfer?: symbol;
	tail?: QueueTail;
	tracks: Track[];
	currentIndex: number;
}

export const DEMO_TRACKS: Track[] = [
	{
		id: 'demo-track',
		title: 'Demo track',
		artist: 'Fixture Band',
		streamUrl: '/api/demo/audio',
		artworkUrl: null
	},
	{
		id: 'second-signal',
		title: 'Second Signal',
		artist: 'Fixture Band',
		streamUrl: '/api/demo/audio?track=second-signal',
		artworkUrl: '/api/demo/artwork'
	},
	{
		id: 'third-light',
		title: 'Third Light',
		artist: 'Session Players',
		streamUrl: '/api/demo/audio?track=third-light',
		artworkUrl: '/api/demo/artwork'
	}
];

export function createQueue(tracks: readonly Track[]): QueueState {
	return { tracks: [...tracks], currentIndex: tracks.length > 0 ? 0 : -1 };
}

export function currentTrack(state: QueueState): Track | null {
	return state.tracks[state.currentIndex] ?? null;
}

export type SkipTrack = (track: Track) => boolean;
const skipNone: SkipTrack = () => false;

export function nextTrack(state: QueueState, skip: SkipTrack = skipNone): QueueState {
	if (state.currentIndex < 0) return state;
	const index = state.tracks.findIndex((track, i) => i > state.currentIndex && !skip(track));
	return index < 0 ? state : { ...state, currentIndex: index };
}

export type RepeatMode = 'off' | 'one' | 'queue';

export interface NaturalEndContext {
	repeat: RepeatMode;
	radioActive: boolean;
	continueRadio: boolean;
	playing: boolean;
	validEnd: boolean;
	sleepComplete: boolean;
	skip?: SkipTrack;
}

export interface NaturalEndResult {
	queue: QueueState;
	action: 'play' | 'stop' | 'radio' | 'ignore';
}

export function naturalEndPolicy(state: QueueState, context: NaturalEndContext): NaturalEndResult {
	if (!context.validEnd || !context.playing || !currentTrack(state)) {
		return { queue: state, action: 'ignore' };
	}
	if (context.sleepComplete) return { queue: state, action: 'stop' };
	if (context.radioActive) return { queue: state, action: 'radio' };
	if (context.repeat === 'one') return { queue: state, action: 'play' };
	const skip = context.skip ?? skipNone;
	const advanced = nextTrack(state, skip);
	if (advanced !== state) return { queue: advanced, action: 'play' };
	if (context.repeat === 'queue') {
		const first = state.tracks.findIndex((track) => !skip(track));
		if (first >= 0) return { queue: selectTrack(state, first), action: 'play' };
	}
	return { queue: state, action: context.continueRadio ? 'radio' : 'stop' };
}

export function previousTrack(state: QueueState, skip: SkipTrack = skipNone): QueueState {
	for (let index = state.currentIndex - 1; index >= 0; index -= 1) {
		if (!skip(state.tracks[index]!)) return { ...state, currentIndex: index };
	}
	return state;
}

export function selectTrack(state: QueueState, index: number): QueueState {
	if (!Number.isInteger(index) || index < 0 || index >= state.tracks.length) return state;
	return { ...state, currentIndex: index };
}

export function addTrack(state: QueueState, track: Track): QueueState {
	if (state.tracks.some((t) => t.id === track.id)) return state;
	return {
		...state,
		tracks: [...state.tracks, track],
		currentIndex: state.currentIndex < 0 ? 0 : state.currentIndex
	};
}

/** `queued`, plus the recording and artist it lacks, so a hidden song that is queued again is still skipped. A recording equal to `id` may only be a play id. */
export function withIdentity(queued: Track, again: Track): Track {
	const recording = recordingOf(queued) === (queued.id as string) && recordingOf(again) !== recordingOf(queued);
	const artist = !queued.artistMbid && again.artistMbid;
	if (!recording && !artist) return queued;
	const artistName = queued.artistName ?? again.artistName;
	const enriched = {
		...queued,
		...(recording && { recordingMbid: recordingOf(again) }),
		...(artist && { artistMbid: artist, ...(artistName && { artistName }) })
	};
	if (artist) delete enriched.creditStatus;
	return enriched;
}

export function insertTracks(
	state: QueueState,
	incoming: readonly Track[],
	beforeId: string | null = null
): QueueState {
	const existing = new Map(state.tracks.map((track) => [track.id, track]));
	if (beforeId !== null && !existing.has(beforeId)) return state;
	// A repeat in `incoming` stays: a playlist can hold one song in several places.
	const moving = incoming.filter((track) => track.id).map((track) => {
		const queued = existing.get(track.id);
		return queued ? withIdentity(queued, track) : track;
	});
	const ids = new Set(moving.map((track) => track.id));
	if (moving.length === 0 || (beforeId !== null && ids.has(beforeId))) return state;
	// Positions, not ids, say which entry is which: the queue can hold one song twice.
	const kept = state.tracks.flatMap((track, index) => (ids.has(track.id) ? [] : [{ track, index }]));
	const upcoming = kept.findIndex(({ track, index }) => track.id === beforeId && index > state.currentIndex);
	const at = beforeId === null ? kept.length
		: upcoming >= 0 ? upcoming : kept.findIndex(({ track }) => track.id === beforeId);
	const tracks = [...kept.slice(0, at), ...moving.map((track) => ({ track })), ...kept.slice(at)].map(({ track }) => track);
	if (tracks.length === state.tracks.length && tracks.every((track, index) => track === state.tracks[index])) {
		return state;
	}
	const current = currentTrack(state);
	const stays = kept.findIndex(({ index }) => index === state.currentIndex);
	const currentIndex = !current ? 0 : stays < 0 ? at + moving.findIndex((track) => track.id === current.id)
		: stays < at ? stays : stays + moving.length;
	return { ...state, tracks, currentIndex };
}

export function insertTracksNext(state: QueueState, incoming: readonly Track[]): QueueState {
	const currentId = currentTrack(state)?.id;
	const moving: Track[] = [];
	const requests = new Map<PlayId, { identity: Track; slots: number[] }>();
	for (const track of incoming) {
		if (!track.id) continue;
		const request = requests.get(track.id) ?? { identity: track, slots: [] };
		requests.set(track.id, request);
		if (track.id !== currentId) {
			request.slots.push(moving.length);
			moving.push(track);
		}
	}
	if (!requests.size) return state;

	// Match one occurrence per request, in queue order. Later repeats keep their places.
	const tracks: Track[] = [];
	let currentIndex = -1;
	state.tracks.forEach((track, index) => {
		if (index === state.currentIndex) {
			currentIndex = tracks.length;
			tracks.push(track);
			return;
		}
		const request = requests.get(track.id);
		const slot = request?.slots.shift();
		if (slot !== undefined) moving[slot] = withIdentity(track, moving[slot]!);
		else tracks.push(request ? withIdentity(track, request.identity) : track);
	});
	tracks.splice(currentIndex + 1, 0, ...moving);
	let tail = state.tail;
	if (tail?.entries.some(({ id }) => requests.has(id))) {
		const entries = tail.entries.flatMap((entry) => {
			const request = requests.get(entry.id);
			if (!request) return [entry];
			if (request.slots.shift() !== undefined) return [];
			const identity = entry.identity ? withIdentity(entry.identity, request.identity) : request.identity;
			return [{ ...entry, identity }];
		});
		tail = entries.length ? { ...tail, entries } : undefined;
	}
	if (tail === state.tail && tracks.length === state.tracks.length && tracks.every((track, i) => track === state.tracks[i])) return state;
	return { ...state, tracks, currentIndex: Math.max(0, currentIndex), tail };
}

export function clearQueue(state: QueueState): QueueState {
	if (state.tracks.length === 0) return state;
	return { tracks: [], currentIndex: -1 };
}

export function moveTrack(state: QueueState, from: number, to: number): QueueState {
	const len = state.tracks.length;
	if (
		!Number.isInteger(from) ||
		!Number.isInteger(to) ||
		from < 0 ||
		to < 0 ||
		from >= len ||
		to >= len ||
		from === to
	) {
		return state;
	}
	const tracks = [...state.tracks];
	const [moved] = tracks.splice(from, 1);
	tracks.splice(to, 0, moved!);
	// By position, not id: a queue may hold the same edition twice.
	const current = state.currentIndex;
	const currentIndex = current < 0 ? current : from === current ? to
		: from < current && to >= current ? current - 1 : from > current && to <= current ? current + 1 : current;
	return { ...state, tracks, currentIndex };
}

export function moveToTop(state: QueueState, index: number): QueueState {
	return moveTrack(state, index, 0);
}

export function moveToBottom(state: QueueState, index: number): QueueState {
	return moveTrack(state, index, state.tracks.length - 1);
}

export function shuffleUpcoming(state: QueueState, random: () => number = Math.random): QueueState {
	const start = state.currentIndex + 1;
	if (state.currentIndex < 0 || state.tracks.length - start < 2) return state;
	const tracks = [...state.tracks];
	for (let i = tracks.length - 1; i > start; i -= 1) {
		const sample = random();
		if (!Number.isFinite(sample) || sample < 0 || sample >= 1) return state;
		const j = start + Math.floor(sample * (i - start + 1));
		[tracks[i], tracks[j]] = [tracks[j]!, tracks[i]!];
	}
	return { ...state, tracks };
}

export function removeTrack(state: QueueState, index: number): QueueState {
	const len = state.tracks.length;
	if (!Number.isInteger(index) || index < 0 || index >= len) return state;
	const tracks = [...state.tracks];
	tracks.splice(index, 1);
	if (tracks.length === 0) return { tracks, currentIndex: -1 };
	let currentIndex = state.currentIndex;
	if (index < currentIndex) currentIndex -= 1;
	else if (index === currentIndex) currentIndex = Math.min(currentIndex, tracks.length - 1);
	return { ...state, tracks, currentIndex };
}

export function playNext(state: QueueState, index: number): QueueState {
	const len = state.tracks.length;
	if (!Number.isInteger(index) || index < 0 || index >= len) return state;
	if (state.currentIndex < 0 || index === state.currentIndex) return state;
	const to = index < state.currentIndex ? state.currentIndex : state.currentIndex + 1;
	return moveTrack(state, index, to);
}

export function keepCurrentAndUpcoming(state: QueueState): QueueState {
	if (
		!Number.isInteger(state.currentIndex) ||
		state.currentIndex <= 0 ||
		state.currentIndex >= state.tracks.length
	) {
		return state;
	}
	return { ...state, tracks: state.tracks.slice(state.currentIndex), currentIndex: 0 };
}

export function clearUpcoming(state: QueueState): QueueState {
	if (
		!Number.isInteger(state.currentIndex) ||
		state.currentIndex < 0 ||
		(state.currentIndex >= state.tracks.length - 1 && !state.tail)
	) {
		return state;
	}
	return {
		...state,
		tail: undefined,
		tracks: state.tracks.slice(0, state.currentIndex + 1),
		currentIndex: state.currentIndex
	};
}

function exportField(value: string | null | undefined): string {
	return (value ?? '').replace(/[\p{Cc}\p{Zl}\p{Zp}]+/gu, ' ').trim();
}

function exportLabel(track: Track): string {
	const title = exportField(track.title) || exportField(track.id);
	const artist = exportField(track.artist);
	return artist ? `${title} — ${artist}` : title;
}

export function formatQueueText(state: QueueState): string {
	return state.tracks.map((track, index) => `${index + 1}. ${exportLabel(track)}`).join('\n');
}

function exportTrackId(id: string): string {
	if (!/^[\p{L}\p{N}_-]+$/u.test(id)) throw new Error('Cannot export an unsafe track id.');
	return id;
}

export function formatQueueM3U(state: QueueState): string {
	return [
		'#EXTM3U',
		...state.tracks.flatMap((track) => [`#EXTINF:-1,${exportLabel(track)}`, exportTrackId(track.id)])
	].join('\n');
}

export function serializeQueue(state: QueueState): string {
	const orderIds = state.tracks.map((t) => t.id);
	const currentId = currentTrack(state)?.id ?? null;
	// Only a song the order holds twice needs its position to say which copy is current.
	const repeated = orderIds.filter((id) => id === currentId).length > 1;
	return JSON.stringify(repeated ? { orderIds, currentId, currentIndex: state.currentIndex } : { orderIds, currentId });
}

export function restoreQueue(raw: string | null, catalogue: readonly Track[]): QueueState {
	return (raw === null ? null : decodeQueue(raw, catalogue, { allowInvalidCurrentId: true })) ?? createQueue(catalogue);
}

export function decodeQueue(
	raw: string, catalogue: readonly Track[], { allowInvalidCurrentId = false } = {}
): QueueState | null {
	if (raw.length > MAX_SERIALIZED_CHARS) return null;
	try {
		const parsed = JSON.parse(raw) as { orderIds?: unknown; currentId?: unknown; currentIndex?: unknown };
		if (!Array.isArray(parsed.orderIds) || !parsed.orderIds.every((id) => typeof id === 'string') ||
			(!allowInvalidCurrentId && parsed.currentId != null && typeof parsed.currentId !== 'string')) {
			return null;
		}
		if (parsed.orderIds.length === 0) return { tracks: [], currentIndex: -1 };
		const byId = new Map(catalogue.map((t) => [t.id, t]));
		const tracks = parsed.orderIds.map((id) => byId.get(id as string));
		if (tracks.some((t) => t === undefined)) return null;
		const list = tracks as Track[];
		const at = parsed.currentIndex;
		const currentIndex = typeof at === 'number' && list[at]?.id === parsed.currentId ? at
			: typeof parsed.currentId === 'string' ? list.findIndex((t) => t.id === parsed.currentId) : -1;
		return { tracks: list, currentIndex: currentIndex >= 0 ? currentIndex : 0 };
	} catch {
		return null;
	}
}
