import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { render } from 'svelte/server';
import type { CatalogueTrack } from './client.js';
import type { LibraryItem, SnapshotStorage } from '../library/cache.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
vi.mock('../library/session-verification.js', () => ({ readSessionBinding: async () => null }));

const appPlayerState = vi.hoisted(() => ({ current: null as unknown }));
vi.mock('../player/appPlayerContext.js', () => ({
	getAppPlayer: () => appPlayerState.current
}));

const auth = vi.hoisted(() => ({ clears: [] as (() => void)[] }));
vi.mock('../auth-fence.js', async (original) => {
	const owner = {
		generation: 'fixture',
		signal: new AbortController().signal,
		isCurrent: () => true,
		run: async <T>(work: () => T | Promise<T>) => work()
	};
	return {
		...(await original<typeof import('../auth-fence.js')>()),
		AUTH_GENERATION_KEY: 'nntune.auth.generation.v1',
		AUTH_LOCK: 'nntune.auth.cookie-transition.v1',
		SESSION_BINDING_HEADER: 'x-nntune-session-binding',
		captureAuthFence: async () => owner,
		currentListener: () => ({ isCurrent: () => true }),
		signInSettled: async () => {},
		validSessionBinding: () => true,
		observeAccountSession: (clear: () => void) => {
			auth.clears.push(clear);
			return { prepare() {}, capture: async () => owner, dispose() {} };
		}
	};
});

import { LIBRARY_AUTH_CONTEXT_KEY } from '../library/cache.js';
import { rowFromCatalogue, rowsFromLibrary } from '../library/library-rows.js';
import { addRowsToQueue, playRows, queuedRow } from '../library/play-rows.js';
import { createPlayerController } from '../player/controller.svelte.js';
import { createCurrentTrackFavorite } from '../player/currentTrackFavorite.svelte.js';
import { createLibraryQueuePersistence } from '../player/libraryQueuePersistence.js';
import NowPlayingPanel from '../player/NowPlayingPanel.svelte';
import { createQueue, currentTrack, naturalEndPolicy, previousTrack, selectTrack, serializeQueue } from '../player/queue.js';
import { hidden, isQueueTrackBlocked, queueTrackHideTarget, queueTrackMenuActions } from '../settings/hidden.svelte.js';
import { enqueueNext, enqueueTracks } from './play.js';

import { createTestListener } from '../listener/testing.js';
const { owner: source } = createTestListener();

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
const HIDE_BOTH_IDS: HiddenFixture = {
	tracks: [
		{ id: RECORDING, title: 'Album Title', artist: 'Lead & Guest' },
		{ id: PLAY_ID, title: 'Library Copy', artist: 'Lead & Guest' }
	],
	artists: []
};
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
	for (const clear of auth.clears) clear();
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
	player.reconcileLibrary(tracks.map((track) => ({ id: track.id, streamUrl: `/audio/${track.id}` })), () => true);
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
			await enqueueNext(player as never, [source.own(catalogueSong)]);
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
			await enqueueNext(player as never, [source.own(catalogueSong)]);
			const enriched = player.queue.snapshot;
			expect(player.queueAnnouncement.text).toBe('Already next in the queue.');

			await enqueueNext(player as never, [source.own(catalogueSong)]);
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
			await enqueueNext(player as never, [source.own(catalogueSong)]);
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
			await enqueueNext(player as never, [source.own(catalogueSong)]);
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
			await enqueueTracks(player as never, [source.own(catalogueSong)]);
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
			await addRowsToQueue(player as never, [rowFromCatalogue(RECORDING, source.own(catalogueSong))]);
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
		['Play Next', async (player: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueNext(player as never, [source.own(catalogueSong)])],
		['Add to queue', async (player: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueTracks(player as never, [source.own(catalogueSong)])]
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

	it.each([
		['Play Next', async (player: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueNext(player as never, [source.own(catalogueSong)])],
		['Add to queue', async (player: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueTracks(player as never, [source.own(catalogueSong)])]
	])('Now Playing shares hide-target resolution after UUID hide + %s, deletes original UUID, and Previous returns', async (_, act) => {
		const calls: { url: string; method: string }[] = [];
		const player = await loadRealPlayer(HIDE_NONE, [libraryItems[2]!, libraryItems[1]!]);
		appPlayerState.current = {
			...player,
			get selection() {
				return { ...player.selection, track: currentTrack(player.queue.snapshot) };
			},
			currentFavorite: createCurrentTrackFavorite(player.queue)
		};
		try {
			fetchMock.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
				calls.push({ url: String(input), method: init?.method ?? 'GET' });
				return Response.json({ hidden: true });
			});

			const initial = currentTrack(player.queue.snapshot)!;
			expect(queueTrackHideTarget(initial)).toBe(PLAY_ID);
			const hideButton = queueTrackMenuActions(initial, { title: 'Library Copy', artist: 'Lead & Guest', artistMbid: null })
				.find((action) => action.label === 'Hide this song');
			expect(hideButton).toBeDefined();
			hideButton!.run();
			await vi.waitFor(() => expect(calls).toEqual([
				{ url: `https://api.example.test/v1/me/hidden/tracks/${PLAY_ID}`, method: 'PUT' }
			]));

			await act(player);
			const enriched = currentTrack(player.queue.snapshot)!;
			expect(enriched.recordingMbid).toBe(RECORDING);
			expect(enriched.artistMbid).toBe(ARTIST);
			expect(isQueueTrackBlocked(enriched)).toBe(true);
			expect(queueTrackHideTarget(enriched)).toBe(PLAY_ID);

			const rendered = render(NowPlayingPanel).body;
			expect(rendered).toContain('Show this song');
			expect(rendered).not.toContain('Hide this song');
			expect(rendered).toContain('Don’t play this artist');
			expect(rendered).toContain(`/artist/${ARTIST}`);

			const unhideButton = queueTrackMenuActions(enriched, { title: 'Library Copy', artist: 'Lead', artistMbid: ARTIST })
				.find((action) => action.label === 'Show this song');
			expect(unhideButton).toBeDefined();
			unhideButton!.run();
			await vi.waitFor(() => expect(calls).toEqual([
				{ url: `https://api.example.test/v1/me/hidden/tracks/${PLAY_ID}`, method: 'PUT' },
				{ url: `https://api.example.test/v1/me/hidden/tracks/${PLAY_ID}`, method: 'DELETE' }
			]));
			expect(calls.some((call) => call.url.includes(RECORDING))).toBe(false);
			expect(isQueueTrackBlocked(enriched)).toBe(false);

			player.media.nextFromQueue();
			expect(currentTrack(player.queue.snapshot)?.id).toBe('vis-1');
			player.media.previousFromTransport();
			expect(currentTrack(player.queue.snapshot)?.id).toBe(PLAY_ID);
		} finally {
			appPlayerState.current = null;
			player.destroy();
		}
	});

	it('queueTrackMenuActions preserves Now Playing artist lookup and custom display metadata', async () => {
		const player = await loadRealPlayer(HIDE_NONE, [libraryItems[2]!]);
		try {
			const calls: { url: string; body: string | undefined }[] = [];
			fetchMock.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
				calls.push({ url: String(input), body: typeof init?.body === 'string' ? init.body : undefined });
				return Response.json({ hidden: true });
			});
			const stale = currentTrack(player.queue.snapshot)!;
			const actions = queueTrackMenuActions(stale, { title: 'Display Title', artist: 'Resolved Artist', artistMbid: ARTIST });
			expect(actions.map((action) => action.label)).toEqual(['Hide this song', 'Don’t play this artist']);
			actions[0]!.run();
			actions[1]!.run();
			await vi.waitFor(() => expect(calls).toHaveLength(2));
			expect(calls[0]).toEqual({
				url: `https://api.example.test/v1/me/hidden/tracks/${PLAY_ID}`,
				body: JSON.stringify({ title: 'Display Title', artist: 'Resolved Artist' })
			});
			expect(calls[1]).toEqual({
				url: `https://api.example.test/v1/me/hidden/artists/${ARTIST}`,
				body: JSON.stringify({ name: 'Resolved Artist' })
			});
		} finally {
			player.destroy();
		}
	});

	it.each([
		['rich then stale', [
			{ id: 'cur-1', title: 'Opening Track', artist: 'Opener', occurrence_key: 'job:cur' },
			{ id: PLAY_ID, title: 'Library Copy', artist: 'Lead', artist_mbid: ARTIST, release: 'Album', occurrence_key: 'job:rich' },
			{ id: PLAY_ID, title: 'Library Copy', artist: 'Lead', occurrence_key: 'job:stale' },
			{ id: 'vis-1', title: 'Visible Next', artist: 'Open Band', occurrence_key: 'job:vis' }
		]],
		['stale then rich', [
			{ id: 'cur-1', title: 'Opening Track', artist: 'Opener', occurrence_key: 'job:cur' },
			{ id: PLAY_ID, title: 'Library Copy', artist: 'Lead', occurrence_key: 'job:stale' },
			{ id: PLAY_ID, title: 'Library Copy', artist: 'Lead', artist_mbid: ARTIST, release: 'Album', occurrence_key: 'job:rich' },
			{ id: 'vis-1', title: 'Visible Next', artist: 'Open Band', occurrence_key: 'job:vis' }
		]]
	])('addRowsToQueue and playRows preserve artist identity across duplicate Library rows (%s)', async (_, duplicateItems: LibraryItem[]) => {
		const player = await loadRealPlayer(HIDE_ARTIST, []);
		try {
			await addRowsToQueue(player as never, rowsFromLibrary(source.ownAll(duplicateItems)));
			expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['cur-1', PLAY_ID, 'vis-1']);
			expect(player.queue.snapshot.tracks[1]?.artistMbid).toBe(ARTIST);
			expect(isQueueTrackBlocked(player.queue.snapshot.tracks[1]!)).toBe(true);
			const ended = naturalEndPolicy(player.queue.snapshot, {
				repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(currentTrack(ended.queue)?.id).toBe('vis-1');

			const blockedFirst = duplicateItems.slice(1);
			await playRows(player as never, rowsFromLibrary(source.ownAll(blockedFirst)));
			expect(currentTrack(player.queue.snapshot)?.id).toBe('vis-1');
			const queuedBlocked = player.queue.snapshot.tracks.find((track) => track.id === PLAY_ID);
			expect(queuedBlocked?.artistMbid).toBe(ARTIST);
			expect(isQueueTrackBlocked(queuedBlocked!)).toBe(true);
		} finally {
			player.destroy();
		}
	});

	it.each([
		['hidden recording after Play Next', HIDE_RECORDING, async (p: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueNext(p as never, [source.own(catalogueSong)])],
		['blocked artist after Play Next', HIDE_ARTIST, async (p: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueNext(p as never, [source.own(catalogueSong)])],
		['hidden recording after Add to queue', HIDE_RECORDING, async (p: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueTracks(p as never, [source.own(catalogueSong)])],
		['blocked artist after Add to queue', HIDE_ARTIST, async (p: Awaited<ReturnType<typeof loadRealPlayer>>) => enqueueTracks(p as never, [source.own(catalogueSong)])]
	])('queue save and restore keep %s skipped against stale Library rows', async (_, fixture, act) => {
		const store = new Map<string, string>([[LIBRARY_AUTH_CONTEXT_KEY, 'listener-ctx-a']]);
		const storage: SnapshotStorage = {
			getItem: (key) => store.get(key) ?? null,
			setItem: (key, value) => { store.set(key, value); },
			removeItem: (key) => { store.delete(key); }
		};
		const staleCatalogue = () => rowsFromLibrary(libraryItems).map(queuedRow);
		const player = await loadRealPlayer(fixture, [libraryItems[0]!, libraryItems[2]!, libraryItems[1]!]);
		try {
			const beforeReload = createLibraryQueuePersistence();
			expect(beforeReload.restore(storage, player.queue.snapshot, staleCatalogue)).toBeNull();
			await act(player);
			beforeReload.save(player.queue.snapshot);

			const afterReload = createLibraryQueuePersistence();
			const restored = afterReload.restore(storage, createQueue([]), staleCatalogue);
			expect(restored).not.toBeNull();
			expect(restored!.tracks[1]).toMatchObject({
				id: PLAY_ID,
				recordingMbid: RECORDING,
				artistMbid: ARTIST,
				artistName: 'Lead'
			});
			expect(isQueueTrackBlocked(restored!.tracks[1]!)).toBe(true);
			const ended = naturalEndPolicy(restored!, {
				repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(currentTrack(ended.queue)?.id).toBe('vis-1');

			store.set(LIBRARY_AUTH_CONTEXT_KEY, 'listener-ctx-b');
			const otherListener = createLibraryQueuePersistence();
			expect(otherListener.restore(storage, createQueue([]), staleCatalogue)).toBeNull();
		} finally {
			player.destroy();
		}
	});

	it.each([
		['Add to queue', async (player: ReturnType<typeof createPlayerController>) => enqueueTracks(player as never, [source.own(catalogueSong)])],
		['Play Next on already-next duplicate', async (player: ReturnType<typeof createPlayerController>) => enqueueNext(player as never, [source.own(catalogueSong)])],
		['addRowsToQueue duplicate', async (player: ReturnType<typeof createPlayerController>) => addRowsToQueue(player as never, [rowFromCatalogue(RECORDING, source.own(catalogueSong))])]
	])('duplicate-only enrichment via %s preserves a pending playback grant and retains merged identity on completion', async (_, enrich) => {
		fetchMock.mockImplementation(async () => Response.json(HIDE_RECORDING));
		for (const clear of auth.clears) clear();
		await Promise.resolve();
		await hidden.load();

		const binding = 'A'.repeat(43);
		const owner = {
			generation: 'fixture',
			signal: new AbortController().signal,
			isCurrent: () => true,
			run: async <T>(work: () => T | Promise<T>) => work()
		};
		const grantReply = Promise.withResolvers<Response>();
		const grantAsked = Promise.withResolvers<string>();
		let lastSessionId = '';
		const grantFetch: typeof fetch = async (_input, init) => {
			const body = JSON.parse(String(init?.body)) as { session_id: string; track_id: string };
			lastSessionId = body.session_id;
			grantAsked.resolve(body.track_id);
			return grantReply.promise;
		};
		const tracks = rowsFromLibrary([libraryItems[0]!, libraryItems[2]!, libraryItems[1]!]).map(queuedRow);
		const player = createPlayerController(
			createQueue(tracks),
			{ flush: async () => {} },
			undefined,
			{ fetchFn: grantFetch },
			isQueueTrackBlocked
		);
		player.bindBrowserPlayback(owner, binding);
		player.queue.adoptCatalogueTracks(tracks.map((track) => track.id));
		try {
			const pending = player.media.playSelected(
				player.queue.snapshot,
				0,
				player.queue.sourceForQueuedPlay('cur-1')!
			);
			expect(await grantAsked.promise).toBe('cur-1');

			await enrich(player);
			expect(player.queue.snapshot.tracks[1]).toMatchObject({
				id: PLAY_ID,
				recordingMbid: RECORDING,
				artistMbid: ARTIST
			});

			grantReply.resolve(Response.json({
				sessionBinding: binding,
				playbackSessionId: lastSessionId,
				trackId: 'cur-1',
				playId: 'grant-1',
				durationMs: 120_000
			}));
			await pending;

			expect(player.selection.streamUrl).toBe(`/v1/plays/media/cur-1/${lastSessionId}/grant-1`);
			expect(player.queue.snapshot.tracks[1]).toMatchObject({
				id: PLAY_ID,
				recordingMbid: RECORDING,
				artistMbid: ARTIST
			});
			expect(isQueueTrackBlocked(player.queue.snapshot.tracks[1]!)).toBe(true);
		} finally {
			player.destroy();
		}
	});

	it('genuinely adding a new track still cancels a pending playback grant', async () => {
		const binding = 'A'.repeat(43);
		const owner = {
			generation: 'fixture',
			signal: new AbortController().signal,
			isCurrent: () => true,
			run: async <T>(work: () => T | Promise<T>) => work()
		};
		const grantReply = Promise.withResolvers<Response>();
		const grantAsked = Promise.withResolvers<string>();
		let lastSessionId = '';
		const grantFetch: typeof fetch = async (_input, init) => {
			const body = JSON.parse(String(init?.body)) as { session_id: string; track_id: string };
			lastSessionId = body.session_id;
			grantAsked.resolve(body.track_id);
			return grantReply.promise;
		};
		const tracks = rowsFromLibrary([libraryItems[0]!, libraryItems[1]!]).map(queuedRow);
		const player = createPlayerController(
			createQueue(tracks),
			{ flush: async () => {} },
			undefined,
			{ fetchFn: grantFetch },
			isQueueTrackBlocked
		);
		player.bindBrowserPlayback(owner, binding);
		player.queue.adoptCatalogueTracks(tracks.map((track) => track.id));
		try {
			const pending = player.media.playSelected(
				player.queue.snapshot,
				0,
				player.queue.sourceForQueuedPlay('cur-1')!
			);
			expect(await grantAsked.promise).toBe('cur-1');

			await enqueueTracks(player as never, [source.own(catalogueSong)]);
			expect(player.queue.snapshot.tracks.map((track) => track.id)).toEqual(['cur-1', 'vis-1', PLAY_ID]);

			grantReply.resolve(Response.json({
				sessionBinding: binding,
				playbackSessionId: lastSessionId,
				trackId: 'cur-1',
				playId: 'grant-2',
				durationMs: 120_000
			}));
			await pending;

			expect(player.selection.streamUrl).toBe('');
		} finally {
			player.destroy();
		}
	});

	it('preserves artist-only enrichment provenance across non-grant playSelected and navigateQueue streamUrl copies', async () => {
		const sameIdAlbumSong: CatalogueTrack = { ...catalogueSong, track_id: undefined };
		const staleSameIdItems: LibraryItem[] = [
			{ id: 'cur-1', title: 'Opening Track', artist: 'Opener' },
			{ id: RECORDING, title: 'Library Copy', artist: 'Lead & Guest' },
			{ id: 'vis-1', title: 'Visible Next', artist: 'Open Band' }
		];
		const player = await loadRealPlayer(HIDE_ARTIST, staleSameIdItems);
		try {
			await enqueueTracks(player as never, [source.own(sameIdAlbumSong)]);
			expect(JSON.parse(serializeQueue(player.queue.snapshot))).toMatchObject({
				identities: { [RECORDING]: { artistMbid: ARTIST, artistName: 'Lead' } }
			});

			await player.media.playSelected(
				player.queue.snapshot,
				1,
				player.queue.sourceForQueuedPlay(RECORDING)!
			);
			expect(player.queue.snapshot.tracks[1]?.streamUrl).toBe(`/audio/${RECORDING}`);
			expect(JSON.parse(serializeQueue(player.queue.snapshot))).toMatchObject({
				identities: { [RECORDING]: { artistMbid: ARTIST, artistName: 'Lead' } }
			});

			const store = new Map<string, string>([[LIBRARY_AUTH_CONTEXT_KEY, 'ctx-copy']]);
			const storage: SnapshotStorage = {
				getItem: (key) => store.get(key) ?? null,
				setItem: (key, value) => { store.set(key, value); },
				removeItem: (key) => { store.delete(key); }
			};
			const staleCatalogue = () => rowsFromLibrary(staleSameIdItems).map(queuedRow);
			const persistence = createLibraryQueuePersistence();
			persistence.restore(storage, player.queue.snapshot, staleCatalogue);

			player.media.nextFromQueue();
			expect(currentTrack(player.queue.snapshot)?.id).toBe('vis-1');
			const afterPlayCopy = createLibraryQueuePersistence().restore(storage, createQueue([]), staleCatalogue);
			expect(afterPlayCopy?.tracks[1]?.artistMbid).toBe(ARTIST);
			expect(isQueueTrackBlocked(afterPlayCopy!.tracks[1]!)).toBe(true);

			const navPlayer = await loadRealPlayer(HIDE_NONE, [staleSameIdItems[1]!, staleSameIdItems[0]!]);
			try {
				await enqueueTracks(navPlayer as never, [source.own(sameIdAlbumSong)]);
				navPlayer.media.nextFromQueue();
				expect(currentTrack(navPlayer.queue.snapshot)?.id).toBe('cur-1');
				navPlayer.media.previousFromTransport();
				expect(currentTrack(navPlayer.queue.snapshot)?.id).toBe(RECORDING);
				expect(navPlayer.queue.snapshot.tracks[0]?.streamUrl).toBe(`/audio/${RECORDING}`);
				expect(JSON.parse(serializeQueue(navPlayer.queue.snapshot))).toMatchObject({
					identities: { [RECORDING]: { artistMbid: ARTIST, artistName: 'Lead' } }
				});
			} finally {
				navPlayer.destroy();
			}
		} finally {
			player.destroy();
		}
	});

	it('one Show this song click clears both play-UUID and recording-UUID hide rows and lets Previous return', async () => {
		const calls: { url: string; method: string }[] = [];
		const player = await loadRealPlayer(HIDE_BOTH_IDS, [libraryItems[2]!, libraryItems[1]!]);
		try {
			await enqueueTracks(player as never, [source.own(catalogueSong)]);
			const enriched = currentTrack(player.queue.snapshot)!;
			expect(enriched.id).toBe(PLAY_ID);
			expect(enriched.recordingMbid).toBe(RECORDING);
			expect(isQueueTrackBlocked(enriched)).toBe(true);

			fetchMock.mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
				calls.push({ url: String(input), method: init?.method ?? 'GET' });
				return Response.json({ hidden: false });
			});

			const showButton = queueTrackMenuActions(enriched, { title: 'Library Copy', artist: 'Lead', artistMbid: ARTIST })
				.find((action) => action.label === 'Show this song');
			expect(showButton).toBeDefined();
			showButton!.run();

			expect(isQueueTrackBlocked(enriched)).toBe(false);
			expect(queueTrackMenuActions(enriched, { title: 'Library Copy', artist: 'Lead', artistMbid: ARTIST })
				.map((action) => action.label)).toEqual(['Hide this song', 'Don’t play this artist']);
			await vi.waitFor(() => expect(calls).toEqual([
				{ url: `https://api.example.test/v1/me/hidden/tracks/${RECORDING}`, method: 'DELETE' },
				{ url: `https://api.example.test/v1/me/hidden/tracks/${PLAY_ID}`, method: 'DELETE' }
			]));

			player.media.nextFromQueue();
			expect(currentTrack(player.queue.snapshot)?.id).toBe('vis-1');
			player.media.previousFromTransport();
			expect(currentTrack(player.queue.snapshot)?.id).toBe(PLAY_ID);
		} finally {
			player.destroy();
		}
	});

	it('album song queued first keeps blocked artist across reload against an artist-less Library row', async () => {
		const sameIdAlbumSong: CatalogueTrack = { ...catalogueSong, track_id: undefined };
		const staleSameIdItems: LibraryItem[] = [
			{ id: 'cur-1', title: 'Opening Track', artist: 'Opener' },
			{ id: RECORDING, title: 'Library Copy', artist: 'Lead & Guest' },
			{ id: 'vis-1', title: 'Visible Next', artist: 'Open Band' }
		];
		const store = new Map<string, string>([[LIBRARY_AUTH_CONTEXT_KEY, 'ctx-album-first']]);
		const storage: SnapshotStorage = {
			getItem: (key) => store.get(key) ?? null,
			setItem: (key, value) => { store.set(key, value); },
			removeItem: (key) => { store.delete(key); }
		};
		const staleCatalogue = () => rowsFromLibrary(staleSameIdItems).map(queuedRow);
		const player = await loadRealPlayer(HIDE_ARTIST, [staleSameIdItems[0]!]);
		try {
			const persistence = createLibraryQueuePersistence();
			persistence.restore(storage, player.queue.snapshot, staleCatalogue);
			await enqueueTracks(player as never, [source.own(sameIdAlbumSong)]);
			await addRowsToQueue(player as never, rowsFromLibrary(source.ownAll([staleSameIdItems[2]!])));
			persistence.save(player.queue.snapshot);

			const restored = createLibraryQueuePersistence().restore(storage, createQueue([]), staleCatalogue);
			expect(restored?.tracks.map((track) => track.id)).toEqual(['cur-1', RECORDING, 'vis-1']);
			expect(restored?.tracks[1]?.artistMbid).toBe(ARTIST);
			expect(isQueueTrackBlocked(restored!.tracks[1]!)).toBe(true);
			const ended = naturalEndPolicy(restored!, {
				repeat: 'off', radioActive: false, continueRadio: false, playing: true, validEnd: true, sleepComplete: false,
				skip: isQueueTrackBlocked
			});
			expect(currentTrack(ended.queue)?.id).toBe('vis-1');
		} finally {
			player.destroy();
		}
	});
});
