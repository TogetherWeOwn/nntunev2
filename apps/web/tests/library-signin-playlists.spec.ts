import { expect, firefox, test, type Browser, type Page } from '@playwright/test';
import { AUTH_GENERATION_KEY, AUTH_LOCK, PENDING_PREFIX } from '../src/lib/auth-fence.js';
import { PlaylistApi } from './fixtures/playlist-mocks.js';

const BINDING_A = `${'A'.repeat(42)}A`;
const BINDING_B = `${'B'.repeat(42)}A`;

const launchFirefox = () =>
	firefox.launch({
		env: {
			...process.env,
			...(process.getuid?.() === 0 ? { HOME: '/root' } : {})
		}
	});

async function wireMemberApi(
	page: Page,
	opts: {
		email: string;
		binding: string;
		folders?: { id: string; name: string }[];
		playlists?: { id: string; name: string; folder_id?: string | null }[];
		delays?: Partial<Record<'magicFinish' | 'playlists', number>>;
		failPlaylistsStatus?: number;
		failPlaylistsHeaders?: Record<string, string>;
		onPlaylists?: () => void;
	}
) {
	const calls: string[] = [];
	const delay = async (ms?: number) => {
		if (ms && ms > 0) await new Promise((resolve) => setTimeout(resolve, ms));
	};

	await page.route('**/v1/auth/magic/finish', async (route) => {
		calls.push('POST /v1/auth/magic/finish');
		await delay(opts.delays?.magicFinish);
		await route.fulfill({ json: { ok: true, email: opts.email } });
	});
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: opts.binding } }));
	await page.route('**/v1/me/likes', (route) => route.fulfill({ json: { session_binding: opts.binding, items: [] } }));
	await page.route('**/v1/me/settings', (route) => route.fulfill({
		json: {
			show_unavailable: true,
			tailored_recommendations: true,
			streaming_quality: 'auto',
			mono_audio: false,
			country: null,
			birthday: null,
			gender: null,
			email_news: false,
			email_new_music: false,
			autoplay: true
		}
	}));
	await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: [] } }));
	await page.route('**/v1/me/library', (route) => route.fulfill({ json: { items: [] } }));

	if (opts.failPlaylistsStatus) {
		await page.route('**/v1/me/playlists', async (route) => {
			calls.push('GET /v1/me/playlists');
			opts.onPlaylists?.();
			await delay(opts.delays?.playlists);
			await route.fulfill({
				status: opts.failPlaylistsStatus,
				headers: opts.failPlaylistsHeaders,
				json: { code: opts.failPlaylistsStatus === 401 ? 'unauthorized' : 'internal', message: 'failed' }
			});
		});
		return calls;
	}

	const api = new PlaylistApi({
		folders: opts.folders ?? [],
		playlists: opts.playlists ?? []
	});
	await page.route(
		(url) => /^\/v1\/(me\/playlist|public-playlists|playlist-covers)/.test(url.pathname),
		async (route) => {
			const pathname = new URL(route.request().url()).pathname;
			calls.push(`${route.request().method()} ${pathname}`);
			if (pathname === '/v1/me/playlists') {
				opts.onPlaylists?.();
				await delay(opts.delays?.playlists);
			}
			await api.handle(route);
		}
	);
	return calls;
}

let browser: Browser;

test.beforeAll(async () => {
	browser = await launchFirefox();
});

test.afterAll(async () => {
	await browser?.close();
});

test('Firefox waits for an overlapping sign-in lock and loads the member folder instead of showing empty', async ({ baseURL }) => {
	const context = await browser.newContext({ baseURL });
	try {
		const holder = await context.newPage();
		await holder.goto('/login');
		const page = await context.newPage();
		const calls = await wireMemberApi(page, {
			email: 'lock@example.test',
			binding: BINDING_A,
			folders: [{ id: 'f1', name: 'Roadtrips' }],
			playlists: [{ id: 'p1', name: 'Night drive', folder_id: 'f1' }],
			delays: { magicFinish: 150 }
		});
		await page.goto('/auth/magic?token=tok-lock');
		const finishReq = page.waitForRequest('**/v1/auth/magic/finish');
		await page.getByRole('button', { name: /sign in with this link/i }).click();
		await finishReq;
		void holder.evaluate((lockName) => {
			void navigator.locks.request(lockName, () => new Promise((resolve) => setTimeout(resolve, 600)));
		}, AUTH_LOCK);

		await page.waitForURL('**/library');
		await expect(page.getByTestId('library-sidebar').getByText('Create your first playlist')).toHaveCount(0);
		await expect(page.getByRole('main').getByText('Save something to start your library')).toHaveCount(0);
		await expect(page.getByTestId('library-sidebar').getByRole('button', { name: /^Roadtrips/ })).toBeVisible({ timeout: 10_000 });
		await expect(page.getByRole('main').getByRole('button', { name: /^Roadtrips/ })).toBeVisible();
		expect(calls.filter((call) => call === 'GET /v1/me/playlists')).toHaveLength(1);
	} finally {
		await context.close();
	}
});

test('Firefox resyncs when auth generation rotates during capture and reloads on cross-tab account switch', async ({ baseURL }) => {
	const context = await browser.newContext({ baseURL });
	try {
		const page = await context.newPage();
		await page.addInitScript(() => {
			if (location.pathname !== '/library') return;
			const orig = caches.keys.bind(caches);
			let count = 0;
			caches.keys = async () => {
				count++;
				const result = await orig();
				if (count >= 2 && count <= 6) {
					localStorage.setItem('nntune.auth.generation.v1', crypto.randomUUID());
				}
				return result;
			};
		});
		let currentAccount: 'A' | 'B' = 'A';
		let playlistCalls = 0;
		await page.route('**/v1/auth/magic/finish', (route) => route.fulfill({ json: { ok: true, email: 'a@example.test' } }));
		await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: currentAccount === 'A' ? BINDING_A : BINDING_B } }));
		await page.route('**/v1/me/likes', (route) => route.fulfill({ json: { session_binding: currentAccount === 'A' ? BINDING_A : BINDING_B, items: [] } }));
		await page.route('**/v1/me/settings', (route) => route.fulfill({
			json: { show_unavailable: true, tailored_recommendations: true, streaming_quality: 'auto', mono_audio: false, country: null, birthday: null, gender: null, email_news: false, email_new_music: false, autoplay: true }
		}));
		await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: [] } }));
		await page.route('**/v1/me/library', (route) => route.fulfill({ json: { items: [] } }));
		await page.route('**/v1/me/playlists', (route) => {
			playlistCalls++;
			return route.fulfill({
				json: currentAccount === 'A'
					? { folders: [{ id: 'fa', name: 'AlphaFolder' }], playlists: [] }
					: { folders: [{ id: 'fb', name: 'BetaFolder' }], playlists: [] }
			});
		});

		await page.goto('/auth/magic?token=tok-rot');
		await page.getByRole('button', { name: /sign in with this link/i }).click();
		await page.waitForURL('**/library');
		await expect(page.getByTestId('library-sidebar').getByRole('button', { name: /^AlphaFolder/ })).toBeVisible({ timeout: 10_000 });
		const callsAfterFirst = playlistCalls;

		currentAccount = 'B';
		const tab2 = await context.newPage();
		await tab2.goto('/login');
		await tab2.evaluate((key) => localStorage.setItem(key, crypto.randomUUID()), AUTH_GENERATION_KEY);

		await expect(page.getByTestId('library-sidebar').getByRole('button', { name: /^BetaFolder/ })).toBeVisible({ timeout: 10_000 });
		await expect(page.getByRole('main').getByRole('button', { name: /^BetaFolder/ })).toBeVisible();
		expect(playlistCalls).toBeGreaterThan(callsAfterFirst);
	} finally {
		await context.close();
	}
});

test('Firefox reports playlist load failure on slow cache check and recovers on Try again without ever showing empty', async ({ baseURL }) => {
	const context = await browser.newContext({ baseURL });
	try {
		const page = await context.newPage();
		await page.addInitScript(() => {
			if (location.pathname !== '/library') return;
			const orig = caches.keys.bind(caches);
			let firstCallAt: number | undefined;
			caches.keys = () => {
				firstCallAt ??= performance.now();
				const rem = firstCallAt + 700 - performance.now();
				if (rem > 0) return new Promise((resolve) => setTimeout(() => resolve(orig()), rem));
				return orig();
			};
		});
		const calls = await wireMemberApi(page, {
			email: 'cache@example.test',
			binding: BINDING_A,
			folders: [{ id: 'f1', name: 'RecoveredFolder' }]
		});
		await page.goto('/auth/magic?token=tok-cache');
		await page.getByRole('button', { name: /sign in with this link/i }).click();
		await page.waitForURL('**/library');

		await expect(page.getByRole('main').getByRole('alert')).toContainText('Your playlists didn’t load');
		await expect(page.getByTestId('library-sidebar').getByText('Playlists didn’t load')).toBeVisible();
		await expect(page.getByTestId('library-sidebar').getByText('Create your first playlist')).toHaveCount(0);
		await expect(page.getByRole('main').getByText('Save something to start your library')).toHaveCount(0);

		await page.getByRole('main').getByRole('button', { name: 'Try again' }).click();
		await expect(page.getByTestId('library-sidebar').getByRole('button', { name: /^RecoveredFolder/ })).toBeVisible({ timeout: 10_000 });
		await expect(page.getByRole('main').getByRole('button', { name: /^RecoveredFolder/ })).toBeVisible();
		expect(calls.filter((call) => call === 'GET /v1/me/playlists')).toHaveLength(1);
	} finally {
		await context.close();
	}
});

test('Firefox only shows empty library after an empty answer, and reports loading, 500, and 401 honestly', async ({ baseURL }) => {
	const context = await browser.newContext({ baseURL });
	try {
		const page = await context.newPage();
		const gate = Promise.withResolvers<void>();
		let mode: 'hold-empty' | 'error' | 'auth' = 'hold-empty';
		await page.route('**/v1/auth/magic/finish', (route) => route.fulfill({ json: { ok: true, email: 'states@example.test' } }));
		await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: BINDING_A } }));
		await page.route('**/v1/me/likes', (route) => route.fulfill({ json: { session_binding: BINDING_A, items: [] } }));
		await page.route('**/v1/me/settings', (route) => route.fulfill({
			json: { show_unavailable: true, tailored_recommendations: true, streaming_quality: 'auto', mono_audio: false, country: null, birthday: null, gender: null, email_news: false, email_new_music: false, autoplay: true }
		}));
		await page.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: [] } }));
		await page.route('**/v1/me/library', (route) => route.fulfill({ json: { items: [] } }));
		await page.route('**/v1/me/playlists', async (route) => {
			if (mode === 'hold-empty') {
				await gate.promise;
				return route.fulfill({ json: { folders: [], playlists: [] } });
			}
			if (mode === 'error') {
				return route.fulfill({ status: 500, headers: { 'x-request-id': 'abcd1234ef567890' }, json: { code: 'internal', message: 'boom' } });
			}
			return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'no' } });
		});

		await page.goto('/auth/magic?token=tok-states');
		await page.getByRole('button', { name: /sign in with this link/i }).click();
		await page.waitForURL('**/library');

		await expect(page.getByRole('main').getByText('Loading your playlists…')).toBeVisible();
		await expect(page.getByTestId('library-sidebar').getByText('Loading playlists…')).toBeVisible();
		await expect(page.getByTestId('library-sidebar').getByText('Create your first playlist')).toHaveCount(0);
		await expect(page.getByRole('main').getByText('Save something to start your library')).toHaveCount(0);

		gate.resolve();
		await expect(page.getByTestId('library-sidebar').getByText('Create your first playlist')).toBeVisible();
		await expect(page.getByRole('main').getByText('Save something to start your library')).toBeVisible();

		mode = 'error';
		await page.reload();
		await expect(page.getByRole('main').getByRole('alert')).toContainText('Your playlists didn’t load');
		await expect(page.getByRole('main').getByText('abcd1234ef567890')).toBeVisible();
		await expect(page.getByRole('main').getByText('Save something to start your library')).toHaveCount(0);

		mode = 'auth';
		await page.getByRole('main').getByRole('button', { name: 'Try again' }).click();
		await expect(page.getByRole('main').getByText('Sign in to see your playlists.')).toBeVisible();
		await expect(page.getByRole('main').getByRole('alert')).toHaveCount(0);
		await expect(page.getByRole('main').getByRole('link', { name: 'Sign in' })).toHaveAttribute('href', '/login');
	} finally {
		await context.close();
	}
});

for (const [label, delay, pending] of [
	['responsive Cache Storage', 0, false],
	['slow Cache Storage', 700, false],
	['a pending sign-in in slow Cache Storage', 700, true]
] as const) {
	test(`Firefox opens a playlist only for a verified session with ${label}`, async ({ baseURL }) => {
		const context = await browser.newContext({ baseURL });
		try {
			const page = await context.newPage();
			const calls = await wireMemberApi(page, {
				email: 'cache@example.test',
				binding: BINDING_A,
				playlists: [{ id: 'road', name: 'Road trip' }]
			});
			const marker = pending ? `${PENDING_PREFIX}unlocked.test` : undefined;
			await page.addInitScript(({ delay, key, marker }) => {
				if (location.pathname !== '/playlist/road') return;
				localStorage.setItem(key, crypto.randomUUID());
				const receipt = marker && caches.open(marker);
				const keys = caches.keys.bind(caches);
				caches.keys = async () => {
					if (delay) await new Promise((resolve) => setTimeout(resolve, delay));
					await receipt;
					return keys();
				};
			}, { delay, key: AUTH_GENERATION_KEY, marker });
			await page.goto('/playlist/road');
			const heading = page.getByRole('heading', { name: 'Road trip', exact: true });
			if (marker) {
				await expect(page.getByText(/The playlist didn’t load/)).toBeVisible({ timeout: 12_000 });
				await expect(heading).toHaveCount(0);
				expect(calls).not.toContain('GET /v1/me/playlists/road');
				await page.evaluate((name) => caches.delete(name), marker);
				await page.getByRole('button', { name: 'Try again' }).click();
			}
			await expect(heading).toBeVisible({ timeout: 12_000 });
			expect(calls).toContain('GET /v1/me/playlists/road');
		} finally {
			await context.close();
		}
	});
}
