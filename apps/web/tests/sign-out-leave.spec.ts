import { mkdtempSync, rmSync } from 'node:fs';
import http from 'node:http';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { chromium, expect, firefox, webkit, test as base, type BrowserContext, type Page, type Route } from '@playwright/test';
import { tracks } from './fixtures/catalogue-mocks.js';
import { PlaylistApi } from './fixtures/playlist-mocks.js';

/**
 * A real server for the site and a made-up API, so that a request counts only once it has left the browser.
 * Playwright's own routes would hold a request that a page sends as it closes.
 */
class Site {
	api = new PlaylistApi({ playlists: [{ id: 'road', name: 'Road trip', track_mbids: tracks.slice(0, 5).map(({ mbid }) => mbid) }] });
	/** Who is still signed in, and every sign-out with who it was for. */
	signedIn = new Set(['A', 'B']);
	outs: string[] = [];
	signOutRequests = 0;
	/** How long an edit waits for its answer. */
	slow = 0;
	/** How long a sign-out response is held back (still sending Set-Cookie clear when it returns). */
	logoutSlow = 0;
	/** How long the server processes sign-out before invalidating the session. */
	logoutProcessSlow = 0;
	/** Non-zero HTTP status returned by sign-out endpoints without ending the session. */
	logoutFailStatus = 0;
	/** Drop sign-out sockets before recording them (simulates shutdown cutting off an in-flight worker request). */
	dropLogout = false;
	/** How long /elsewhere waits before sending response headers. */
	elsewhereSlow = 0;
	/** How long /sign-out-sw.js waits before answering. */
	swSlow = 0;
	/** Non-zero HTTP status returned by /v1/auth/magic/finish without setting a cookie. */
	magicFailStatus = 0;
	/** User id signed in by /v1/auth/magic/finish when magicFailStatus is 0. */
	magicUser = 'B';
	/** How long /v1/me/likes/session waits before answering. */
	likesSessionSlow = 0;
	/** Non-zero HTTP status returned by /v1/me/likes/session. */
	likesSessionFailStatus = 0;
	/** Uniform delay applied to every /v1/* and /api/library response. */
	allApiSlow = 0;
	origin = '';
	elsewhere = '';
	private upstreamHost = '127.0.0.1';
	private upstreamPort = 4173;
	private timers = new Set<ReturnType<typeof setTimeout>>();
	private editGate: { wait: Promise<void>; release: () => void } | null = null;
	private logoutGate: { markStarted: () => void; wait: Promise<void>; release: () => void } | null = null;
	private server = http.createServer((req, res) => void this.answer(req, res).catch(() => res.destroy()));

	private async findUpstream(port: number) {
		for (const host of ['127.0.0.1', '::1']) {
			const ok = await new Promise<boolean>((resolve) => {
				const req = http.request({ host, port, method: 'HEAD', path: '/login', timeout: 2000 }, (res) => {
					res.resume();
					resolve(true);
				});
				req.on('timeout', () => { req.destroy(); resolve(false); });
				req.on('error', () => resolve(false));
				req.end();
			});
			if (ok) return host;
		}
		throw new Error(`Preview server did not answer on 127.0.0.1 or ::1 port ${port}`);
	}

	async open(baseURL?: string) {
		this.upstreamPort = Number(new URL(baseURL ?? 'http://localhost:4173').port) || 4173;
		this.upstreamHost = await this.findUpstream(this.upstreamPort);
		await new Promise<void>((ready) => this.server.listen(0, ready));
		const { port } = this.server.address() as { port: number };
		this.origin = `http://localhost:${port}`;
		this.elsewhere = `http://127.0.0.1:${port}/elsewhere`;
		return this;
	}
	holdLogout() {
		let markStarted = () => {};
		let release = () => {};
		const started = new Promise<void>((resolve) => (markStarted = resolve));
		const wait = new Promise<void>((resolve) => (release = resolve));
		const gate = {
			markStarted,
			wait,
			release: () => {
				release();
				if (this.logoutGate === gate) this.logoutGate = null;
			}
		};
		this.logoutGate = gate;
		return { started, release: gate.release };
	}
	/** Edits wait for `release` first, and only then for `slow`, however long the page takes to get to the button. */
	holdEdits() {
		let release = () => {};
		this.editGate = { wait: new Promise<void>((resolve) => (release = resolve)), release };
		return release;
	}
	close() {
		this.editGate?.release();
		this.logoutGate?.release();
		for (const timer of this.timers) clearTimeout(timer);
		this.timers.clear();
		this.server.closeAllConnections();
		this.server.close();
	}
	songs = () => this.api.playlists.get('road')!.track_mbids.length;
	private delay(ms: number) {
		return new Promise<void>((done) => {
			const timer = setTimeout(() => { this.timers.delete(timer); done(); }, ms);
			timer.unref?.();
			this.timers.add(timer);
		});
	}

	private async answer(req: http.IncomingMessage, res: http.ServerResponse) {
		const { pathname } = new URL(req.url!, this.origin), method = req.method!, parts: Buffer[] = [];
		for await (const part of req) parts.push(part as Buffer);
		const body = Buffer.concat(parts);
		const json = (value: unknown, status = 200, headers = {}) => void res.writeHead(status, { 'content-type': 'application/json', ...headers }).end(status === 204 ? undefined : JSON.stringify(value));
		if (pathname === '/elsewhere') {
			if (this.elsewhereSlow > 0) await new Promise<void>((done) => {
				const timer = setTimeout(() => { this.timers.delete(timer); done(); }, this.elsewhereSlow);
				timer.unref?.();
				this.timers.add(timer);
			});
			return void res.writeHead(200, { 'content-type': 'text/html' }).end('<title>Elsewhere</title>');
		}
		if (pathname === '/sign-out-sw.js' && this.swSlow > 0) await new Promise<void>((done) => {
			const timer = setTimeout(() => { this.timers.delete(timer); done(); }, this.swSlow);
			timer.unref?.();
			this.timers.add(timer);
		});
		if (!pathname.startsWith('/v1/') && pathname !== '/api/library') {
			return void http.request({
				host: this.upstreamHost,
				port: this.upstreamPort,
				method,
				path: req.url,
				agent: false,
				headers: { ...req.headers, host: `localhost:${this.upstreamPort}` }
			}, (page) => {
				res.writeHead(page.statusCode!, page.headers);
				page.pipe(res);
			}).on('error', (error) => {
				console.error('sign-out-leave upstream error:', error);
				res.destroy();
			}).end(body);
		}
		if (this.allApiSlow > 0) await this.delay(this.allApiSlow);
		if (pathname === '/v1/auth/magic/finish') return this.magicFailStatus > 0
			? json({ error: 'check your email and try again' }, this.magicFailStatus)
			: json({ ok: true, email: `${this.magicUser.toLowerCase()}@example.test` }, 200, { 'set-cookie': `sid=${this.magicUser}; Path=/; HttpOnly` });
		const who = /(?:^|; )sid=(\w)/.exec(req.headers.cookie ?? '')?.[1] ?? '';
		const isSignOut = method === 'POST' && /^\/v1\/session\/(logout|revoke-all)$/.test(pathname);
		if (isSignOut) this.signOutRequests++;
		if (!this.signedIn.has(who)) return json({ code: 'unauthorized', message: 'x', retryable: false }, 401);
		if (isSignOut) {
			if (this.dropLogout) return void res.destroy();
			const gate = this.logoutGate;
			if (gate) {
				gate.markStarted();
				await gate.wait;
			}
			if (this.logoutFailStatus > 0) return json({ code: 'internal', message: 'boom', retryable: true }, this.logoutFailStatus);
			this.outs.push(`${who} ${pathname.split('/').at(-1)}`);
			const sessions = pathname.endsWith('/revoke-all') && who === 'A' && this.signedIn.has('C')
				? ['A', 'C']
				: [who];
			if (this.logoutProcessSlow > 0) await new Promise<void>((done) => {
				const timer = setTimeout(() => { this.timers.delete(timer); done(); }, this.logoutProcessSlow);
				timer.unref?.();
				this.timers.add(timer);
			});
			for (const session of sessions) this.signedIn.delete(session);
			if (this.logoutSlow > 0) await new Promise<void>((done) => {
				const timer = setTimeout(() => { this.timers.delete(timer); done(); }, this.logoutSlow);
				timer.unref?.();
				this.timers.add(timer);
			});
			return json({ ok: true }, 200, { 'set-cookie': 'sid=; Path=/; Max-Age=0' });
		}
		const session = { 'x-nntune-session-binding': `${who.repeat(42)}A` };
		if (pathname.startsWith('/v1/me/playlist')) {
			if (method !== 'GET') await this.editGate?.wait;
			if (method !== 'GET') await new Promise<void>((done) => {
				const timer = setTimeout(() => { this.timers.delete(timer); done(); }, this.slow);
				timer.unref?.();
				this.timers.add(timer);
			});
			if (!this.signedIn.has(who)) return json({ code: 'unauthorized', message: 'x', retryable: false }, 401);
			return this.api.handle({
				request: () => ({ url: () => this.origin + req.url, method: () => method, headers: () => req.headers, postData: () => body.toString(), postDataJSON: () => JSON.parse(body.toString()) }),
				fulfill: async ({ status, json: value }: { status?: number; json?: unknown }) => json(value, status)
			} as unknown as Route);
		}
		const song = tracks.find(({ mbid }) => pathname === `/v1/tracks/${mbid}`);
		if (song) return json(song);
		if (pathname === '/api/library') return json([], 200, session);
		if (pathname === '/v1/me/likes/session') {
			if (this.likesSessionSlow > 0) await this.delay(this.likesSessionSlow);
			if (this.likesSessionFailStatus > 0) {
				return json({ code: 'internal', message: 'unavailable', retryable: true }, this.likesSessionFailStatus);
			}
			return json({ session_binding: session['x-nntune-session-binding'], same_member: true, items: [] });
		}
		if (pathname === '/v1/me/settings') return json({ show_unavailable: true });
		if (pathname === '/v1/me/subscription') return json({ state: 'no_subscription', planId: null, status: null, currentPeriodEnd: null, graceUntil: null, cancelAtPeriodEnd: false });
		return json({ code: 'not_found', message: 'x', retryable: false }, 404);
	}
}

const test = base.extend<{ site: Site }>({
	site: async ({ baseURL }, use) => {
		const site = await new Site().open(baseURL);
		await use(site);
		site.close();
	}
});
test.use({ viewport: { width: 1440, height: 900 } });

const rows = (page: Page) => page.getByRole('list', { name: 'Road trip tracks' }).getByRole('listitem');
const sleep = (ms: number) => new Promise((done) => setTimeout(done, ms));

/** Opens a link of the app, so the page and its waiting edits stay. */
async function follow(page: Page, path: string) {
	await page.evaluate((href) => {
		const link = Object.assign(document.createElement('a'), { href });
		document.body.append(link);
		link.click();
		link.remove();
	}, path);
	await page.waitForURL(`**${path}`);
}

const BUTTONS = {
	'the account menu': { sent: 'A logout', press: async (page: Page) => {
		await page.getByRole('button', { name: 'Account menu' }).click();
		await page.getByRole('menuitem', { name: 'Sign out' }).click();
	} },
	'Sign out on Account security': { sent: 'A logout', press: (page: Page) => page.getByRole('button', { name: 'Sign out', exact: true }).click() },
	'Sign out everywhere': { sent: 'A revoke-all', press: (page: Page) => page.getByRole('button', { name: 'Sign out everywhere' }).click() }
};
type Button = keyof typeof BUTTONS;
const buttons = Object.keys(BUTTONS) as Button[];

/**
 * Presses `button` and returns once the app has stored the confirmed sign-out that waits for edits.
 * The click alone returns before the question of Sign out everywhere is even asked.
 */
async function pressAndWait(page: Page, button: Button) {
	await BUTTONS[button].press(page);
	await page.waitForFunction(
		([key, path]) => (JSON.parse(localStorage.getItem(key!) ?? 'null') as { path?: string } | null)?.path === path,
		['nntune.auth.pending-signout.v1', `/v1/session/${BUTTONS[button].sent.split(' ')[1]}`],
		{ polling: 10, timeout: 10_000 }
	);
}

/** Gives the browser the made-up session of member A. */
const signInAsA = (context: BrowserContext, site: Site) => context.addCookies([{
	name: 'sid',
	value: 'A',
	url: site.origin,
	expires: Math.floor(Date.now() / 1000) + 3600
}]);

/**
 * Chromium writes cookies to disk late, so a quit sometimes loses A's cookie although the server never ended the session.
 * It comes back only when no sign-out reached the server: recovery then still has a signed-in member to sign out.
 */
async function reopenAfterQuit(dir: string, site: Site) {
	const context = await chromium.launchPersistentContext(dir, { viewport: { width: 1440, height: 900 } });
	try {
		const kept = (await context.cookies(site.origin)).some(({ name }) => name === 'sid');
		if (!kept && site.outs.length === 0 && site.signedIn.has('A')) await signInAsA(context, site);
		return context;
	} catch (error) {
		await context.close().catch(() => {});
		throw error;
	}
}

/** A removes `songs` songs one right after another and stands before `button`. */
async function edit(context: BrowserContext, site: Site, button: Button, songs: number, slow: number) {
	await signInAsA(context, site);
	const page = await context.newPage();
	await page.goto(`${site.origin}/playlist/road`);
	await expect(rows(page)).toHaveCount(5);
	site.slow = slow;
	for (let left = 4; left >= 5 - songs; left--) {
		await rows(page).first().getByTestId('track-more').click();
		await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
		await expect(rows(page)).toHaveCount(left);
	}
	if (button !== 'the account menu') {
		await follow(page, '/account/security');
		await expect(page.getByRole('button', { name: 'Sign out everywhere' })).toBeEnabled();
	}
	return page;
}

const LEAVES: Record<string, (page: Page, site: Site) => Promise<unknown>> = {
	'closes the tab': (page) => Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]),
	reloads: (page) => page.reload(),
	'opens another site': (page, site) => page.goto(site.elsewhere)
};

async function expectSignedOutPage(page: Page, origin: string, timeout = 10_000) {
	await page.goto(`${origin}/playlist/road`);
	await expect(page.getByText(/Sign in to see this playlist\.|^Sign in$/).first()).toBeVisible({ timeout });
	await expect(rows(page)).toHaveCount(0);
	const status = (await page.context().request.get(`${origin}/v1/me/playlists`)).status();
	expect(status).toBe(401);
}

async function fillLocalStorage(page: Page, headroom = 0) {
	const writes = await page.evaluate((headroom) => {
		const key = 'quota-filler';
		const data = 'x'.repeat(8 * 1024 * 1024);
		let fits = 0, tooLarge = data.length;
		while (tooLarge - fits > 1) {
			const size = Math.floor((fits + tooLarge) / 2);
			try {
				localStorage.setItem(key, data.slice(0, size));
				fits = size;
			} catch (error) {
				if (!(error instanceof DOMException) || error.name !== 'QuotaExceededError') throw error;
				tooLarge = size;
			}
		}
		localStorage.setItem(key, data.slice(0, fits - headroom));
		const attempt = (name: string, value: string) => {
			try {
				localStorage.setItem(name, value);
				localStorage.removeItem(name);
				return 'ok';
			} catch (error) {
				if (!(error instanceof DOMException)) throw error;
				return error.name;
			}
		};
		return {
			probe: attempt('nntune.probe', ''),
			marker: attempt('nntune.auth.pending-signout.v1', JSON.stringify({
				id: crypto.randomUUID(), path: '/v1/session/logout',
				from: crypto.randomUUID(), gen: crypto.randomUUID()
			}))
		};
	}, headroom);
	expect(writes).toEqual({ probe: headroom ? 'ok' : 'QuotaExceededError', marker: 'QuotaExceededError' });
}

for (const button of ['the account menu', 'Sign out everywhere'] as const) {
	const { press, sent } = BUTTONS[button];

	for (const [storage, headroom] of [['full storage', 0], ['tight storage quota', 32]] as const) {
		test(`${button}: ${storage} still saves delayed playlist edits before signing out`, async ({ context, site }) => {
			const release = site.holdEdits();
			const page = await edit(context, site, button, 3, 400);
			await fillLocalStorage(page, headroom);
			page.on('dialog', (dialog) => void dialog.accept());
			await press(page);
			await sleep(350);
			expect([site.songs(), site.outs]).toEqual([5, []]);
			release();
			await page.waitForURL('**/login', { timeout: 5000 });
			expect([site.songs(), site.outs]).toEqual([2, [sent]]);
		});

		test(`${button}: ${storage} warns when delayed playlist edits exceed the sign-out wait`, async ({ context, site }) => {
			const release = site.holdEdits();
			const page = await edit(context, site, button, 1, 0);
			await fillLocalStorage(page, headroom);
			page.on('dialog', (dialog) => void dialog.accept());
			const warning = 'Some playlist changes couldn’t be confirmed. Try signing out again.';
			const timing = await page.evaluateHandle(({ button, warning }) => {
				const times = { start: null as number | null, seenAt: null as number | null };
				if (button === 'the account menu') {
					const onClick = (event: MouseEvent) => {
						const item = event.target instanceof Element && event.target.closest('button[role="menuitem"]');
						if (!item || item.textContent?.trim() !== 'Sign out') return;
						times.start = performance.now();
						document.removeEventListener('click', onClick, true);
					};
					document.addEventListener('click', onClick, true);
				} else {
					const confirm = window.confirm;
					window.confirm = (message) => {
						const accepted = confirm.call(window, message);
						if (accepted && message === 'Sign out on every device?') {
							times.start = performance.now();
							window.confirm = confirm;
						}
						return accepted;
					};
				}

				const recordWarning = () => {
					const seenAt = performance.now();
					const toasts = document.querySelectorAll('[data-testid="toast"] > span');
					if (!Array.from(toasts).some((toast) => toast.textContent === warning)) return;
					times.seenAt = seenAt;
					observer.disconnect();
				};
				const observer = new MutationObserver(recordWarning);
				observer.observe(document.body, { childList: true, subtree: true, characterData: true });
				recordWarning();
				return times;
			}, { button, warning });

			await press(page);
			await expect(page.getByText(warning, { exact: true })).toBeVisible({ timeout: 8_000 });
			const { start, seenAt } = await timing.jsonValue();
			await timing.dispose();
			if (start === null || seenAt === null) throw new Error('Missing sign-out confirmation or warning timestamp');
			const elapsed = seenAt - start;
			expect(elapsed, 'milliseconds from sign-out confirmation to warning').toBeGreaterThanOrEqual(4_900);
			expect(elapsed, 'milliseconds from sign-out confirmation to warning').toBeLessThanOrEqual(8_000);
			expect([site.songs(), site.outs]).toEqual([5, []]);
			expect(site.signedIn.has('A')).toBe(true);
			release();
			await expect.poll(site.songs).toBe(4);
			await press(page);
			await page.waitForURL('**/login', { timeout: 5000 });
			expect(site.outs).toEqual([sent]);
		});
	}
}

for (const failure of ['HTTP 500', 'connection reset'] as const) {
	test(`sign-out ${failure} warns after reload and lets the member retry`, async ({ context, site }) => {
		const button = 'the account menu';
		const page = await edit(context, site, button, 1, 1500);
		site.logoutFailStatus = failure === 'HTTP 500' ? 500 : 0;
		site.dropLogout = failure === 'connection reset';
		await pressAndWait(page, button);
		await expect(page.getByText('Could not sign out. Please try again.')).toBeVisible();
		// Chromium can retry the connection itself before fetch reports a reset.
		const failedAttempts = site.signOutRequests;
		expect(failedAttempts).toBeGreaterThan(0);

		await page.clock.install();
		await page.reload();
		await page.clock.fastForward(30_000);
		await expect(page.getByRole('alert')).toContainText('You’re still signed in.');
		expect(site.signedIn.has('A')).toBe(true);
		expect(site.signOutRequests).toBe(failedAttempts);

		site.logoutFailStatus = 0;
		site.dropLogout = false;
		await page.getByRole('button', { name: 'Retry sign out' }).click();
		await expect(page).toHaveURL(/\/login$/);
		expect(site.outs).toEqual(['A logout']);
		expect(site.signOutRequests).toBe(failedAttempts + 1);
	});
}

test('reloading during a 7200 ms sign-out preserves a replacement sign-in in the same browser', async ({ context, site }) => {
	const button = 'Sign out everywhere';
	const page = await edit(context, site, button, 2, 1500);
	site.logoutProcessSlow = 7200;
	page.on('dialog', (dialog) => void dialog.accept());
	await pressAndWait(page, button);
	await expect.poll(() => site.outs).toEqual(['A revoke-all']);
	await page.reload();

	const signIn = await context.newPage();
	await signIn.goto(`${site.origin}/auth/magic?token=b`);
	await signIn.getByRole('button', { name: /sign in with this link/i }).click();
	await expect(signIn).toHaveURL(/\/library$/);
	await expect.poll(() => site.signedIn.has('A'), { timeout: 12_000 }).toBe(false);
	expect((await context.request.get(`${site.origin}/v1/me/playlists`)).status()).toBe(200);
	expect((await context.cookies(site.origin)).find(({ name }) => name === 'sid')?.value).toBe('B');
	expect(site.outs).toEqual(['A revoke-all']);
	expect(site.signOutRequests).toBe(1);
	await expect(signIn.getByText('You’re still signed in.', { exact: false })).toHaveCount(0);
});

for (const button of buttons) {
	const { press, sent } = BUTTONS[button];

	for (const [how, leave] of Object.entries(LEAVES)) test(`${button}: a member who ${how} while edits wait is signed out, once`, async ({ context, site }) => {
		const page = await edit(context, site, button, 2, 1500);
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await sleep(300);
		expect(site.outs, 'the sign-out still waits').toEqual([]);
		await leave(page, site);
		await expect.poll(() => site.outs).toEqual([sent]);
		await sleep(2000);
		expect(site.outs).toEqual([sent]);
		const again = await context.newPage();
		await expectSignedOutPage(again, site.origin);
	});

	for (const slow of [400, 1500]) test(`${button}: all of three edits are stored when each answer takes ${slow} ms`, async ({ context, site }) => {
		const page = await edit(context, site, button, 3, slow);
		page.on('dialog', (dialog) => void dialog.accept());
		await press(page);
		await page.waitForURL('**/login');
		expect([site.songs(), site.outs]).toEqual([2, [sent]]);
	});

	test(`${button}: opening another app tab while edits wait keeps all three edits and signs out once`, async ({ context, site }) => {
		const page = await edit(context, site, button, 3, 1500);
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await sleep(250);
		const extra = await context.newPage();
		await extra.goto(`${site.origin}/library`);
		await page.waitForURL('**/login', { timeout: 15_000 });
		expect([site.songs(), site.outs]).toEqual([2, [sent]]);
	});

	for (const action of ['reload', 'close'] as const) {
		test(`${button}: ${action} after dispatch during a 7200 ms sign-out sends one request`, async ({ context, site }) => {
			const page = await edit(context, site, button, 2, 1500);
			site.logoutProcessSlow = 7200;
			page.on('dialog', (dialog) => void dialog.accept());
			await pressAndWait(page, button);
			await expect.poll(() => site.outs).toEqual([sent]);
			expect(site.signedIn.has('A')).toBe(true);
			site.signedIn.add('C'); // A signs in again on a phone.
			if (action === 'reload') await page.reload();
			else await page.close();

			await expect.poll(() => site.signedIn.has('A'), { timeout: 12_000 }).toBe(false);
			expect(site.outs).toEqual([sent]);
			if (action === 'reload') await expect(page).toHaveURL(/\/login$/, { timeout: 10_000 });
			else await expectSignedOutPage(await context.newPage(), site.origin);
			expect(site.outs).toEqual([sent]);
			expect(site.signOutRequests).toBe(1);
			expect(site.signedIn.has('C')).toBe(true);
		});
	}

	test(`${button}: reload during a slow 3500 ms sign-out sends only one request`, async ({ context, site }) => {
		const page = await edit(context, site, button, 2, 1500);
		site.logoutProcessSlow = 3500;
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await sleep(300);
		await page.reload();
		await sleep(4500);
		expect(site.outs).toEqual([sent]);
		const again = await context.newPage();
		await expectSignedOutPage(again, site.origin);
	});

	test(`${button}: reload during a slow 3500 ms sign-out with service workers blocked sends only one request`, async ({ browser, site }) => {
		const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'block' });
		try {
			const page = await edit(context, site, button, 2, 1500);
			site.logoutProcessSlow = 3500;
			page.on('dialog', (dialog) => void dialog.accept());
			await press(page);
			await sleep(300);
			await page.reload();
			await sleep(5500);
			expect(site.outs).toEqual([sent]);
			const again = await context.newPage();
			await expectSignedOutPage(again, site.origin);
		} finally {
			await context.close();
		}
	});

	test(`${button}: an edit without an answer holds the sign-out up for about five seconds, and the button says so`, async ({ context, site }) => {
		const page = await edit(context, site, button, 1, 20_000);
		page.on('dialog', (dialog) => void dialog.accept());
		const from = Date.now();
		await press(page);
		await expect(page.getByRole(button === 'the account menu' ? 'menuitem' : 'button', { name: /^Signing out/ })).toBeVisible();
		await page.waitForURL('**/login');
		expect(Date.now() - from).toBeGreaterThan(4500);
		expect(Date.now() - from).toBeLessThan(8000);
		expect(site.outs).toEqual([sent]);
	});

	for (const leaves of [true, false]) test(`${button}: someone else who signs in during the wait stays signed in when the page ${leaves ? 'is left' : 'stays'}`, async ({ context, site }) => {
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const page = await edit(context, site, button, 1, 4000);
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		await other.waitForURL('**/library');
		if (leaves) await LEAVES['closes the tab']!(page, site);
		await sleep(4000);
		expect([site.outs, site.signedIn.has('B')]).toEqual([[], true]);
	});
}

test('Chromium leave guard: staying on reload during edit wait preserves edits and finishes signing out', async ({ context, site }) => {
	const page = await edit(context, site, 'the account menu', 2, 1500);
	const asked: string[] = [];
	await pressAndWait(page, 'the account menu');
	await sleep(200);
	const question = page.waitForEvent('dialog', { timeout: 5_000 });
	await page.evaluate(() => void setTimeout(() => location.reload()));
	const dialog = await question;
	asked.push(dialog.type());
	await dialog.dismiss();
	page.on('dialog', (extra) => {
		asked.push(extra.type());
		void extra.accept();
	});
	await page.waitForURL('**/login', { timeout: 10_000 });
	expect(asked).toEqual(['beforeunload']);
	expect([site.songs(), site.outs]).toEqual([3, ['A logout']]);
});

for (const button of buttons) {
	test(`Chromium leave guard: ${button} after the 5-second cap raises no beforeunload dialog`, async ({ context, site }) => {
		const page = await edit(context, site, button, 1, 20_000);
		const asked: string[] = [];
		page.on('dialog', async (dialog) => {
			asked.push(dialog.type());
			await dialog.accept();
		});
		await BUTTONS[button].press(page);
		await page.waitForURL('**/login', { timeout: 10_000 });
		expect(asked.filter((kind) => kind === 'beforeunload')).toEqual([]);
		expect(site.outs).toEqual([BUTTONS[button].sent]);
	});
}

test('Sign out everywhere asks before the wait, and Cancel sends nothing', async ({ context, site }) => {
	const page = await edit(context, site, 'Sign out everywhere', 1, 4000);
	const question = page.waitForEvent('dialog');
	const press = BUTTONS['Sign out everywhere'].press(page);
	const dialog = await question;
	expect(site.songs(), 'the edit still waits').toBe(5);
	await dialog.dismiss();
	await press;
	await expect(page.getByRole('button', { name: 'Sign out everywhere' })).toBeEnabled();
	page.on('dialog', (next) => void next.accept());
	await LEAVES['closes the tab']!(page, site);
	await sleep(2500);
	expect(site.outs).toEqual([]);
});

for (const button of ['Sign out on Account security', 'Sign out everywhere'] as const) test(`${button}: still goes out after the member has gone to another page of the app`, async ({ context, site }) => {
	const page = await edit(context, site, button, 2, 1000);
	page.on('dialog', (dialog) => void dialog.accept());
	await pressAndWait(page, button);
	await follow(page, '/library');
	await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual([BUTTONS[button].sent]);
	await page.waitForURL('**/login', { timeout: 10_000 });
	expect(site.songs()).toBe(3);
});

test('Sign out everywhere: reports failure toast after navigating to another page of the app during edit wait', async ({ context, site }) => {
	const page = await edit(context, site, 'Sign out everywhere', 2, 1000);
	site.logoutFailStatus = 500;
	page.on('dialog', (dialog) => void dialog.accept());
	await pressAndWait(page, 'Sign out everywhere');
	await follow(page, '/library');
	await expect(page.getByText('Could not confirm sign out everywhere. Please try again.')).toBeVisible({ timeout: 10_000 });
	expect(new URL(page.url()).pathname).toBe('/library');
	expect(site.signedIn.has('A')).toBe(true);
});

test('Sign out everywhere: warns that other devices may still be signed in if another tab signs out during the edit wait', async ({ context, site }) => {
	const page = await edit(context, site, 'Sign out everywhere', 2, 1500);
	const other = await context.newPage();
	await other.goto(`${site.origin}/library`);
	page.on('dialog', (dialog) => void dialog.accept());
	await pressAndWait(page, 'Sign out everywhere');
	await sleep(150);
	await BUTTONS['the account menu'].press(other);
	await other.waitForURL('**/login', { timeout: 10_000 });
	await expect(page.getByRole('alert')).toContainText(
		'Your session changed before other devices were signed out. Sign in again and repeat Sign out everywhere.',
		{ timeout: 10_000 }
	);
	expect(site.outs).toEqual(['A logout']);
});

for (const button of ['Sign out on Account security', 'Sign out everywhere'] as const) {
	for (const outcome of ['success', 'failure'] as const) {
		test(`${button}: after a completed playlist edit, leaving Account security during ${outcome} stays quiet and releases locks`, async ({ context, site }) => {
			await context.addCookies([{
				name: 'sid',
				value: 'A',
				url: site.origin,
				expires: Math.floor(Date.now() / 1000) + 3600
			}]);
			const page = await context.newPage();
			await page.goto(`${site.origin}/playlist/road`);
			await expect(rows(page)).toHaveCount(5);
			site.slow = 0;
			const deleted = page.waitForResponse((res) => res.url().includes('/v1/me/playlists/road/tracks/') && res.request().method() === 'DELETE');
			await rows(page).first().getByTestId('track-more').click();
			await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
			await deleted;
			await expect(rows(page)).toHaveCount(4);
			await expect.poll(() => site.songs()).toBe(4);
			await sleep(50);

			await follow(page, '/account/security');
			await expect(page.getByRole('button', { name: 'Sign out everywhere' })).toBeEnabled();
			const gate = site.holdLogout();
			site.logoutFailStatus = outcome === 'failure' ? 500 : 0;
			if (button === 'Sign out everywhere') page.once('dialog', (dialog) => void dialog.accept());
			await BUTTONS[button].press(page);
			await gate.started;

			await follow(page, '/library');
			expect(await page.evaluate(() => localStorage.getItem('nntune.auth.pending-signout.v1'))).toBeNull();
			await page.getByRole('button', { name: 'Account menu' }).click();
			const menuSignOut = page.getByRole('menuitem', { name: 'Sign out' });
			await expect(menuSignOut).toBeVisible();
			await expect(menuSignOut).not.toHaveAttribute('aria-disabled', 'true');
			await expect(page.getByRole('menuitem', { name: 'Signing out…' })).toHaveCount(0);
			await page.keyboard.press('Escape');

			await follow(page, '/account/security');
			await expect(page.getByRole('button', { name: 'Sign out', exact: true })).toBeEnabled();
			await expect(page.getByRole('button', { name: 'Sign out everywhere' })).toBeEnabled();
			await follow(page, '/library');

			gate.release();
			await sleep(500);
			expect(new URL(page.url()).pathname).toBe('/library');
			await expect(page.getByRole('alert')).toHaveCount(0);
			await expect(page.getByText('Could not sign out. Please try again.')).toHaveCount(0);
			await expect(page.getByText('Could not confirm sign out everywhere. Please try again.')).toHaveCount(0);
			await page.getByRole('button', { name: 'Account menu' }).click();
			await expect(menuSignOut).toBeVisible();
			await expect(menuSignOut).not.toHaveAttribute('aria-disabled', 'true');
			await page.keyboard.press('Escape');
			if (outcome === 'success') {
				expect(site.outs).toEqual([BUTTONS[button].sent]);
			} else {
				expect(site.signedIn.has('A')).toBe(true);
				expect(site.outs).toEqual([]);
			}
		});
	}
}

test('Sign out everywhere: after a completed playlist edit, a new pending edit still completes after navigating away', async ({ context, site }) => {
	await context.addCookies([{
		name: 'sid',
		value: 'A',
		url: site.origin,
		expires: Math.floor(Date.now() / 1000) + 3600
	}]);
	const page = await context.newPage();
	await page.goto(`${site.origin}/playlist/road`);
	await expect(rows(page)).toHaveCount(5);
	site.slow = 0;
	const firstDeleted = page.waitForResponse((res) => res.url().includes('/v1/me/playlists/road/tracks/') && res.request().method() === 'DELETE');
	await rows(page).first().getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await firstDeleted;
	await expect(rows(page)).toHaveCount(4);
	await expect.poll(() => site.songs()).toBe(4);
	await sleep(50);

	site.slow = 1000;
	await rows(page).first().getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await expect(rows(page)).toHaveCount(3);
	await follow(page, '/account/security');
	page.once('dialog', (dialog) => void dialog.accept());
	await pressAndWait(page, 'Sign out everywhere');
	await follow(page, '/library');
	await page.waitForURL('**/login', { timeout: 10_000 });
	expect(site.songs()).toBe(3);
	expect(site.outs).toEqual(['A revoke-all']);
});

test('Sign out everywhere stays active and disables the account menu during the edit wait', async ({ context, site }) => {
	const page = await edit(context, site, 'Sign out everywhere', 3, 1500);
	page.on('dialog', (dialog) => void dialog.accept());
	await pressAndWait(page, 'Sign out everywhere');
	await sleep(600);
	await page.getByRole('button', { name: 'Account menu' }).click();
	const menuSignOut = page.getByRole('menuitem', { name: 'Signing out…' });
	await expect(menuSignOut).toBeVisible();
	await expect(menuSignOut).toHaveAttribute('aria-disabled', 'true');
	await menuSignOut.click({ force: true });
	await page.waitForURL('**/login', { timeout: 15_000 });
	expect([site.songs(), site.outs]).toEqual([2, ['A revoke-all']]);
});

test('Account menu Sign out stays active and disables Account security controls during the edit wait', async ({ context, site }) => {
	const page = await edit(context, site, 'the account menu', 3, 1500);
	await pressAndWait(page, 'the account menu');
	await sleep(300);
	await follow(page, '/account/security');
	await expect(page.getByRole('button', { name: 'Signing out…', exact: true })).toBeDisabled();
	await expect(page.getByRole('button', { name: 'Sign out everywhere' })).toBeDisabled();
	await page.waitForURL('**/login', { timeout: 15_000 });
	expect([site.songs(), site.outs]).toEqual([2, ['A logout']]);
});

for (const button of buttons) test(`${button}: Back after leaving sends no second sign-out`, async ({ site }, info) => {
	// Playwright turns the back/forward cache off.
	const browser = await chromium.launch({ ignoreDefaultArgs: ['--disable-back-forward-cache'] });
	try {
		const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
		const page = await edit(context, site, button, 2, 1500);
		page.on('dialog', (dialog) => void dialog.accept());
		await page.evaluate(() => addEventListener('pageshow', ({ persisted }) => sessionStorage.setItem('restored', String(persisted))));
		await pressAndWait(page, button);
		await sleep(300);
		await page.goto(site.elsewhere);
		await expect.poll(() => site.outs).toEqual([BUTTONS[button].sent]);
		await page.goBack();
		await sleep(6000);
		info.annotations.push({ type: 'restored from the cache', description: String(await page.evaluate(() => sessionStorage.getItem('restored'))) });
		console.log(`${button}: restored from the back/forward cache: ${await page.evaluate(() => sessionStorage.getItem('restored'))}, now at ${new URL(page.url()).pathname}`);
		expect(site.outs).toEqual([BUTTONS[button].sent]);
		await expect(rows(page)).toHaveCount(0);
	} finally {
		await browser.close();
	}
});

for (const button of buttons) {
	const { press, sent } = BUTTONS[button];

	for (const how of ['only-tab close', 'whole-browser quit'] as const) {
		test(`persistent Chromium ${button}: ${how} during wait signs out on reopen`, async ({ site }) => {
			test.setTimeout(90_000);
			const dir = mkdtempSync(join(tmpdir(), 'nntune-ch-profile-'));
			let context: BrowserContext | undefined;
			try {
				context = await chromium.launchPersistentContext(dir, { viewport: { width: 1440, height: 900 } });
				const page = await edit(context, site, button, 1, 20_000);
				for (const extra of context.pages()) if (extra !== page) await extra.close();
				page.on('dialog', (dialog) => void dialog.accept());
				await pressAndWait(page, button);
				await sleep(300);
				expect(site.outs, 'the sign-out still waits').toEqual([]);
				const closed = new Promise<void>((resolve) => context!.once('close', () => resolve()));
				if (how === 'whole-browser quit') {
					const cdp = await context.newCDPSession(page);
					await cdp.send('Browser.close').catch(() => {});
				} else {
					await page.close({ runBeforeUnload: true }).catch(() => {});
				}
				await Promise.race([closed, sleep(10_000)]);
				await context.close().catch(() => {});
				let deliveredBeforeQuit = false;
				if (how === 'only-tab close') {
					await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual([sent]);
				} else {
					expect([[], [sent]]).toContainEqual(site.outs);
					deliveredBeforeQuit = site.outs.length > 0;
				}
				context = await reopenAfterQuit(dir, site);
				const reopened = await context.newPage();
				await reopened.goto(`${site.origin}/library`);
				await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual([sent]);
				if (how === 'whole-browser quit' && !deliveredBeforeQuit) {
					await expect(reopened).toHaveURL(/\/login/, { timeout: 10_000 });
				}
				const status = await reopened.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
				expect(status).toBe(401);
				await sleep(500);
				expect(site.outs).toEqual([sent]);
			} finally {
				await context?.close().catch(() => {});
				rmSync(dir, { recursive: true, force: true });
			}
		});
	}

	test(`persistent Chromium ${button}: storage recovery works when pagehide is suppressed and shutdown cuts off the worker`, async ({ site }) => {
		test.setTimeout(90_000);
		const dir = mkdtempSync(join(tmpdir(), 'nntune-ch-recover-'));
		let context: BrowserContext | undefined;
		try {
			context = await chromium.launchPersistentContext(dir, { viewport: { width: 1440, height: 900 } });
			await context.addInitScript(() => {
				const orig = EventTarget.prototype.addEventListener;
				EventTarget.prototype.addEventListener = function (type: string, listener: EventListenerOrEventListenerObject | null, options?: boolean | AddEventListenerOptions) {
					if (type === 'pagehide') return;
					return orig.call(this, type, listener, options);
				};
			});
			const page = await edit(context, site, button, 1, 20_000);
			for (const extra of context.pages()) if (extra !== page) await extra.close();
			page.on('dialog', (dialog) => void dialog.accept());
			await pressAndWait(page, button);
			await sleep(300);
			expect(site.outs, 'the sign-out still waits').toEqual([]);
			site.dropLogout = true;
			const closed = new Promise<void>((resolve) => context!.once('close', () => resolve()));
			const cdp = await context.newCDPSession(page);
			await cdp.send('Browser.close').catch(() => {});
			await Promise.race([closed, sleep(10_000)]);
			await context.close().catch(() => {});
			expect(site.outs, 'pagehide was suppressed and shutdown cut off the worker').toEqual([]);
			site.dropLogout = false;
			context = await reopenAfterQuit(dir, site);
			const reopened = await context.newPage();
			await reopened.goto(`${site.origin}/library`);
			await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual([sent]);
			await expect(reopened).toHaveURL(/\/login/, { timeout: 10_000 });
			const status = await reopened.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
			expect(status).toBe(401);
			await sleep(500);
			expect(site.outs).toEqual([sent]);
		} finally {
			await context?.close().catch(() => {});
			rmSync(dir, { recursive: true, force: true });
		}
	});

	test(`Chromium slow SW (3500 ms) ${button}: all of three edits are stored when each answer takes 400 ms`, async ({ browser, site }) => {
		site.swSlow = 3500;
		const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
		try {
			const page = await edit(context, site, button, 3, 400);
			page.on('dialog', (dialog) => void dialog.accept());
			await press(page);
			await page.waitForURL('**/login');
			expect([site.songs(), site.outs]).toEqual([2, [sent]]);
		} finally {
			await context.close();
		}
	});

	test(`Chromium ${button}: rejected magic-link sign-in (401) in another tab during edit wait still finishes signing out`, async ({ context, site }) => {
		site.magicFailStatus = 401;
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const page = await edit(context, site, button, 2, 1600);
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await sleep(400);
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'));
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await magicResponse).status()).toBe(401);
		await page.waitForURL('**/login', { timeout: 10_000 });
		expect(site.outs).toEqual([sent]);
		expect(site.songs()).toBe(3);
		await Promise.all([page.waitForEvent('close'), page.close()]);
		const reopen = await context.newPage();
		await expectSignedOutPage(reopen, site.origin);
	});

	for (const delayBeforePress of [false, true]) {
		test(`Chromium ${button}: rejected magic-link (401) with 1450 ms likes/session delay (beforePress=${delayBeforePress}) saves both removals and signs out`, async ({ context, site }) => {
			site.magicFailStatus = 401;
			const other = await context.newPage();
			await other.goto(`${site.origin}/auth/magic?token=b`);
			await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
			const page = await edit(context, site, button, 2, 1600);
			page.on('dialog', (dialog) => void dialog.accept());
			if (delayBeforePress) site.likesSessionSlow = 1450;
			await pressAndWait(page, button);
			await sleep(400);
			site.likesSessionSlow = 1450;
			const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'));
			await other.getByRole('button', { name: /sign in with this link/i }).click();
			expect((await magicResponse).status()).toBe(401);
			await page.waitForURL('**/login', { timeout: 10_000 });
			expect(site.outs).toEqual([sent]);
			expect(site.songs()).toBe(3);
		});
	}

	test(`Chromium ${button}: closing tab 450 ms after rejected 401 while likes/session takes 1450 ms still signs out`, async ({ context, site }) => {
		site.magicFailStatus = 401;
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const page = await edit(context, site, button, 2, 1600);
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await sleep(400);
		site.likesSessionSlow = 1450;
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'));
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await magicResponse).status()).toBe(401);
		await sleep(450);
		await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
		await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual([sent]);
		const reopen = await context.newPage();
		await expectSignedOutPage(reopen, site.origin);
	});

	test(`Chromium ${button}: closing tab 450 ms after genuine 200 switch while likes/session takes 1450 ms keeps Member B signed in`, async ({ context, site }) => {
		site.magicFailStatus = 0;
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const page = await edit(context, site, button, 2, 1600);
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await sleep(400);
		site.likesSessionSlow = 1450;
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'));
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await magicResponse).status()).toBe(200);
		await sleep(450);
		await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
		await sleep(2500);
		const bStatus = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
		expect(site.outs).toEqual([]);
		expect(site.signedIn.has('B')).toBe(true);
		expect(bStatus).toBe(200);
	});

	test(`persistent Chromium ${button}: whole-browser quit during 401 and 1450 ms likes/session finishes sign-out on reopen`, async ({ site }) => {
		test.setTimeout(90_000);
		site.magicFailStatus = 401;
		const dir = mkdtempSync(join(tmpdir(), 'nntune-ch-401-quit-'));
		let context: BrowserContext | undefined;
		try {
			context = await chromium.launchPersistentContext(dir, { viewport: { width: 1440, height: 900 } });
			const other = await context.newPage();
			await other.goto(`${site.origin}/auth/magic?token=b`);
			await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
			const page = await edit(context, site, button, 2, 1600);
			page.on('dialog', (dialog) => void dialog.accept());
			await pressAndWait(page, button);
			await sleep(400);
			site.likesSessionSlow = 1450;
			site.dropLogout = true;
			const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'));
			await other.getByRole('button', { name: /sign in with this link/i }).click();
			expect((await magicResponse).status()).toBe(401);
			await sleep(450);
			const closed = new Promise<void>((resolve) => context!.once('close', () => resolve()));
			const cdp = await context.newCDPSession(page);
			await cdp.send('Browser.close').catch(() => {});
			await Promise.race([closed, sleep(10_000)]);
			await context.close().catch(() => {});
			site.dropLogout = false;
			site.likesSessionSlow = 0;
			context = await reopenAfterQuit(dir, site);
			const reopened = await context.newPage();
			await reopened.goto(`${site.origin}/library`);
			await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual([sent]);
			await expect(reopened).toHaveURL(/\/login/, { timeout: 10_000 });
			const status = await reopened.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
			expect(status).toBe(401);
		} finally {
			await context?.close().catch(() => {});
			rmSync(dir, { recursive: true, force: true });
		}
	});

	for (const closeTab of [false, true] as const) {
		test(`Chromium slow API (2100 ms) ${button}: rejected 401 link (closeTab=${closeTab}) still signs out`, async ({ context, site }) => {
			test.setTimeout(60_000);
			site.allApiSlow = 2100;
			site.magicUser = 'A';
			site.magicFailStatus = 0;
			const page = await context.newPage();
			await page.goto(`${site.origin}/auth/magic?token=a`);
			await page.getByRole('button', { name: /sign in with this link/i }).click();
			await page.waitForURL('**/library', { timeout: 20_000 });
			await sleep(300);
			await page.goto(`${site.origin}/playlist/road`);
			await expect(rows(page)).toHaveCount(5, { timeout: 20_000 });
			await sleep(3000);
			const other = await context.newPage();
			await other.goto(`${site.origin}/auth/magic?token=b`);
			await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
			await page.bringToFront();
			const releaseEdits = site.holdEdits();
			await rows(page).first().getByTestId('track-more').click();
			await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
			await expect(rows(page)).toHaveCount(4);
			if (button !== 'the account menu') {
				await follow(page, '/account/security');
				await expect(page.getByRole('button', { name: 'Sign out everywhere' })).toBeEnabled();
			}
			page.on('dialog', (dialog) => void dialog.accept());
			await pressAndWait(page, button);
			expect([site.songs(), site.outs], 'the edit and the sign-out still wait').toEqual([5, []]);
			site.magicFailStatus = 401;
			const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
			const magicRequest = other.waitForRequest((req) => req.url().includes('/v1/auth/magic/finish'));
			await other.getByRole('button', { name: /sign in with this link/i }).click();
			await magicRequest;
			releaseEdits();
			if (closeTab) {
				await sleep(200);
				await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
			}
			expect((await magicResponse).status()).toBe(401);
			await expect.poll(() => site.outs, { timeout: 20_000 }).toEqual([sent]);
			if (!closeTab) {
				await expect(page).toHaveURL(/\/login/, { timeout: 20_000 });
			}
			const reopen = await context.newPage();
			await expectSignedOutPage(reopen, site.origin, 20_000);
		});
	}

	for (const serviceWorkers of ['allow', 'block'] as const) {
		test(`Chromium serviceWorkers=${serviceWorkers} ${button}: delayed sign-out after tab close never clears a second member sign-in`, async ({ browser, site }) => {
			const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers });
			try {
				const other = await context.newPage();
				await other.goto(`${site.origin}/auth/magic?token=b`);
				await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
				const page = await edit(context, site, button, 2, 1500);
				site.logoutSlow = 1800;
				page.on('dialog', (dialog) => void dialog.accept());
				await press(page);
				await sleep(400);
				await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
				await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual([sent]);
				await other.getByRole('button', { name: /sign in with this link/i }).click();
				await other.waitForURL('**/library', { timeout: 15_000 });
				const before = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
				await sleep(2300);
				const after = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
				console.log(`Chromium sw=${serviceWorkers} ${button}: outs=${JSON.stringify(site.outs)} before=${before} after=${after}`);
				expect([before, after]).toEqual([200, 200]);
				expect(site.signedIn.has('B')).toBe(true);
				expect(site.outs).toEqual([sent]);
			} finally {
				await context.close();
			}
		});
	}

	test(`Chromium ${button}: slow logout after tab close never clears replacement sign-in`, async ({ context, site }) => {
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const page = await edit(context, site, button, 1, 20_000);
		site.logoutSlow = 1200;
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await sleep(400);
		await Promise.all([page.waitForEvent('close'), page.close()]);
		await sleep(25);
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		await other.waitForURL('**/library', { timeout: 15_000 });
		await sleep(2000);
		const status = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
		console.log(`Chromium race ${button}: outs=${JSON.stringify(site.outs)} bStatus=${status}`);
		expect(site.signedIn.has('B')).toBe(true);
		expect(status).toBe(200);
		expect([[], [sent]]).toContainEqual(site.outs);
	});

	test(`Chromium ${button}: slow logout after closing the only tab never clears a subsequent sign-in`, async ({ context, site }) => {
		const page = await edit(context, site, button, 1, 20_000);
		site.logoutSlow = 3000;
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, button);
		await sleep(400);
		await Promise.all([page.waitForEvent('close'), page.close()]);
		await sleep(25);
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		await other.waitForURL('**/library', { timeout: 15_000 });
		await sleep(4000);
		const status = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
		console.log(`Chromium reopen race ${button}: outs=${JSON.stringify(site.outs)} bStatus=${status}`);
		expect(site.signedIn.has('B')).toBe(true);
		expect(status).toBe(200);
		expect([[], [sent]]).toContainEqual(site.outs);
	});
}

for (const closeTab of [false, true] as const) {
	test(`Chromium slow API (2500 ms) the account menu: rejected 401 link (closeTab=${closeTab}) still signs out`, async ({ context, site }) => {
		test.setTimeout(60_000);
		site.allApiSlow = 2500;
		site.magicUser = 'A';
		site.magicFailStatus = 0;
		const page = await context.newPage();
		await page.goto(`${site.origin}/auth/magic?token=a`);
		await page.getByRole('button', { name: /sign in with this link/i }).click();
		await page.waitForURL('**/library', { timeout: 20_000 });
		await sleep(300);
		await page.goto(`${site.origin}/playlist/road`);
		await expect(rows(page)).toHaveCount(5, { timeout: 20_000 });
		await sleep(3000);
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		await page.bringToFront();
		const releaseEdits = site.holdEdits();
		await rows(page).first().getByTestId('track-more').click();
		await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
		await expect(rows(page)).toHaveCount(4);
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, 'the account menu');
		expect([site.songs(), site.outs], 'the edit and the sign-out still wait').toEqual([5, []]);
		site.magicFailStatus = 401;
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
		const magicRequest = other.waitForRequest((req) => req.url().includes('/v1/auth/magic/finish'));
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		await magicRequest;
		releaseEdits();
		if (closeTab) {
			await sleep(200);
			await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
		}
		expect((await magicResponse).status()).toBe(401);
		await expect.poll(() => site.outs, { timeout: 25_000 }).toEqual(['A logout']);
		if (!closeTab) {
			await expect(page).toHaveURL(/\/login/, { timeout: 25_000 });
		}
		const reopen = await context.newPage();
		await expectSignedOutPage(reopen, site.origin, 20_000);
	});
}

test('Chromium slow API (2100 ms) the account menu: genuine 200 switch keeps Member B signed in', async ({ context, site }) => {
	test.setTimeout(60_000);
	site.allApiSlow = 2100;
	site.magicUser = 'A';
	site.magicFailStatus = 0;
	const page = await context.newPage();
	await page.goto(`${site.origin}/auth/magic?token=a`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library', { timeout: 20_000 });
	await sleep(300);
	await page.goto(`${site.origin}/playlist/road`);
	await expect(rows(page)).toHaveCount(5, { timeout: 20_000 });
	await sleep(3000);
	const other = await context.newPage();
	await other.goto(`${site.origin}/auth/magic?token=b`);
	await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
	await page.bringToFront();
	const releaseEdits = site.holdEdits();
	await rows(page).first().getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await expect(rows(page)).toHaveCount(4);
	await pressAndWait(page, 'the account menu');
	expect([site.songs(), site.outs], 'the edit and the sign-out still wait').toEqual([5, []]);
	site.magicUser = 'B';
	site.magicFailStatus = 0;
	const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
	const magicRequest = other.waitForRequest((req) => req.url().includes('/v1/auth/magic/finish'));
	await other.getByRole('button', { name: /sign in with this link/i }).click();
	await magicRequest;
	releaseEdits();
	expect((await magicResponse).status()).toBe(200);
	await sleep(3500);
	const bStatus = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
	expect(site.outs).toEqual([]);
	expect(site.signedIn.has('B')).toBe(true);
	expect(bStatus).toBe(200);
});

for (const button of ['the account menu', 'Sign out on Account security'] as const) {
	test(`Chromium missing session binding (likes/session 503) ${button}: rejected 401 link still signs out`, async ({ context, site }) => {
		site.likesSessionFailStatus = 503;
		site.magicFailStatus = 401;
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const page = await edit(context, site, button, 1, 1600);
		await pressAndWait(page, button);
		await sleep(200);
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'));
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await magicResponse).status()).toBe(401);
		await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual([BUTTONS[button].sent]);
		await expect(page).toHaveURL(/\/login/, { timeout: 10_000 });
		expect((await context.request.get(`${site.origin}/v1/me/playlists`)).status()).toBe(401);
	});

	test(`Chromium missing session binding (likes/session 503) ${button}: ambiguous 500 link warns instead of failing silently`, async ({ context, site }) => {
		site.likesSessionFailStatus = 503;
		site.magicFailStatus = 500;
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const page = await edit(context, site, button, 1, 1600);
		await pressAndWait(page, button);
		await sleep(200);
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'));
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await magicResponse).status()).toBe(500);
		await expect(page.getByText('Could not sign out. Please try again.')).toBeVisible({ timeout: 10_000 });
		expect(site.outs).toEqual([]);
		expect(new URL(page.url()).pathname).not.toBe('/login');
	});
}

async function openUnboundSlowSignOut(context: BrowserContext, site: Site, button: Button) {
	site.allApiSlow = 400;
	site.swSlow = 3500;
	site.likesSessionSlow = 4500;
	site.magicUser = 'A';
	site.magicFailStatus = 0;
	const page = await context.newPage();
	await page.goto(`${site.origin}/auth/magic?token=a`);
	await page.getByRole('button', { name: /sign in with this link/i }).click();
	await page.waitForURL('**/library', { timeout: 20_000 });
	await page.goto(`${site.origin}/playlist/road`);
	await expect(rows(page)).toHaveCount(5, { timeout: 20_000 });
	const other = await context.newPage();
	await other.goto(`${site.origin}/auth/magic?token=b`);
	await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
	await page.bringToFront();
	site.slow = 1600;
	const releaseEdits = site.holdEdits();
	await rows(page).first().getByTestId('track-more').click();
	await page.getByRole('menuitem', { name: 'Remove from this playlist' }).click();
	await expect(rows(page)).toHaveCount(4);
	if (button !== 'the account menu') {
		await follow(page, '/account/security');
		await expect(page.getByRole('button', { name: 'Sign out everywhere' })).toBeEnabled();
	}
	releaseEdits();
	return { page, other };
}

for (const button of buttons) {
	test(`Chromium slow SW + likes/session ${button}: closing after 250 ms and submitting 401 still signs out`, async ({ browser, site }) => {
		test.setTimeout(90_000);
		const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
		try {
			const { page, other } = await openUnboundSlowSignOut(context, site, button);
			page.on('dialog', (dialog) => void dialog.accept());
			await pressAndWait(page, button);
			await sleep(250);
			await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
			site.magicFailStatus = 401;
			const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
			await other.getByRole('button', { name: /sign in with this link/i }).click();
			expect((await magicResponse).status()).toBe(401);
			await sleep(6000);
			expect(site.outs).toEqual([BUTTONS[button].sent]);
			const reopen = await context.newPage();
			await expectSignedOutPage(reopen, site.origin, 20_000);
		} finally {
			await context.close();
		}
	});
}

test('Chromium slow SW + likes/session the account menu: closing during in-flight 401 still signs out', async ({ browser, site }) => {
	test.setTimeout(90_000);
	const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
	try {
		const { page, other } = await openUnboundSlowSignOut(context, site, 'the account menu');
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, 'the account menu');
		await sleep(250);
		site.magicFailStatus = 401;
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		await sleep(100);
		await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
		expect((await magicResponse).status()).toBe(401);
		await sleep(6000);
		expect(site.outs).toEqual(['A logout']);
		const reopen = await context.newPage();
		await expectSignedOutPage(reopen, site.origin, 20_000);
	} finally {
		await context.close();
	}
});

test('Chromium slow SW + likes/session the account menu: open tab recovers across 401 and keeps the edit', async ({ browser, site }) => {
	test.setTimeout(90_000);
	const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
	try {
		const { page, other } = await openUnboundSlowSignOut(context, site, 'the account menu');
		await pressAndWait(page, 'the account menu');
		await sleep(250);
		site.magicFailStatus = 401;
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await magicResponse).status()).toBe(401);
		await expect.poll(() => site.outs, { timeout: 20_000 }).toEqual(['A logout']);
		await expect(page).toHaveURL(/\/login/, { timeout: 20_000 });
		expect(site.songs()).toBe(4);
		expect((await context.request.get(`${site.origin}/v1/me/playlists`)).status()).toBe(401);
	} finally {
		await context.close();
	}
});

test('Chromium slow SW + likes/session the account menu: closing after 250 ms and submitting 200 switch keeps Member B signed in', async ({ browser, site }) => {
	test.setTimeout(90_000);
	const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
	try {
		const { page, other } = await openUnboundSlowSignOut(context, site, 'the account menu');
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, 'the account menu');
		await sleep(250);
		await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
		site.magicUser = 'B';
		site.magicFailStatus = 0;
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await magicResponse).status()).toBe(200);
		await sleep(6000);
		expect(site.outs).toEqual([]);
		expect(site.signedIn.has('B')).toBe(true);
		expect((await context.request.get(`${site.origin}/v1/me/playlists`)).status()).toBe(200);
	} finally {
		await context.close();
	}
});

test('Chromium slow SW + likes/session the account menu: closing after 250 ms and submitting 500 link fails closed', async ({ browser, site }) => {
	test.setTimeout(90_000);
	const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
	try {
		const { page, other } = await openUnboundSlowSignOut(context, site, 'the account menu');
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, 'the account menu');
		await sleep(250);
		await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
		site.magicFailStatus = 500;
		const magicResponse = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await magicResponse).status()).toBe(500);
		await sleep(6000);
		expect(site.outs).toEqual([]);
		expect((await context.request.get(`${site.origin}/v1/me/playlists`)).status()).toBe(200);
	} finally {
		await context.close();
	}
});

test('Chromium slow SW (3500 ms): closing the tab 250 ms after Sign out still logs out on reopen', async ({ browser, site }) => {
	site.swSlow = 3500;
	const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
	try {
		const page = await edit(context, site, 'the account menu', 2, 1500);
		page.on('dialog', (dialog) => void dialog.accept());
		await pressAndWait(page, 'the account menu');
		await sleep(250);
		await Promise.all([page.waitForEvent('close'), page.close({ runBeforeUnload: true })]);
		const reopen = await context.newPage();
		await reopen.goto(`${site.origin}/library`);
		await expect.poll(() => site.outs, { timeout: 10_000 }).toEqual(['A logout']);
		await expect(reopen).toHaveURL(/\/login/, { timeout: 10_000 });
		const status = await reopen.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
		expect(status).toBe(401);
	} finally {
		await context.close();
	}
});

test('Chromium slow SW (3500 ms): a second member signing in 80 ms after Sign out stays signed in', async ({ browser, site }) => {
	site.swSlow = 3500;
	const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
	try {
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const page = await edit(context, site, 'the account menu', 2, 1500);
		await pressAndWait(page, 'the account menu');
		await sleep(80);
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		await other.waitForURL('**/library', { timeout: 15_000 });
		await sleep(1600);
		const status = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
		expect(site.outs).toEqual([]);
		expect(site.signedIn.has('B')).toBe(true);
		expect(status).toBe(200);
	} finally {
		await context.close();
	}
});

for (const button of buttons) {
	const { sent } = BUTTONS[button];
	test(`Chromium ${button}: two rejected 401 links during first removal still save all three edits`, async ({ browser, site }) => {
		test.setTimeout(90_000);
		const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
		try {
			const other = await context.newPage();
			await other.goto(`${site.origin}/auth/magic?token=b1`);
			await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
			const third = await context.newPage();
			await third.goto(`${site.origin}/auth/magic?token=b2`);
			await expect(third.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();

			const page = await edit(context, site, button, 3, 1250);
			page.on('dialog', (dialog) => void dialog.accept());
			await pressAndWait(page, button);
			await sleep(120);
			site.magicFailStatus = 401;
			const r1 = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
			await other.getByRole('button', { name: /sign in with this link/i }).click();
			expect((await r1).status()).toBe(401);

			await sleep(180);
			site.magicFailStatus = 401;
			const r2 = third.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
			await third.getByRole('button', { name: /sign in with this link/i }).click();
			expect((await r2).status()).toBe(401);

			await page.waitForURL('**/login', { timeout: 20_000 });
			expect([site.songs(), site.outs]).toEqual([2, [sent]]);
		} finally {
			await context.close();
		}
	});
}

test('Chromium the account menu: rejected 401 link followed by genuine 200 switch keeps Member B signed in', async ({ browser, site }) => {
	test.setTimeout(90_000);
	const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, serviceWorkers: 'allow' });
	try {
		const other = await context.newPage();
		await other.goto(`${site.origin}/auth/magic?token=b1`);
		await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
		const third = await context.newPage();
		await third.goto(`${site.origin}/auth/magic?token=b2`);
		await expect(third.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();

		const page = await edit(context, site, 'the account menu', 3, 1250);
		await pressAndWait(page, 'the account menu');
		await sleep(120);
		site.magicFailStatus = 401;
		const r1 = other.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
		await other.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await r1).status()).toBe(401);

		await sleep(180);
		site.magicUser = 'B';
		site.magicFailStatus = 0;
		const r2 = third.waitForResponse((res) => res.url().includes('/v1/auth/magic/finish'), { timeout: 20_000 });
		await third.getByRole('button', { name: /sign in with this link/i }).click();
		expect((await r2).status()).toBe(200);

		await sleep(2500);
		expect(site.outs).toEqual([]);
		expect(site.signedIn.has('B')).toBe(true);
		expect((await context.request.get(`${site.origin}/v1/me/playlists`)).status()).toBe(200);
		expect(site.songs()).toBeGreaterThanOrEqual(4);
	} finally {
		await context.close();
	}
});

test.describe('Firefox', () => {
	const CLOSE_RUNS = 10;

	async function launchFirefox() {
		const home = mkdtempSync(join(tmpdir(), 'nntune-ff-home-'));
		try {
			const browser = await firefox.launch({
				env: {
					...process.env,
					HOME: home,
					XDG_CONFIG_HOME: join(home, '.config'),
					XDG_CACHE_HOME: join(home, '.cache')
				}
			});
			return {
				browser,
				close: async () => {
					try {
						await browser.close();
					} finally {
						rmSync(home, { recursive: true, force: true });
					}
				}
			};
		} catch (error) {
			rmSync(home, { recursive: true, force: true });
			throw error;
		}
	}

	for (const button of buttons) {
		const { press, sent } = BUTTONS[button];

		test(`${button}: closing the only tab while edits wait signs out without reopening (${CLOSE_RUNS} runs)`, async ({ baseURL }) => {
			test.setTimeout(180_000);
			const ff = await launchFirefox();
			const { browser } = ff;
			const failures: string[] = [];
			try {
				for (let run = 0; run < CLOSE_RUNS; run++) {
					const runSite = await new Site().open(baseURL);
					const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
					try {
						const page = await edit(context, runSite, button, 2, 1500);
						page.on('dialog', (dialog) => void dialog.accept());
						if (run === 0) {
							const swInfo = await page.evaluate(async () => {
								try {
									const reg = await navigator.serviceWorker?.getRegistration('/');
									return `${reg?.active?.state ?? reg?.installing?.state ?? 'none'} (${reg?.active?.scriptURL ?? 'no-active'})`;
								} catch (error) {
									return `error:${error instanceof Error ? error.name : String(error)}`;
								}
							});
							console.log(`Firefox ${button} run 0 sw: ${swInfo}`);
						}
						await pressAndWait(page, button);
						await sleep(run % 2 === 0 ? 250 : 300);
						if (runSite.outs.length !== 0) {
							failures.push(`run ${run}: sign-out left early (${JSON.stringify(runSite.outs)})`);
							continue;
						}
						const closeOptions = run % 2 === 0 ? { runBeforeUnload: true } : undefined;
						await Promise.all([page.waitForEvent('close'), page.close(closeOptions)]);
						let signedOut = false;
						try {
							await expect.poll(() => runSite.outs, { timeout: 10_000 }).toEqual([sent]);
							signedOut = true;
						} catch {
							failures.push(`run ${run}: no sign-out after close (got ${JSON.stringify(runSite.outs)})`);
						}
						if (signedOut) {
							await sleep(500);
							if (runSite.outs.length !== 1 || runSite.outs[0] !== sent) {
								failures.push(`run ${run}: unexpected sign-out count (${JSON.stringify(runSite.outs)})`);
							}
							if (run === 0) {
								const again = await context.newPage();
								await expectSignedOutPage(again, runSite.origin);
							}
						}
					} catch (error) {
						failures.push(`run ${run}: ${error instanceof Error ? error.message : String(error)}`);
					} finally {
						await context.close().catch(() => {});
						runSite.close();
					}
				}
				console.log(`Firefox ${button}: ${CLOSE_RUNS - failures.length}/${CLOSE_RUNS} signed out without reopen${failures.length ? ` — ${failures.join('; ')}` : ''}`);
				expect(failures).toEqual([]);
			} finally {
				await ff.close();
			}
		});

		for (const how of ['reloads', 'opens another site'] as const) {
			test(`${button}: a member who ${how} in the only tab while edits wait is signed out, once (3 runs)`, async ({ baseURL }) => {
				test.setTimeout(120_000);
				const ff = await launchFirefox();
				const { browser } = ff;
				const failures: string[] = [];
				try {
					for (let run = 0; run < 3; run++) {
						const runSite = await new Site().open(baseURL);
						const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
						try {
							const page = await edit(context, runSite, button, 2, 1500);
							page.on('dialog', (dialog) => void dialog.accept());
							await pressAndWait(page, button);
							await sleep(300);
							if (runSite.outs.length !== 0) {
								failures.push(`run ${run}: sign-out left early (${JSON.stringify(runSite.outs)})`);
								continue;
							}
							await LEAVES[how]!(page, runSite);
							try {
								await expect.poll(() => runSite.outs, { timeout: 10_000 }).toEqual([sent]);
								await sleep(1000);
								if (runSite.outs.length !== 1 || runSite.outs[0] !== sent) {
									failures.push(`run ${run}: unexpected sign-out count (${JSON.stringify(runSite.outs)})`);
								}
							} catch {
								failures.push(`run ${run}: no sign-out after ${how} (got ${JSON.stringify(runSite.outs)})`);
							}
						} catch (error) {
							failures.push(`run ${run}: ${error instanceof Error ? error.message : String(error)}`);
						} finally {
							await context.close().catch(() => {});
							runSite.close();
						}
					}
					console.log(`Firefox ${button} ${how}: ${3 - failures.length}/3 signed out${failures.length ? ` — ${failures.join('; ')}` : ''}`);
					expect(failures).toEqual([]);
				} finally {
					await ff.close();
				}
			});

			test(`${button}: a member with one pending edit who ${how} in the only tab is signed out, once`, async ({ baseURL }) => {
				test.setTimeout(90_000);
				const ff = await launchFirefox();
				const { browser } = ff;
				const runSite = await new Site().open(baseURL);
				const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
				try {
					const page = await edit(context, runSite, button, 1, 1500);
					page.on('dialog', (dialog) => void dialog.accept());
					await pressAndWait(page, button);
					await sleep(300);
					expect(runSite.outs, 'the sign-out still waits').toEqual([]);
					await LEAVES[how]!(page, runSite);
					await expect.poll(() => runSite.outs, { timeout: 10_000 }).toEqual([sent]);
					await sleep(1000);
					expect(runSite.outs).toEqual([sent]);
				} finally {
					await context.close().catch(() => {});
					runSite.close();
					await ff.close();
				}
			});
		}

		test(`${button}: a member with one pending edit who opens a slow cross-site destination (500 ms TTFB) lands there and signs out once`, async ({ baseURL }) => {
			test.setTimeout(90_000);
			const ff = await launchFirefox();
			const { browser } = ff;
			const runSite = await new Site().open(baseURL);
			const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
			try {
				const page = await edit(context, runSite, button, 1, 20_000);
				runSite.elsewhereSlow = 500;
				page.on('dialog', (dialog) => void dialog.accept());
				await pressAndWait(page, button);
				await sleep(300);
				expect(runSite.outs, 'the sign-out still waits').toEqual([]);
				await page.goto(runSite.elsewhere);
				expect(page.url()).toBe(runSite.elsewhere);
				await expect.poll(() => runSite.outs, { timeout: 10_000 }).toEqual([sent]);
				await sleep(1000);
				expect(runSite.outs).toEqual([sent]);
			} finally {
				await context.close().catch(() => {});
				runSite.close();
				await ff.close();
			}
		});

		test(`${button}: slow logout after tab close never clears replacement sign-in`, async ({ site }) => {
			test.setTimeout(60_000);
			const ff = await launchFirefox();
			const { browser } = ff;
			try {
				const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
				const other = await context.newPage();
				await other.goto(`${site.origin}/auth/magic?token=b`);
				await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
				const page = await edit(context, site, button, 1, 20_000);
				site.logoutSlow = 1200;
				page.on('dialog', (dialog) => void dialog.accept());
				await pressAndWait(page, button);
				await sleep(400);
				await Promise.all([page.waitForEvent('close'), page.close()]);
				await sleep(25);
				await other.getByRole('button', { name: /sign in with this link/i }).click();
				await other.waitForURL('**/library', { timeout: 15_000 });
				await sleep(2000);
				const status = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
				console.log(`Firefox race ${button}: outs=${JSON.stringify(site.outs)} bStatus=${status}`);
				expect(site.signedIn.has('B')).toBe(true);
				expect(status).toBe(200);
				expect([[], [sent]]).toContainEqual(site.outs);
			} finally {
				await ff.close();
			}
		});

		test(`${button}: slow logout after closing the only tab never clears a subsequent sign-in`, async ({ site }) => {
			test.setTimeout(60_000);
			const ff = await launchFirefox();
			const { browser } = ff;
			try {
				const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
				const page = await edit(context, site, button, 1, 20_000);
				site.logoutSlow = 3000;
				page.on('dialog', (dialog) => void dialog.accept());
				await pressAndWait(page, button);
				await sleep(400);
				await Promise.all([page.waitForEvent('close'), page.close()]);
				await sleep(25);
				const other = await context.newPage();
				await other.goto(`${site.origin}/auth/magic?token=b`);
				await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
				await other.getByRole('button', { name: /sign in with this link/i }).click();
				await other.waitForURL('**/library', { timeout: 15_000 });
				await sleep(4000);
				const status = await other.evaluate(async () => (await fetch('/v1/me/playlists', { credentials: 'include' })).status);
				console.log(`Firefox reopen race ${button}: outs=${JSON.stringify(site.outs)} bStatus=${status}`);
				expect(site.signedIn.has('B')).toBe(true);
				expect(status).toBe(200);
				expect([[], [sent]]).toContainEqual(site.outs);
			} finally {
				await ff.close();
			}
		});

		test(`${button}: someone else who signs in during the wait stays signed in when the tab closes`, async ({ site }) => {
			test.setTimeout(60_000);
			const ff = await launchFirefox();
			const { browser } = ff;
			try {
				const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
				const other = await context.newPage();
				await other.goto(`${site.origin}/auth/magic?token=b`);
				await expect(other.getByRole('button', { name: /sign in with this link/i })).toBeEnabled();
				const page = await edit(context, site, button, 1, 4000);
				page.on('dialog', (dialog) => void dialog.accept());
				await pressAndWait(page, button);
				await other.getByRole('button', { name: /sign in with this link/i }).click();
				await other.waitForURL('**/library');
				await Promise.all([page.waitForEvent('close'), page.close()]);
				await sleep(3000);
				expect([site.outs, site.signedIn.has('B')]).toEqual([[], true]);
			} finally {
				await ff.close();
			}
		});

		test(`${button}: all of three edits are stored when each answer takes 400 ms`, async ({ site }) => {
			test.setTimeout(60_000);
			const ff = await launchFirefox();
			const { browser } = ff;
			try {
				const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
				const page = await edit(context, site, button, 3, 400);
				page.on('dialog', (dialog) => void dialog.accept());
				await press(page);
				await page.waitForURL('**/login');
				expect([site.songs(), site.outs]).toEqual([2, [sent]]);
			} finally {
				await ff.close();
			}
		});
	}
});

test.describe('WebKit', () => {
	test('the account menu: a member with one pending edit who opens a slow cross-site destination (500 ms TTFB) lands there and signs out once', async ({ baseURL }) => {
		test.setTimeout(90_000);
		const browser = await webkit.launch();
		const runSite = await new Site().open(baseURL);
		const context = await browser.newContext({ viewport: { width: 1440, height: 900 } });
		try {
			const page = await edit(context, runSite, 'the account menu', 1, 20_000);
			runSite.elsewhereSlow = 500;
			page.on('dialog', (dialog) => void dialog.accept());
			await pressAndWait(page, 'the account menu');
			await sleep(300);
			expect(runSite.outs, 'the sign-out still waits').toEqual([]);
			await page.goto(runSite.elsewhere);
			expect(page.url()).toBe(runSite.elsewhere);
			await expect.poll(() => runSite.outs, { timeout: 10_000 }).toEqual(['A logout']);
			await sleep(1000);
			expect(runSite.outs).toEqual(['A logout']);
		} finally {
			await context.close().catch(() => {});
			runSite.close();
			await browser.close();
		}
	});
});
