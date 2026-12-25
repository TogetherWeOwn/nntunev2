import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { CatalogueTrack } from './client.js';
import type { LibraryItem } from '../library/cache.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
vi.mock('../library/session-verification.js', () => ({ readSessionBinding: async () => null }));

const auth = vi.hoisted(() => ({ clear: () => {} }));
vi.mock('../auth-fence.js', () => {
	const owner = {
		generation: 'fixture',
		signal: new AbortController().signal,
		isCurrent: () => true,
		run: async <T>(work: () => T | Promise<T>) => work()
	};
	return {
		captureAuthFence: async () => owner,
		currentListener: () => ({ isCurrent: () => true }),
		signInSettled: async () => {},
		validSessionBinding: () => true,
		observeAccountSession: (clear: () => void) => {
			auth.clear = clear;
			return { prepare() {}, capture: async () => owner, dispose() {} };
		}
	};
});

import { rowFromCatalogue, rowsFromLibrary } from '../library/library-rows.js';
import { addRowsToQueue, queuedRow } from '../library/play-rows.js';
import { createPlayerController } from '../player/controller.svelte.js';
import { createQueue, currentTrack, naturalEndPolicy, previousTrack, selectTrack } from '../player/queue.js';
import { hidden, isQueueTrackBlocked, queueTrackMenuActions } from '../settings/hidden.svelte.js';
import { enqueueNext, enqueueTracks } from './play.js';

const RECORDING = '40000000-0000-4000-8000-000000000001';
const ARTIST = '10000000-0000-4000-8000-000000000001';
const GUEST = '10000000-0000-4000-8000-000000000002';
const RELEASE = '30000000-0000-4000-8000-000000000001';
const PLAY_ID = '50000000-0000-4000-8000-000000000001';

const catalogueSong: CatalogueTrack = {
	mbid: RECORDING,
	track_id: PLAY_ID,
	title: 'Album Title',
	artist: 'Lead & Guest',
	artist_credit: 'Lead & Guest',
	artists: [
		{ mbid: ARTIST, name: 'Lead', join_phrase: ' & ' },
		{ mbid: GUEST, name: 'Guest', join_phrase: '' }
	],
	artist_mbid: ARTIST,
	release_mbid: RELEASE,
	release: 'Catalogue Album',
	year: 2024,
	duration_ms: 195_000,
	medium_no: 1,
	track_no: 2,
	art_url: null,
	available: true
};

const libraryItems: LibraryItem[] = [
	{ id: 'cur-1', title: 'Opening Track', artist: 'Opener' },
	{ id: 'vis-1', title: 'Visible Next', artist: 'Open Band' },
	{ id: PLAY_ID, title: 'Library Copy', artist: 'Lead & Guest', release: 'Kept Library Album', duration_ms: 195_000 }
];

type HiddenFixture = {
	tracks: { id: string; title: string; artist: string }[];
	artists: { id: string; name: string }[];
};

const HIDE_RECORDING: HiddenFixture = { tracks: [{ id: RECORDING, title: 'Album Title', artist: 'Lead & Guest' }], artists: [] };
const HIDE_PLAY_ID: HiddenFixture = { tracks: [{ id: PLAY_ID, title: 'Library Copy', artist: 'Lead & Guest' }], artists: [] };
const HIDE_ARTIST: HiddenFixture = { tracks: [], artists: [{ id: ARTIST, name: 'Lead' }] };
const HIDE_NONE: HiddenFixture = { tracks: [], artists: [] };

const fetchMock = vi.fn();

beforeEach(() => {
	fetchMock.mockReset();
	vi.stubGlobal('fetch', fetchMock);
});

afterEach(() => vi.unstubAllGlobals());

async function loadRealPlayer(fixture: HiddenFixture, items: LibraryItem[]) {
	fetchMock.mockImplementation(async () => Response.json(fixture));
	auth.clear();
	await Promise.resolve();
	await hidden.load();
	expect(hidden.loaded).toBe(true);
	const tracks = rowsFromLibrary(items).map(queuedRow);
	const player = createPlayerController(
		createQueue(tracks),
		{ flush: async () => {} },
		undefined,
		undefined,
		isQueueTrackBlocked
	);
	player.queue.adoptCatalogueTracks(tracks.map((track) => track.id));
	return player;
}

describe('Play Next and Add to queue preserve blocked identity on stale duplicate queue entries', () => {
	it.each([
		['hidden recording', HIDE_RECORDING, 'vis-1'],
		['blocked artist', HIDE_ARTIST, 'vis-1'],
		['nothing hidden', HIDE_NONE, PLAY_ID]
	])('Play Next on a stale Library row later in the queue (%s)', async (_, fixture, expected) => {
		const player = await loadRealPlayer(fixture, libraryItems);
		try {
			await enqueueNext(player as never, [catalogueSong]);
			const snapshot = player.queue.snapshot;
			expect(snapshot.tracks.map((track) => track.id)).toEqual(['cur-1', PLAY_ID, 'vis-1']);
			expect(snapshot.tracks[1]).toMatchObject({
				id: PLAY_ID,
				title: 'Library Copy',
				album: 'Kept Library Album',
				recordingMbid: RECORDING,
				artistMbid: ARTIST,
				artistName: 'Lead'
			});
			expect(player.queueAnnouncement.text).toBe('Album Title will play next.');

			const ended = naturalEndPolicy(snapshot, {
				repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(ended.action).toBe('play');
			expect(currentTrack(ended.queue)?.id).toBe(expected);

			player.media.nextFromQueue();
			expect(currentTrack(player.queue.snapshot)?.id).toBe(expected);

			const menuLabels = queueTrackMenuActions(snapshot.tracks[1]!).map((action) => action.label);
			expect(menuLabels).toEqual([
				fixture === HIDE_RECORDING ? 'Show this song' : 'Hide this song',
				fixture === HIDE_ARTIST ? 'Play this artist again' : 'Don’t play this artist'
			]);
		} finally {
			player.destroy();
		}
	});

	it.each([
		['hidden recording', HIDE_RECORDING, 'vis-1'],
		['blocked artist', HIDE_ARTIST, 'vis-1'],
		['nothing hidden', HIDE_NONE, PLAY_ID]
	])('Play Next on a stale Library row already next (%s)', async (_, fixture, expected) => {
		const player = await loadRealPlayer(fixture, [libraryItems[0]!, libraryItems[2]!, libraryItems[1]!]);
		try {
			await enqueueNext(player as never, [catalogueSong]);
			const enriched = player.queue.snapshot;
			expect(player.queueAnnouncement.text).toBe('Already next in the queue.');

			await enqueueNext(player as never, [catalogueSong]);
			expect(player.queue.snapshot).toBe(enriched);

			const ended = naturalEndPolicy(enriched, {
				repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(currentTrack(ended.queue)?.id).toBe(expected);
		} finally {
			player.destroy();
		}
	});

	it.each([
		['hidden recording', HIDE_RECORDING],
		['blocked artist', HIDE_ARTIST]
	])('Play Next on a stale currently playing Library row lets repeat wrap and previous skip it (%s)', async (_, fixture) => {
		const player = await loadRealPlayer(fixture, [libraryItems[2]!, libraryItems[1]!]);
		try {
			const revisionBefore = player.mediaRevision;
			await enqueueNext(player as never, [catalogueSong]);
			expect(player.mediaRevision).toBe(revisionBefore);
			expect(player.queue.snapshot.currentIndex).toBe(0);
			expect(player.queueAnnouncement.text).toBe('Already next in the queue.');

			const atVisible = selectTrack(player.queue.snapshot, 1);
			const wrapped = naturalEndPolicy(atVisible, {
				repeat: 'queue', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(currentTrack(wrapped.queue)?.id).toBe('vis-1');
			expect(currentTrack(previousTrack(atVisible, isQueueTrackBlocked))?.id).toBe('vis-1');
		} finally {
			player.destroy();
		}
	});

	it('still allows explicit direct selection of a hidden song moved by Play Next', async () => {
		const player = await loadRealPlayer(HIDE_RECORDING, libraryItems);
		try {
			await enqueueNext(player as never, [catalogueSong]);
			const selected = selectTrack(player.queue.snapshot, 1);
			expect(currentTrack(selected)?.id).toBe(PLAY_ID);
		} finally {
			player.destroy();
		}
	});

	it.each([
		['hidden recording', HIDE_RECORDING, 'vis-1'],
		['blocked artist', HIDE_ARTIST, 'vis-1'],
		['nothing hidden', HIDE_NONE, PLAY_ID]
	])('Add to queue enriches a stale duplicate in place (%s)', async (_, fixture, expected) => {
		const player = await loadRealPlayer(fixture, [libraryItems[0]!, libraryItems[2]!, libraryItems[1]!]);
		try {
			await enqueueTracks(player as never, [catalogueSong]);
			expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['cur-1', PLAY_ID, 'vis-1']);
			expect(player.queueAnnouncement.text).toBe('Already in the queue.');

			const ended = naturalEndPolicy(player.queue.snapshot, {
				repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(currentTrack(ended.queue)?.id).toBe(expected);
		} finally {
			player.destroy();
		}
	});

	it('addRowsToQueue enriches a stale duplicate in place without duplicating', async () => {
		const player = await loadRealPlayer(HIDE_ARTIST, [libraryItems[0]!, libraryItems[2]!, libraryItems[1]!]);
		try {
			addRowsToQueue(player as never, [rowFromCatalogue(RECORDING, catalogueSong)]);
			expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['cur-1', PLAY_ID, 'vis-1']);
			expect(isQueueTrackBlocked(player.queue.snapshot.tracks[1]!)).toBe(true);
			const ended = naturalEndPolicy(player.queue.snapshot, {
				repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(currentTrack(ended.queue)?.id).toBe('vis-1');
		} finally {
			player.destroy();
		}
	});

	it.each([
		['Play Next', async (player: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueNext(player as never, [catalogueSong])],
		['Add to queue', async (player: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueTracks(player as never, [catalogueSong])]
	])('keeps a stale Library row hidden when it was hidden under its UUID play ID before %s', async (_, act) => {
		const player = await loadRealPlayer(HIDE_PLAY_ID, [libraryItems[0]!, libraryItems[2]!, libraryItems[1]!]);
		try {
			await act(player);
			const enriched = player.queue.snapshot.tracks[1]!;
			expect(enriched.recordingMbid).toBe(RECORDING);
			expect(isQueueTrackBlocked(enriched)).toBe(true);
			const ended = naturalEndPolicy(player.queue.snapshot, {
				repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(currentTrack(ended.queue)?.id).toBe('vis-1');
			const menuLabels = queueTrackMenuActions(enriched).map((action) => action.label);
			expect(menuLabels).toEqual(['Show this song', 'Don’t play this artist']);
		} finally {
			player.destroy();
		}
	});
});
