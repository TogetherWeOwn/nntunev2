import type { PlayId, RecordingId } from '../catalogue/ids.js';
import { MAX_SERIALIZED_CHARS } from './localStateBounds.js';

export interface Track {
	id: PlayId;
	title: string;
	titleIsFallback?: boolean;
	artist: string;
	album?: string;
	artistMbid?: string;
	artistName?: string;
	recordingMbid?: RecordingId;
	streamUrl: string;
	artworkUrl?: string | null;
	durationMs?: number;
	suggestion?: Suggestion;
}

/** A Library song, or a queue saved by an older version, has only `id`, which can be either. */
export const recordingOf = (track: Track): RecordingId =>
	track.recordingMbid?.trim() ? track.recordingMbid : (track.id as string);

export type Suggestion = 'smart-shuffle' | 'autoplay';

export interface QueueState {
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

export function mergeTrackIdentity(queued: Track, incoming: Track): Track {
	const existingRecording = recordingOf(queued);
	const incomingRecording = recordingOf(incoming);
	const recording = existingRecording === (queued.id as string) && incomingRecording !== existingRecording;
	const artist = !queued.artistMbid?.trim() && incoming.artistMbid?.trim() ? incoming.artistMbid : undefined;
	if (!recording && !artist) return queued;
	const artistName = queued.artistName?.trim()
		? queued.artistName
		: incoming.artistName?.trim() || (!queued.artist.trim() ? incoming.artist.trim() : '');
	return {
		...queued,
		...(recording && { recordingMbid: incomingRecording }),
		...(artist && { artistMbid: artist, ...(artistName && { artistName }) })
	};
}

export function appendTracks(state: QueueState, incoming: readonly Track[]): QueueState {
	const tracks = [...state.tracks];
	const indicesById = new Map<PlayId, number[]>();
	for (const [index, track] of tracks.entries()) {
		const slots = indicesById.get(track.id);
		if (slots) slots.push(index);
		else indicesById.set(track.id, [index]);
	}
	let changed = false;
	for (const track of incoming) {
		if (!track.id) continue;
		const slots = indicesById.get(track.id);
		if (slots) {
			for (const slot of slots) {
				const merged = mergeTrackIdentity(tracks[slot]!, track);
				if (merged !== tracks[slot]) {
					tracks[slot] = merged;
					changed = true;
				}
			}
			continue;
		}
		indicesById.set(track.id, [tracks.length]);
		tracks.push(track);
		changed = true;
	}
	if (!changed) return state;
	return {
		tracks,
		currentIndex: state.currentIndex < 0 ? 0 : state.currentIndex
	};
}

export function addTrack(state: QueueState, track: Track): QueueState {
	return appendTracks(state, [track]);
}

export function insertTracks(
	state: QueueState,
	incoming: readonly Track[],
	beforeId: string | null = null
): QueueState {
	const existing = new Map(state.tracks.map((track) => [track.id, track]));
	if (beforeId !== null && !existing.has(beforeId)) return state;
	const moving = new Map<string, Track>();
	for (const track of incoming) {
		if (!track.id) continue;
		const prior = moving.get(track.id) ?? existing.get(track.id);
		moving.set(track.id, prior ? mergeTrackIdentity(prior, track) : track);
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

export function insertTracksNext(state: QueueState, incoming: readonly Track[]): QueueState {
	const current = currentTrack(state);
	const currentId = current?.id;
	let base = state;
	if (current) {
		let updated = current;
		for (const track of incoming) {
			if (track.id === currentId) updated = mergeTrackIdentity(updated, track);
		}
		if (updated !== current) {
			const tracks = [...state.tracks];
			tracks[state.currentIndex] = updated;
			base = { ...state, tracks };
		}
	}
	const tracks = incoming.filter((track) => track.id !== currentId);
	const moving = new Set(tracks.map((track) => track.id));
	const next = base.tracks.slice(base.currentIndex + 1).find((track) => !moving.has(track.id));
	return insertTracks(base, tracks, next?.id ?? null);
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
	const currentId = currentTrack(state)?.id ?? null;
	const tracks = [...state.tracks];
	const [moved] = tracks.splice(from, 1);
	tracks.splice(to, 0, moved!);
	return {
		tracks,
		currentIndex: currentId === null ? state.currentIndex : tracks.findIndex((t) => t.id === currentId)
	};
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
	return { tracks, currentIndex };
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
	return { tracks: state.tracks.slice(state.currentIndex), currentIndex: 0 };
}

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
	return JSON.stringify({
		orderIds: state.tracks.map((t) => t.id),
		currentId: currentTrack(state)?.id ?? null
	});
}

export function restoreQueue(raw: string | null, catalogue: readonly Track[]): QueueState {
	return (raw === null ? null : decodeQueue(raw, catalogue, { allowInvalidCurrentId: true })) ?? createQueue(catalogue);
}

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
