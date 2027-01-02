import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const account = vi.hoisted(() => ({ clear: () => {} }));
vi.mock('../auth-fence.js', async (original) => ({
	...(await original<typeof import('../auth-fence.js')>()),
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

it('drops a hide still waiting its turn when the member who asked has gone', async () => {
	const { hidden, hiddenMenuActions } = await import('./hidden.svelte.js');
	fetchMock.mockResolvedValueOnce(list({ tracks: [], artists: [] }));
	await hidden.load();
	const first = Promise.withResolvers<Response>();
	fetchMock.mockReturnValueOnce(first.promise);
	let current = true;
	const asker = { signal: new AbortController().signal, isCurrent: () => current, run: async (work: () => unknown) => (current ? work() : undefined) } as never;
	for (const { run } of hiddenMenuActions({ recordingMbid: SONG, title: 'Time', artist: 'Pink Floyd', artistMbid: ARTIST }, asker)) run();
	await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
	current = false;
	first.resolve(Response.json({ hidden: true }));
	await vi.waitFor(() => expect(hidden.isArtistHidden({ artistMbid: ARTIST })).toBe(false));
	expect(fetchMock).toHaveBeenCalledTimes(2);
});

it.each([['says so when a hide from a menu fails', false, ['We couldn’t do that. Try again.']], ['tells the next member nothing of it', true, []]] as const)('%s', async (_, left, told) => {
	const { hidden, hiddenMenuActions } = await import('./hidden.svelte.js');
	const { onToasts } = await import('../shell/toasts.js');
	let said: string[] = [];
	onToasts((toasts) => { said = toasts.map(({ message }) => message); });
	fetchMock.mockResolvedValueOnce(list({ tracks: [], artists: [] }));
	await hidden.load();
	const asker = { signal: new AbortController().signal, isCurrent: () => true, run: async () => { if (left) account.clear(); } } as never;
	hiddenMenuActions({ recordingMbid: SONG, title: 'Time', artist: 'Pink Floyd' }, asker)[0]!.run();
	expect(hidden.isTrackHidden({ recordingMbid: SONG })).toBe(true);
	await vi.waitFor(() => expect(hidden.isTrackHidden({ recordingMbid: SONG })).toBe(false));
	await new Promise((resolve) => setTimeout(resolve));
	expect(said).toEqual(told);
	expect(fetchMock).not.toHaveBeenCalledWith(expect.stringContaining('/v1/me/hidden/'), expect.anything());
});

it('tells an empty list from one that failed or is late, and asks again after a failure', async () => {
	const hidden = await store();
	fetchMock.mockResolvedValueOnce(new Response('{}', { status: 503 }));
	expect(await hidden.known(1_000)).toBe(false);
	const reply = Promise.withResolvers<Response>();
	fetchMock.mockReturnValueOnce(reply.promise);
	expect(await hidden.known(1)).toBe(false);
	reply.resolve(list({ tracks: [], artists: [] }));
	expect(await hidden.known(1_000)).toBe(true);
	expect(fetchMock).toHaveBeenCalledTimes(2);
	account.clear();
	expect(hidden.loaded).toBe(false);
});

it('after a 401 asks again only for a press, and works once the session answers', async () => {
	const hidden = await store();
	fetchMock.mockImplementation(async () => new Response('{}', { status: 401 }));
	await hidden.load();
	await hidden.load();
	expect(fetchMock).toHaveBeenCalledTimes(1);
	expect(await hidden.known(1_000)).toBe(false);
	expect(hidden.signedOut).toBe(true);
	await hidden.load();
	expect(fetchMock).toHaveBeenCalledTimes(2);
	fetchMock.mockImplementation(async () => list());
	expect(await hidden.known(1_000)).toBe(true);
	expect(hidden.signedOut).toBe(false);
	expect(hidden.isTrackHidden({ recordingMbid: SONG })).toBe(true);
});

it('forgets a 401 when the account changes', async () => {
	const hidden = await store();
	fetchMock.mockResolvedValueOnce(new Response('{}', { status: 401 }));
	expect(await hidden.known(1_000)).toBe(false);
	account.clear();
	expect(hidden.signedOut).toBe(false);
	expect(hidden.tracks).toEqual([]);
	fetchMock.mockResolvedValueOnce(list({ tracks: [], artists: [] }));
	await vi.waitFor(() => expect(hidden.loaded).toBe(true));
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

it('skips a song whose artist nobody has named yet only while an artist is hidden, and still checks the recording', async () => {
	const { hidden, isQueueTrackBlocked } = await import('./hidden.svelte.js');
	const song = { id: SONG, title: 'Time', artist: 'Pink Floyd', streamUrl: '', artistUnknown: true as const };
	fetchMock.mockResolvedValueOnce(list({ tracks: [], artists: [] }));
	await hidden.load();
	expect(isQueueTrackBlocked(song)).toBe(false);
	fetchMock.mockResolvedValueOnce(Response.json({ hidden: true }));
	await hidden.hideArtist(ARTIST, 'Pink Floyd');
	expect(isQueueTrackBlocked(song)).toBe(true);
	expect(isQueueTrackBlocked({ ...song, artistUnknown: undefined, artistMbid: 'another artist' })).toBe(false);
	expect(isQueueTrackBlocked({ ...song, artistUnknown: undefined, artistMbid: ARTIST })).toBe(true);
	fetchMock.mockResolvedValueOnce(Response.json({}));
	await hidden.unhideArtist(ARTIST);
	expect(isQueueTrackBlocked(song)).toBe(false);
	fetchMock.mockResolvedValueOnce(Response.json({ hidden: true }));
	await hidden.hideTrack(SONG, song.title, song.artist);
	expect(isQueueTrackBlocked(song)).toBe(true);
});

it('lets Next proceed after a failed lookup or timeout without marking the list loaded', async () => {
	const hidden = await store();
	fetchMock.mockResolvedValueOnce(new Response(null, { status: 404 })).mockReturnValue(new Promise(() => {}));
	expect(await hidden.waitForNext(1_000)).toBe(true);
	expect(hidden.loaded).toBe(false);
	expect(await hidden.waitForNext(1)).toBe(true);
	expect(hidden.loaded).toBe(false);
});

it('drops Next when the listener changes during the lookup', async () => {
	const hidden = await store();
	fetchMock.mockReturnValue(new Promise(() => {}));
	const next = hidden.waitForNext(10);
	account.clear();
	expect(await next).toBe(false);
});
