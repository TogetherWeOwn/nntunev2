import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import type { AccountSession } from '../auth-fence.js';

vi.mock('$app/env/public', () => ({ PUBLIC_API_BASE_URL: 'https://api.example.test' }));

/** The browser: who is signed in, and whether this page has heard of it. */
const browser = vi.hoisted(() => ({ signedIn: undefined as unknown as { name: string; controller: AbortController; session: unknown }, clears: new Set<() => void>() }));
const signIn = (name: string, heard = true) => {
	const before = browser.signedIn as typeof browser.signedIn | undefined;
	const controller = new AbortController();
	const isCurrent = () => browser.signedIn.controller === controller;
	browser.signedIn = { name, controller, session: { generation: name, signal: controller.signal, isCurrent, run: async <T>(work: () => T) => (isCurrent() ? work() : undefined) } satisfies AccountSession };
	if (before && heard) for (const clear of browser.clears) clear();
};
vi.mock('../auth-fence.js', async (original) => ({
	...(await original<typeof import('../auth-fence.js')>()),
	signInSettled: async () => {},
	heldAccountSession: () => browser.signedIn.session,
	currentListener: () => browser.signedIn.session,
	captureAuthFence: async () => browser.signedIn.session,
	observeAccountSession: (clear: () => void) => {
		browser.clears.add(clear);
		return { prepare() {}, capture: async () => browser.signedIn.session, dispose() {} };
	}
}));

const ID = (n: number) => `aaaaaaaa-0000-4000-8000-00000000000${n}`;
let sent: string[], first: PromiseWithResolvers<Response>, said: string[];
const failed = () => new Response('{}', { status: 500 });
beforeEach(async () => {
	vi.resetModules();
	browser.clears.clear();
	Reflect.deleteProperty(browser, 'signedIn');
	signIn('A');
	sent = [];
	said = [];
	first = Promise.withResolvers();
	vi.stubGlobal('fetch', vi.fn(async (_: string, init?: RequestInit) => {
		if (init?.method === 'GET') return Response.json({ tracks: [], artists: [] });
		sent.push(`${browser.signedIn.name} ${init?.method}`);
		return sent.length === 1 ? first.promise : Response.json({ ...(await import('../api/client.js')).DEFAULT_MEMBER_SETTINGS });
	}));
	(await import('../shell/toasts.js')).onToasts((toasts) => { said = toasts.map(({ message }) => message); });
});
afterEach(() => vi.unstubAllGlobals());

const stores = {
	'a hidden song': async () => {
		const { hidden } = await import('./hidden.svelte.js');
		return { press: (n: number) => hidden.hideTrack(ID(n) as never, `Song ${n}`, 'Artist'), shows: (n: number) => hidden.isTrackHidden({ recordingMbid: ID(n) as never }) };
	},
	'a blocked artist': async () => {
		const { hidden } = await import('./hidden.svelte.js');
		return { press: (n: number) => hidden.hideArtist(ID(n), `Artist ${n}`), shows: (n: number) => hidden.isArtistHidden({ artistMbid: ID(n) }) };
	},
	'a song left out of the taste profile': async () => {
		const { tasteExclusions } = await import('./taste-exclusions.svelte.js');
		return { press: (n: number) => tasteExclusions.set('track', ID(n), true), shows: (n: number) => tasteExclusions.has('track', ID(n)) };
	},
	'an account setting': async () => {
		const { memberSettings } = await import('./member-settings.svelte.js');
		const keys = ['mono_audio', 'email_news', 'email_new_music'] as const;
		return { press: (n: number) => memberSettings.update({ [keys[n - 1]!]: true }).then(() => true, () => false), shows: (n: number) => memberSettings.value[keys[n - 1]!] };
	}
};

describe.each(Object.entries(stores))('%s', (_, open) => {
	it.each([true, false])('is never saved for someone who signed in while it waited for the save before it (the page heard of them: %s)', async (heard) => {
		const { press, shows } = await open();
		const presses = [press(1), press(2)];
		await vi.waitFor(() => expect(sent).toEqual(['A PUT']));
		signIn('B', heard);
		first.resolve(Response.json({}));
		await Promise.all(presses);
		expect(sent).toEqual(['A PUT']);
		expect(shows(2)).toBe(false);
		await new Promise((resolve) => setTimeout(resolve));
		expect(said).toEqual([]);
	});

	it('of the next listener is saved at once, and an earlier listener’s failure does not touch it', async () => {
		const { press, shows } = await open();
		const before = [press(1), press(2)];
		await vi.waitFor(() => expect(sent).toEqual(['A PUT']));
		signIn('B');
		const own = press(1);
		await vi.waitFor(() => expect(sent).toEqual(['A PUT', 'B PUT']));
		await own;
		first.resolve(failed());
		await Promise.all(before);
		expect(sent).toEqual(['A PUT', 'B PUT']);
		expect(shows(1)).toBe(true);
		expect(shows(2)).toBe(false);
	});

	it('pressed quickly after others of the same listener is sent in order, and one that fails takes back only itself', async () => {
		const { press, shows } = await open();
		const presses = [press(1), press(2), press(3)];
		await vi.waitFor(() => expect(sent).toEqual(['A PUT']));
		first.resolve(failed());
		expect(await Promise.all(presses)).toEqual([false, true, true]);
		expect(sent).toEqual(['A PUT', 'A PUT', 'A PUT']);
		expect([1, 2, 3].map(shows)).toEqual([false, true, true]);
	});
});
