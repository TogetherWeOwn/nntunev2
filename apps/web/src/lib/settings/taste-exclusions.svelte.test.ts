import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
vi.mock('../shell/toasts.js', async (original) => ({ ...(await original<object>()), pushToast: vi.fn() }));
vi.mock('../auth-fence.js', async (original) => ({
	...(await original<typeof import('../auth-fence.js')>()),
	observeAccountSession: () => {
		const owner = { generation: 'g', signal: new AbortController().signal, isCurrent: () => true, run: async (work: () => unknown) => work() };
		return { prepare() {}, capture: async () => owner, dispose() {} };
	}
}));

const fetchMock = vi.fn();
beforeEach(() => {
	vi.resetModules();
	fetchMock.mockReset();
	vi.stubGlobal('fetch', fetchMock);
});
afterEach(() => vi.unstubAllGlobals());

const store = async () => (await import('./taste-exclusions.svelte.js')).tasteExclusions;
const items = (...rows: [string, string][]) => Response.json({ items: rows.map(([kind, target_id]) => ({ kind, target_id, created_at: 1 })) });

it('reads the exclusions once and applies a change at once', async () => {
	const taste = await store();
	fetchMock.mockResolvedValueOnce(items(['playlist', 'p1']));
	await taste.load();
	await taste.load();
	expect(taste).toMatchObject({ loaded: true });
	expect(taste.has('playlist', 'p1')).toBe(true);
	expect(taste.has('track', 'p1')).toBe(false);
	fetchMock.mockImplementationOnce(async () => {
		expect(taste.has('track', 't1')).toBe(true);
		return Response.json({ kind: 'track', target_id: 't1', created_at: 2 });
	});
	expect(await taste.set('track', 't1', true)).toBe(true);
	expect(fetchMock).toHaveBeenCalledTimes(2);
});

it('puts the state back and says so when saving fails', async () => {
	const taste = await store();
	fetchMock.mockResolvedValueOnce(items());
	await taste.load();
	fetchMock.mockResolvedValueOnce(new Response('{}', { status: 500 }));
	expect(await taste.set('playlist', 'p1', true)).toBe(false);
	expect(taste.has('playlist', 'p1')).toBe(false);
	const { pushToast } = await import('../shell/toasts.js');
	expect(pushToast).toHaveBeenLastCalledWith('We couldn’t update your taste profile. Try again.');
});

it('drops a change still waiting its turn when the member who asked has gone', async () => {
	const taste = await store();
	fetchMock.mockResolvedValueOnce(items());
	await taste.load();
	const first = Promise.withResolvers<Response>();
	fetchMock.mockReturnValueOnce(first.promise);
	let current = true;
	const asker = { signal: new AbortController().signal, isCurrent: () => current, run: async (work: () => unknown) => (current ? work() : undefined) } as never;
	const changes = [taste.set('track', 't1', true, asker), taste.set('track', 't2', true, asker)];
	await vi.waitFor(() => expect(fetchMock).toHaveBeenCalledTimes(2));
	current = false;
	first.resolve(Response.json({}));
	await Promise.all(changes);
	expect(fetchMock).toHaveBeenCalledTimes(2);
	expect(taste.has('track', 't2')).toBe(false);
});

it('stays unloaded for a signed-out visitor', async () => {
	const taste = await store();
	fetchMock.mockResolvedValueOnce(new Response('{}', { status: 401 }));
	await taste.load();
	expect(taste.loaded).toBe(false);
});
