import { afterEach, beforeEach, expect, it, vi } from 'vitest';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));
const account = vi.hoisted(() => ({
	controller: new AbortController(),
	generation: 'g1',
	switchAccount() {
		this.controller.abort();
		this.controller = new AbortController();
		this.generation = `${this.generation}+`;
	}
}));
vi.mock('../auth-fence.js', () => ({
	signInSettled: async () => {},
	subscribeAuthFenceInvalidation: () => {},
	captureAuthFence: async () => {
		const controller = account.controller;
		return {
			generation: account.generation,
			signal: controller.signal,
			isCurrent: () => !controller.signal.aborted,
			run: async (work: () => unknown) => (controller.signal.aborted ? undefined : work())
		};
	}
}));

const fetchMock = vi.fn();
beforeEach(() => {
	vi.resetModules();
	fetchMock.mockReset();
	vi.stubGlobal('fetch', fetchMock);
});
afterEach(() => vi.unstubAllGlobals());

const store = async () => (await import('./catalogue-visibility.svelte.js')).catalogueVisibility;
const reply = (show_unavailable: boolean) => Response.json({ show_unavailable });

it('shows everything until the saved choice says otherwise, and reads it once per account', async () => {
	const visibility = await store();
	expect(visibility.showUnavailable).toBe(true);
	fetchMock.mockResolvedValue(reply(false));
	expect(await visibility.playableOnly()).toBe(true);
	expect(await visibility.playableOnly()).toBe(true);
	expect(visibility).toMatchObject({ showUnavailable: false, loaded: true, version: 1 });
	expect(fetchMock).toHaveBeenCalledExactlyOnceWith('https://api.example.test/v1/me/settings', expect.objectContaining({ method: 'GET' }));
});

it('falls back to showing everything when the read fails, and tries again next time', async () => {
	const visibility = await store();
	fetchMock.mockResolvedValueOnce(new Response('{}', { status: 500 })).mockResolvedValueOnce(reply(false));
	expect(await visibility.playableOnly()).toBe(false);
	expect(visibility.loaded).toBe(false);
	expect(await visibility.playableOnly()).toBe(true);
	expect(fetchMock).toHaveBeenCalledTimes(2);
});

it('applies a change at once, saves it, and puts it back when saving fails', async () => {
	const visibility = await store();
	fetchMock.mockResolvedValueOnce(reply(true));
	await visibility.playableOnly();
	fetchMock.mockImplementationOnce(async () => {
		expect(visibility.showUnavailable).toBe(false);
		return reply(false);
	});
	expect(await visibility.set(false)).toBe(true);
	expect(await visibility.playableOnly()).toBe(true);
	expect(fetchMock).toHaveBeenLastCalledWith('https://api.example.test/v1/me/settings', expect.objectContaining({ method: 'PUT', body: '{"show_unavailable":false}' }));
	fetchMock.mockResolvedValueOnce(new Response('{}', { status: 500 }));
	const before = visibility.version;
	expect(await visibility.set(true)).toBe(false);
	expect(visibility).toMatchObject({ showUnavailable: false, version: before + 2 });
});

it('forgets the choice when the account changes', async () => {
	const visibility = await store();
	fetchMock.mockResolvedValueOnce(reply(false));
	expect(await visibility.playableOnly()).toBe(true);
	expect(visibility).toMatchObject({ showUnavailable: false, loaded: true });
	account.switchAccount();
	expect(visibility).toMatchObject({ showUnavailable: true, loaded: false });
	fetchMock.mockResolvedValueOnce(reply(true));
	expect(await visibility.playableOnly()).toBe(false);
	expect(visibility).toMatchObject({ showUnavailable: true, loaded: true });
	expect(fetchMock).toHaveBeenCalledTimes(2);
	for (const [url, init] of fetchMock.mock.calls) {
		expect(url).toBe('https://api.example.test/v1/me/settings');
		expect(init).toEqual(expect.objectContaining({ method: 'GET' }));
		expect(init.body).toBeUndefined();
	}
});

it('saves quick changes in order so the last click is the one kept', async () => {
	const visibility = await store();
	fetchMock.mockResolvedValueOnce(reply(true));
	await visibility.playableOnly();
	const bodies: string[] = [];
	fetchMock.mockImplementation(async (_url: string, init: RequestInit) => {
		bodies.push(String(init.body));
		await new Promise((resolve) => setTimeout(resolve, bodies.length === 1 ? 20 : 0));
		return reply(false);
	});
	await Promise.all([visibility.set(false), visibility.set(true)]);
	expect(bodies).toEqual(['{"show_unavailable":false}', '{"show_unavailable":true}']);
	expect(visibility.showUnavailable).toBe(true);
});

it('goes back to the last saved value when two quick saves both fail', async () => {
	const visibility = await store();
	fetchMock.mockResolvedValueOnce(reply(true));
	await visibility.playableOnly();
	fetchMock.mockResolvedValue(new Response('{}', { status: 500 }));
	await Promise.all([visibility.set(false), visibility.set(true)]);
	expect(visibility.showUnavailable).toBe(true);
});
