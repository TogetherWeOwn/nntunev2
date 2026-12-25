import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const account = vi.hoisted(() => ({ clear: () => {} }));
vi.mock('../auth-fence.js', () => ({
	signInSettled: async () => {},
	observeAccountSession: (clear: () => void) => {
		account.clear = clear;
		const owner = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async (work: () => unknown) => work() };
		return { prepare() {}, capture: async () => owner, dispose() {} };
	}
}));

const SONG = 'aaaaaaaa-0000-4000-8000-000000000001';
const ARTIST = 'bbbbbbbb-0000-4000-8000-000000000002';
const fetchMock = vi.fn();
beforeEach(() => {
	vi.resetModules();
	fetchMock.mockReset();
	vi.stubGlobal('fetch', fetchMock);
});
afterEach(() => vi.unstubAllGlobals());

const store = async () => (await import('./hidden.svelte.js')).hidden;
const list = (body = { tracks: [{ id: SONG, title: 'Time', artist: 'Pink Floyd' }], artists: [] as { id: string; name: string }[] }) => Response.json(body);

it('blocks a hidden song and every song by a blocked artist, and nothing else', async () => {
	const hidden = await store();
	fetchMock.mockResolvedValue(list({ tracks: [{ id: SONG, title: 'Time', artist: 'Pink Floyd' }], artists: [{ id: ARTIST, name: 'Pink Floyd' }] }));
	await hidden.load();
	expect(hidden.isBlocked({ recordingMbid: SONG.toUpperCase() })).toBe(true);
	expect(hidden.isBlocked({ recordingMbid: 'other', artistMbid: ARTIST })).toBe(true);
	expect(hidden.isBlocked({ recordingMbid: 'other', artistMbid: 'someone-else' })).toBe(false);
	expect(hidden.isBlocked({})).toBe(false);
});

it('hides at once, saves, and puts the song back when saving fails', async () => {
	const hidden = await store();
	fetchMock.mockResolvedValueOnce(list({ tracks: [], artists: [] }));
	await hidden.load();
	fetchMock.mockImplementationOnce(async () => {
		expect(hidden.isTrackHidden({ recordingMbid: SONG })).toBe(true);
		return Response.json({ hidden: true });
	});
	expect(await hidden.hideTrack(SONG, 'Time', 'Pink Floyd')).toBe(true);
	expect(fetchMock).toHaveBeenLastCalledWith(`https://api.example.test/v1/me/hidden/tracks/${SONG}`, expect.objectContaining({ method: 'PUT', body: '{"title":"Time","artist":"Pink Floyd"}' }));
	fetchMock.mockResolvedValueOnce(new Response('{}', { status: 500 }));
	expect(await hidden.unhideTrack(SONG)).toBe(false);
	expect(hidden.isTrackHidden({ recordingMbid: SONG })).toBe(true);
	fetchMock.mockResolvedValueOnce(new Response('{}', { status: 500 }));
	expect(await hidden.hideArtist(ARTIST, 'Pink Floyd')).toBe(false);
	expect(hidden.isArtistHidden({ artistMbid: ARTIST })).toBe(false);
});

it('forgets the list when the account changes', async () => {
	const hidden = await store();
	fetchMock.mockResolvedValueOnce(list());
	await hidden.load();
	account.clear();
	expect(hidden.tracks).toEqual([]);
	expect(hidden.loaded).toBe(false);
});

it('offers only the menu entries it can act on', async () => {
	const { hiddenMenuActions } = await import('./hidden.svelte.js');
	expect(hiddenMenuActions({ recordingMbid: SONG, title: 'Time', artist: 'Pink Floyd', artistMbid: ARTIST }).map((a) => a.label))
		.toEqual(['Hide this song', 'Don’t play this artist']);
	expect(hiddenMenuActions({ recordingMbid: 'track-1', title: 'Time', artist: 'Pink Floyd' })).toEqual([]);
});

it('skips an unresolved credit only while artists are hidden and still checks the recording', async () => {
	const { hidden, isQueueTrackBlocked } = await import('./hidden.svelte.js');
	const song = { id: SONG, title: 'Time', artist: 'Pink Floyd', streamUrl: '', creditStatus: 'unverified' as const };
	fetchMock.mockResolvedValueOnce(list({ tracks: [], artists: [] }));
	await hidden.load();
	expect(isQueueTrackBlocked(song)).toBe(false);
	expect(isQueueTrackBlocked({ ...song, creditStatus: 'denied' })).toBe(true);
	fetchMock.mockResolvedValueOnce(Response.json({ hidden: true }));
	await hidden.hideArtist(ARTIST, 'Pink Floyd');
	expect(isQueueTrackBlocked(song)).toBe(true);
	expect(isQueueTrackBlocked({ ...song, artistMbid: 'another artist' })).toBe(false);
	expect(isQueueTrackBlocked({ ...song, artistMbid: ARTIST })).toBe(true);
	fetchMock.mockResolvedValueOnce(Response.json({}));
	await hidden.unhideArtist(ARTIST);
	expect(isQueueTrackBlocked(song)).toBe(false);
	fetchMock.mockResolvedValueOnce(Response.json({ hidden: true }));
	await hidden.hideTrack(SONG, song.title, song.artist);
	expect(isQueueTrackBlocked(song)).toBe(true);
});
