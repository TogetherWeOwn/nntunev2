import type { DeviceTrackId, PlayId, RecordingId } from '../catalogue/ids.js';
import { MAX_OPAQUE_ID_CHARS, MAX_SERIALIZED_CHARS } from './localStateBounds.js';

const MBID = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/i;
const sameId = (a: string, b: string) => a.toLowerCase() === b.toLowerCase();
const enrichedTracks = new WeakSet<Track>();

export function markTrackIdentity(track: Track): Track {
	enrichedTracks.add(track);
	return track;
}

export function withTrackStream(track: Track, streamUrl: string): Track {
	if (track.streamUrl === streamUrl) return track;
	const copy: Track = { ...track, streamUrl };
	if (enrichedTracks.has(track)) enrichedTracks.add(copy);
	return copy;
}

export function isIdentityEnrichment(before: QueueState, after: QueueState): boolean {
	return before !== after &&
		before.currentIndex === after.currentIndex &&
		before.tracks.length === after.tracks.length &&
		before.tracks.every((track, index) => {
			const next = after.tracks[index]!;
			return track.id === next.id && track.streamUrl === next.streamUrl;
		});
}

export interface Track {
	id: PlayId;
	title: string;
	titleIsFallback?: boolean;
	artist: string;
	album?: string;
	artistMbid?: string;
	/** Nobody has said yet whose song this is, so it is skipped while an artist is hidden. */
	artistUnknown?: true;
	artistName?: string;
	recordingMbid?: RecordingId;
	streamUrl: string;
	artworkUrl?: string | null;
	durationMs?: number;
	suggestion?: Suggestion;
}

/** A Library song, or a queue saved by an older version, has only `id`, which can be either. */
export const recordingOf = (track: Track): RecordingId =>
	track.recordingMbid?.trim() || (track.id as string);

export type Suggestion = 'smart-shuffle' | 'autoplay';

/** A place in a moved queue whose song still loads. `identity` is what a song queued again since then knows about it. */
export interface LoadingEntry {
	position: number;
	wire: DeviceTrackId;
	id: PlayId;
	identity?: Track;
}

export interface QueueState {
	tracks: Track[];
	currentIndex: number;
	/** The move that brought this queue. An edit keeps it and `loading`, and a new queue has neither. */
	transfer?: symbol;
	/** What follows `tracks` once it has loaded. */
	loading?: readonly LoadingEntry[];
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

/** `later` with the entry current that `state` has as current, or undefined once that one is gone. A song can be in the queue twice, so
 * its copies are counted. */
export function selectSame(state: QueueState, later: QueueState): QueueState | undefined {
	const id = currentTrack(state)?.id;
	const copies = later.tracks.flatMap((track, index) => track.id === id ? [index] : []);
	const before = state.tracks.slice(0, state.currentIndex).filter((track) => track.id === id).length;
	return copies.length ? selectTrack(later, copies[Math.min(before, copies.length - 1)]!) : undefined;
}

export function mergeTrackIdentity(queued: Track, incoming: Track): Track {
	const existingRecording = recordingOf(queued);
	const incomingRecording = recordingOf(incoming);
	const recording = sameId(existingRecording, queued.id) && !sameId(incomingRecording, existingRecording);
	const artist = !queued.artistMbid?.trim() ? incoming.artistMbid?.trim() || undefined : undefined;
	if (!recording && !artist) return queued;
	const artistName = queued.artistName?.trim()
		? queued.artistName
		: incoming.artistName?.trim() || (!queued.artist.trim() ? incoming.artist.trim() : '');
	const merged: Track = {
		...queued,
		...(recording && { recordingMbid: incomingRecording }),
		...(artist && { artistMbid: artist, artistUnknown: undefined, ...(artistName && { artistName }) })
	};
	enrichedTracks.add(merged);
	return merged;
}

export function dedupeTracks(tracks: readonly Track[]): Track[] {
	const byId = new Map<PlayId, Track>();
	for (const track of tracks) {
		if (!track.id) continue;
		const prior = byId.get(track.id);
		if (!prior) {
			byId.set(track.id, track);
			continue;
		}
		const merged = mergeTrackIdentity(prior, track);
		const album = !merged.album && track.album ? track.album : undefined;
		const artworkUrl = !merged.artworkUrl && track.artworkUrl ? track.artworkUrl : undefined;
		const durationMs = !merged.durationMs && track.durationMs ? track.durationMs : undefined;
		if (!album && !artworkUrl && !durationMs) {
			byId.set(track.id, merged);
			continue;
		}
		const combined: Track = {
			...merged,
			...(album && { album }),
			...(artworkUrl && { artworkUrl }),
			...(durationMs && { durationMs })
		};
		if (enrichedTracks.has(merged)) enrichedTracks.add(combined);
		byId.set(track.id, combined);
	}
	return [...byId.values()];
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
		...state,
		tracks,
		currentIndex: state.currentIndex < 0 ? 0 : state.currentIndex
	};
}

export function addTrack(state: QueueState, track: Track): QueueState {
	return appendTracks(state, [track]);
}

/** One copy of a song can know the recording or artist that another lacks, and each of them must be skipped once that is hidden. */
function knownIdentities(tracks: readonly Track[]): Map<PlayId, Track> {
	const known = new Map<PlayId, Track>();
	for (const track of tracks) known.set(track.id, mergeTrackIdentity(known.get(track.id) ?? track, track));
	return known;
}

export function insertTracks(
	state: QueueState,
	incoming: readonly Track[],
	beforeId: string | null = null
): QueueState {
	const existing = new Map<string, Track>();
	for (const track of state.tracks) {
		const prior = existing.get(track.id);
		existing.set(track.id, prior ? mergeTrackIdentity(prior, track) : track);
	}
	if (beforeId !== null && !existing.has(beforeId)) return state;
	const known = knownIdentities([...state.tracks, ...incoming]);
	// A repeat in `incoming` stays: a playlist can hold one song in several places.
	const moving = incoming.filter((track) => track.id).map((track) =>
		mergeTrackIdentity(existing.get(track.id) ?? track, known.get(track.id)!));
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

/** Each song in `incoming` moves one copy that is queued or still loads to the front, or adds one. The other copies keep their places. */
export function insertTracksNext(state: QueueState, incoming: readonly Track[]): QueueState {
	return planTracksNext(state, incoming).queue;
}

/** A moved copy can cross another copy of the same song. Record each old row's destination while placing it. */
export function planTracksNext(state: QueueState, incoming: readonly Track[]): { queue: QueueState; positions: number[] } {
	const currentId = currentTrack(state)?.id;
	const asked = incoming.filter((track) => track.id), known = knownIdentities([...state.tracks, ...asked]);
	const next = asked.filter((track) => track.id !== currentId).map((track) => mergeTrackIdentity(track, known.get(track.id)!));
	const places = new Map<PlayId, number[]>(asked.map(({ id }) => [id, []]));
	next.forEach(({ id }, place) => places.get(id)!.push(place));
	const before: Track[] = [], after: Track[] = [];
	const positions: number[] = [];
	const movedFrom: number[] = [];
	// Preserve occurrence order for unfinished transfers and explicit repeats.
	const upcoming = new Set<PlayId>();
	if (!state.loading?.length) {
		for (let i = state.currentIndex + 1; i < state.tracks.length; i++) {
			const { id } = state.tracks[i]!;
			if (places.get(id)?.length === 1) upcoming.add(id);
		}
	}
	state.tracks.forEach((track, index) => {
		const open = places.get(track.id);
		const keepPlayed = index < state.currentIndex && upcoming.has(track.id);
		const place = index === state.currentIndex || keepPlayed ? undefined : open?.shift();
		const copy = open ? mergeTrackIdentity(track, known.get(track.id)!) : track;
		if (place !== undefined) {
			next[place] = copy;
			movedFrom[place] = index;
		} else if (index <= state.currentIndex) {
			positions[index] = before.length;
			before.push(copy);
		} else {
			positions[index] = before.length + next.length + after.length;
			after.push(copy);
		}
	});
	movedFrom.forEach((index, place) => { positions[index] = before.length + place; });
	const loading = state.loading?.flatMap((entry) => {
		const open = places.get(entry.id);
		return !open ? [entry] : open.shift() === undefined ? [{ ...entry, identity: known.get(entry.id) }] : [];
	});
	const tracks = [...before, ...next, ...after];
	if (!state.loading?.some(({ id }) => places.has(id)) && tracks.length === state.tracks.length && tracks.every((track, index) => track === state.tracks[index])) {
		return { queue: state, positions };
	}
	const queue = { ...state, tracks, currentIndex: Math.max(0, before.length - 1), loading: loading?.length ? loading : undefined };
	return { queue, positions };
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
	if (tracks.length === 0) return { ...state, tracks, currentIndex: -1 };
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

type SavedIdentity = { recordingMbid?: RecordingId; artistMbid?: string; artistName?: string };

function isPlainObject(value: unknown): value is Record<string, unknown> {
	return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function savedIdentity(track: Track): SavedIdentity | null {
	const recording = recordingOf(track);
	const distinctRecording = !sameId(recording, track.id);
	if (!distinctRecording && !enrichedTracks.has(track)) return null;
	const recordingMbid = distinctRecording && MBID.test(recording) ? recording.toLowerCase() : undefined;
	const artist = track.artistMbid?.trim();
	const artistMbid = artist && MBID.test(artist) ? artist.toLowerCase() : undefined;
	if (!recordingMbid && !artistMbid) return null;
	const artistName = artistMbid ? track.artistName?.trim() : undefined;
	return {
		...(recordingMbid && { recordingMbid }),
		...(artistMbid && { artistMbid }),
		...(artistName && artistName.length <= MAX_OPAQUE_ID_CHARS && { artistName })
	};
}

function decodeIdentities(raw: unknown, allowedIds: ReadonlySet<string>): Map<PlayId, SavedIdentity> | null {
	if (raw === undefined) return new Map();
	if (!isPlainObject(raw)) return null;
	const entries = Object.entries(raw);
	if (entries.length > allowedIds.size) return null;
	const identities = new Map<PlayId, SavedIdentity>();
	for (const [id, entry] of entries) {
		if (!allowedIds.has(id) || !isPlainObject(entry)) return null;
		let recordingMbid: RecordingId | undefined;
		let artistMbid: string | undefined;
		let artistName: string | undefined;
		for (const [key, value] of Object.entries(entry)) {
			if (key === 'recordingMbid') {
				if (typeof value !== 'string' || !MBID.test(value)) return null;
				recordingMbid = value.toLowerCase();
			} else if (key === 'artistMbid') {
				if (typeof value !== 'string' || !MBID.test(value)) return null;
				artistMbid = value.toLowerCase();
			} else if (key === 'artistName') {
				if (typeof value !== 'string' || !value.trim() || value.length > MAX_OPAQUE_ID_CHARS) return null;
				artistName = value.trim();
			} else {
				return null;
			}
		}
		if (!recordingMbid && !artistMbid) return null;
		if (artistName && !artistMbid) return null;
		identities.set(id, {
			...(recordingMbid && { recordingMbid }),
			...(artistMbid && { artistMbid }),
			...(artistName && { artistName })
		});
	}
	return identities;
}

export function serializeQueue(state: QueueState): string {
	const orderIds = state.tracks.map((t) => t.id);
	const currentId = currentTrack(state)?.id ?? null;
	// Only a song the order holds twice needs its position to say which copy is current.
	const repeated = orderIds.filter((id) => id === currentId).length > 1;
	const identities: Record<string, SavedIdentity> = Object.create(null);
	let hasIdentities = false;
	for (const track of state.tracks) {
		const identity = savedIdentity(track);
		if (identity) {
			identities[track.id] = identity;
			hasIdentities = true;
		}
	}
	return JSON.stringify({
		orderIds,
		currentId,
		...(repeated && { currentIndex: state.currentIndex }),
		...(hasIdentities && { identities })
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
		const parsed = JSON.parse(raw) as unknown;
		if (!isPlainObject(parsed)) return null;
		const { orderIds, currentId, currentIndex: at, identities: rawIdentities } = parsed;
		if (!Array.isArray(orderIds) || !orderIds.every((id): id is string => typeof id === 'string') ||
			(!allowInvalidCurrentId && currentId != null && typeof currentId !== 'string')) {
			return null;
		}
		const uniqueIds = new Set(orderIds);
		if (uniqueIds.size > catalogue.length) return null;
		const identities = decodeIdentities(rawIdentities, uniqueIds);
		if (!identities) return null;
		if (orderIds.length === 0) return { tracks: [], currentIndex: -1 };
		const byId = new Map(dedupeTracks(catalogue).map((t) => [t.id, t]));
		const tracks = orderIds.map((id) => {
			const track = byId.get(id);
			if (!track) return undefined;
			const identity = identities.get(id);
			return identity ? mergeTrackIdentity(track, { ...track, ...identity }) : track;
		});
		if (tracks.some((t) => t === undefined)) return null;
		const list = tracks as Track[];
		const currentIndex = typeof at === 'number' && Number.isInteger(at) && list[at]?.id === currentId ? at
			: typeof currentId === 'string' ? list.findIndex((t) => t.id === currentId) : -1;
		return { tracks: list, currentIndex: currentIndex >= 0 ? currentIndex : 0 };
	} catch {
		return null;
	}
}
