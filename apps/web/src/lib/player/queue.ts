/**
 * Playback queue: pure, immutable state transitions so the panel, the
 * transport buttons and the MediaSession handlers all share one model.
 * Explicit navigation clamps at both ends (no wrap). Natural completion
 * uses its own policy so repeat never traps a deliberate Next.
 */

import { MAX_SERIALIZED_CHARS } from './localStateBounds.js';

export interface Track {
	id: string;
	title: string;
	/** Display title was synthesized from the id, not supplied as metadata. */
	titleIsFallback?: boolean;
	artist: string;
	album?: string;
	artistMbid?: string;
	/** The first credited artist alone, when `artist` names several: what Don't play this artist saves. */
	artistName?: string;
	/** The MusicBrainz recording, when `id` is a library track id instead. Hidden songs match on it. */
	recordingMbid?: string;
	streamUrl: string;
	/** Null/missing artwork goes through the shared artwork fallback. */
	artworkUrl?: string | null;
	durationMs?: number;
	/** Put here by radio rather than chosen: shown in the queue so the member can tell. */
	suggestion?: Suggestion;
}

export type Suggestion = 'smart-shuffle' | 'autoplay';

export interface QueueState {
	tracks: Track[];
	/** Index into `tracks`, or -1 when the queue is empty. */
	currentIndex: number;
}

/**
 * Three-track fixture for the demo player and the queue smoke tests.
 * Track 1 keeps the plain `/api/demo/audio` URL (player-seek.spec.ts
 * asserts it verbatim) and deliberately has no artwork, so the shared
 * placeholder fallback is what renders and reaches MediaSession.
 */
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

/** True for a track that next, previous and auto-advance pass over (a hidden song or blocked artist). */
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
	/** Playback intent before completion, not the native element's paused flag. */
	playing: boolean;
	validEnd: boolean;
	sleepComplete: boolean;
	/** Tracks natural completion passes over; a repeating queue wraps to its first unskipped track. */
	skip?: SkipTrack;
}

export interface NaturalEndResult {
	queue: QueueState;
	/** `play` starts from zero; `radio` delegates to the existing radio pass. */
	action: 'play' | 'stop' | 'radio' | 'ignore';
}

/** Natural completion may replay/wrap; explicit navigation remains clamped. */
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

/** Append a track (by id, duplicates ignored). Never steals the current track. */
export function addTrack(state: QueueState, track: Track): QueueState {
	if (state.tracks.some((t) => t.id === track.id)) return state;
	return {
		tracks: [...state.tracks, track],
		currentIndex: state.currentIndex < 0 ? 0 : state.currentIndex
	};
}

/**
 * Insert a known set of tracks before a stable queue id (null = end).
 * Existing slots keep their metadata; repeated ids move once, in input order.
 * The current identity survives, including when it is one of the moved rows.
 * A stale destination or a destination inside the moving set is a no-op.
 */
export function insertTracks(
	state: QueueState,
	incoming: readonly Track[],
	beforeId: string | null = null
): QueueState {
	const existing = new Map(state.tracks.map((track) => [track.id, track]));
	if (beforeId !== null && !existing.has(beforeId)) return state;
	const moving = new Map<string, Track>();
	for (const track of incoming) {
		if (!track.id || moving.has(track.id)) continue;
		moving.set(track.id, existing.get(track.id) ?? track);
	}
	if (moving.size === 0 || (beforeId !== null && moving.has(beforeId))) return state;
	const remaining = state.tracks.filter((track) => !moving.has(track.id));
	const at = beforeId === null ? remaining.length : remaining.findIndex((track) => track.id === beforeId);
	const tracks = [...remaining.slice(0, at), ...moving.values(), ...remaining.slice(at)];
	if (tracks.length === state.tracks.length && tracks.every((track, index) => track === state.tracks[index])) {
		return state;
	}
	const currentId = currentTrack(state)?.id;
	return {
		tracks,
		currentIndex: currentId === undefined ? 0 : tracks.findIndex((track) => track.id === currentId)
	};
}

/** Place known tracks immediately after the current one, never moving current. */
export function insertTracksNext(state: QueueState, incoming: readonly Track[]): QueueState {
	const currentId = currentTrack(state)?.id;
	const tracks = incoming.filter((track) => track.id !== currentId);
	const moving = new Set(tracks.map((track) => track.id));
	const next = state.tracks.slice(state.currentIndex + 1).find((track) => !moving.has(track.id));
	return insertTracks(state, tracks, next?.id ?? null);
}

export function clearQueue(state: QueueState): QueueState {
	if (state.tracks.length === 0) return state;
	return { tracks: [], currentIndex: -1 };
}

/**
 * Move the track at `from` to `to`. The current *track* (not the slot)
 * stays current, so reordering never restarts or skips playback.
 */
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
	const currentId = currentTrack(state)?.id ?? null;
	const tracks = [...state.tracks];
	const [moved] = tracks.splice(from, 1);
	tracks.splice(to, 0, moved!);
	return {
		tracks,
		currentIndex: currentId === null ? state.currentIndex : tracks.findIndex((t) => t.id === currentId)
	};
}

/** Jump to either end without changing the current track or allocating on a no-op. */
export function moveToTop(state: QueueState, index: number): QueueState {
	return moveTrack(state, index, 0);
}

export function moveToBottom(state: QueueState, index: number): QueueState {
	return moveTrack(state, index, state.tracks.length - 1);
}

/** One-shot Fisher–Yates over the upcoming suffix; prefix/current stay fixed. */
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

/**
 * Remove the track at `index`. The current *track* (not the slot) stays
 * current: removing ahead of it shifts the index down, removing it advances
 * playback to the following track (or the new last track when the tail
 * played), and removing the only track empties the queue.
 */
export function removeTrack(state: QueueState, index: number): QueueState {
	const len = state.tracks.length;
	if (!Number.isInteger(index) || index < 0 || index >= len) return state;
	const tracks = [...state.tracks];
	tracks.splice(index, 1);
	if (tracks.length === 0) return { tracks, currentIndex: -1 };
	let currentIndex = state.currentIndex;
	if (index < currentIndex) currentIndex -= 1;
	else if (index === currentIndex) currentIndex = Math.min(currentIndex, tracks.length - 1);
	return { tracks, currentIndex };
}

/**
 * Move the track at `index` to play immediately after the current track,
 * reusing `moveTrack` so the current track identity is preserved and the
 * track is never duplicated. A no-op on the current track itself.
 */
export function playNext(state: QueueState, index: number): QueueState {
	const len = state.tracks.length;
	if (!Number.isInteger(index) || index < 0 || index >= len) return state;
	if (state.currentIndex < 0 || index === state.currentIndex) return state;
	const to = index < state.currentIndex ? state.currentIndex : state.currentIndex + 1;
	return moveTrack(state, index, to);
}

/**
 * Drop every track before the current one, keeping the current track and
 * everything after it in arranged order. The current *track* (not the
 * slot) stays current, so the index rewinds to 0. Queue-only edit: never
 * touches transport, position or providers. A no-op (same state) without
 * a valid in-range integer selection or when nothing precedes current.
 */
export function keepCurrentAndUpcoming(state: QueueState): QueueState {
	if (
		!Number.isInteger(state.currentIndex) ||
		state.currentIndex <= 0 ||
		state.currentIndex >= state.tracks.length
	) {
		return state;
	}
	return { tracks: state.tracks.slice(state.currentIndex), currentIndex: 0 };
}

/**
 * Drop every track after the current one, keeping the prefix and the
 * current track in arranged order. The current track keeps its slot, so
 * the index is unchanged. Queue-only edit: never touches transport,
 * position or providers. A no-op (same state) without a valid in-range
 * integer selection or when nothing follows current.
 */
export function clearUpcoming(state: QueueState): QueueState {
	if (
		!Number.isInteger(state.currentIndex) ||
		state.currentIndex < 0 ||
		state.currentIndex >= state.tracks.length - 1
	) {
		return state;
	}
	return {
		tracks: state.tracks.slice(0, state.currentIndex + 1),
		currentIndex: state.currentIndex
	};
}

/** Keep display metadata on one line, including title/id fallbacks. */
function exportField(value: string | null | undefined): string {
	return (value ?? '').replace(/[\p{Cc}\p{Zl}\p{Zp}]+/gu, ' ').trim();
}

function exportLabel(track: Track): string {
	const title = exportField(track.title) || exportField(track.id);
	const artist = exportField(track.artist);
	return artist ? `${title} — ${artist}` : title;
}

/** Read-only export of the whole arranged queue, independent of selection. */
export function formatQueueText(state: QueueState): string {
	return state.tracks.map((track, index) => `${index + 1}. ${exportLabel(track)}`).join('\n');
}

/** Preserve identifier-shaped catalogue ids exactly; never turn an id into a URL or directive. */
function exportTrackId(id: string): string {
	if (!/^[\p{L}\p{N}_-]+$/u.test(id)) throw new Error('Cannot export an unsafe track id.');
	return id;
}

/** Offline list of stable ids, deliberately not a playlist of stream URLs. */
export function formatQueueM3U(state: QueueState): string {
	return [
		'#EXTM3U',
		...state.tracks.flatMap((track) => [`#EXTINF:-1,${exportLabel(track)}`, exportTrackId(track.id)])
	].join('\n');
}

/** In-session persistence (sessionStorage): order + current track id only. */
export function serializeQueue(state: QueueState): string {
	return JSON.stringify({
		orderIds: state.tracks.map((t) => t.id),
		currentId: currentTrack(state)?.id ?? null
	});
}

/**
 * Rebuild a queue from `serializeQueue` output against the known track
 * catalogue. Anything unrecognizable falls back to the full catalogue
 * queue, except an explicitly cleared queue (empty `orderIds`), which
 * stays cleared. Repeated ids are unrecognizable too: the panel keys on
 * `track.id` and `moveTrack` locates the current track by id, so a
 * duplicate would break both.
 */
export function restoreQueue(raw: string | null, catalogue: readonly Track[]): QueueState {
	return (raw === null ? null : decodeQueue(raw, catalogue, { allowInvalidCurrentId: true })) ?? createQueue(catalogue);
}

/** Decode an arrangement without defaulting to the caller's whole catalogue. */
export function decodeQueue(
	raw: string, catalogue: readonly Track[], { allowInvalidCurrentId = false } = {}
): QueueState | null {
	if (raw.length > MAX_SERIALIZED_CHARS) return null;
	try {
		const parsed = JSON.parse(raw) as { orderIds?: unknown; currentId?: unknown };
		if (!Array.isArray(parsed.orderIds) || parsed.orderIds.length > catalogue.length ||
			!parsed.orderIds.every((id) => typeof id === 'string') ||
			(!allowInvalidCurrentId && parsed.currentId != null && typeof parsed.currentId !== 'string')) {
			return null;
		}
		if (parsed.orderIds.length === 0) return { tracks: [], currentIndex: -1 };
		if (new Set(parsed.orderIds).size !== parsed.orderIds.length) return null;
		const byId = new Map(catalogue.map((t) => [t.id, t]));
		const tracks = parsed.orderIds.map((id) => byId.get(id as string));
		if (tracks.some((t) => t === undefined)) return null;
		const list = tracks as Track[];
		const currentIndex =
			typeof parsed.currentId === 'string' ? list.findIndex((t) => t.id === parsed.currentId) : -1;
		return { tracks: list, currentIndex: currentIndex >= 0 ? currentIndex : 0 };
	} catch {
		return null;
	}
}
