// The release and the way back of #3280, in order, with the real sites, the real API and PostgreSQL. See run.sh.
// Every test ends with what is stored for each member. `note` prints what a member can lose.
import { expect, test, type BrowserContext, type Locator, type Page } from '@playwright/test';
import { A, B, exec, fault, go, log, ORIGIN, PORT, proxy, quiet, rows, signIn } from './lab.js';

test.beforeAll(() => new Promise<void>((ready) => proxy.listen(PORT, '127.0.0.1', ready)));
test.afterAll(() => { proxy.closeAllConnections(); proxy.close(); });
test.beforeEach(() => { go('before'); fault.cut = fault.lose = undefined; });
// Each test has the database to itself.
test.afterEach(async ({ browser }) => {
	for (const context of browser.contexts()) await context.close();
	log.splice(0);
	await exec(`DELETE FROM member_devices; DELETE FROM member_hidden; DELETE FROM member_library_items; DELETE FROM member_playlists WHERE name <> 'From my old player'; DELETE FROM member_playlist_folders`);
});

const note = (test: string, seen: object) => console.log(`  ${JSON.stringify({ test, ...seen })}`);
const SONG = /Field \d+ Song \d+/;
const songs = (tab: Page) => tab.locator('main').getByRole('list', { name: / songs$/ }).getByRole('listitem');
const titlesOn = async (tab: Page) => (await songs(tab).allInnerTexts()).map((text) => SONG.exec(text)![0]);
const daylist = async (tab: Page) => { await tab.goto(`${ORIGIN}/daylist`); await expect(songs(tab).first()).toBeVisible(); await quiet(tab); return tab; };

/** Every row of a member in every table that names one. Left out: sign-ins, limits, and when a session was last seen. */
let tables: string[] | undefined;
async function everything(user: string) {
	tables ??= (await rows(`SELECT table_name FROM information_schema.columns JOIN information_schema.tables USING (table_schema, table_name) WHERE table_schema = 'public' AND column_name = 'user_id' AND table_type = 'BASE TABLE' ORDER BY 1`))
		.map((row) => row.table_name as string).filter((name) => !/session|magic|passkey|auth|rate|audit/.test(name));
	const found = await Promise.all(tables.map(async (name) => (await rows(`SELECT to_jsonb(t)::text AS row FROM "${name}" t WHERE user_id = '${user}'`)).map(({ row }) => `${name} ${row}`)));
	return found.flat().sort();
}
const idsOf = async (titles: string[]) => (await rows(`SELECT mbid::text AS id FROM mb_recording WHERE title IN (${titles.map((title) => `'${title}'`).join(',')})`)).map(({ id }) => id as string);
const queueOf = async (user: string) => {
	const ids = (await everything(user)).filter((row) => row.startsWith('member_devices')).flatMap((row) => [...row.matchAll(/"track_id": ?"([^"_]+)/g)].map((match) => match[1]!));
	return ids.length ? (await rows(`SELECT DISTINCT title FROM mb_recording WHERE mbid::text IN (${ids.map((id) => `'${id}'`).join(',')})`)).map(({ title }) => title as string).sort() : [];
};
const playlistsOf = async (user: string) => rows(`SELECT p.name, coalesce(array_agg(r.title ORDER BY t.position) FILTER (WHERE r.title IS NOT NULL), '{}') AS titles FROM member_playlists p LEFT JOIN member_playlist_tracks t ON t.playlist_id = p.id
	LEFT JOIN mb_recording r ON r.mbid::text = t.track_mbid WHERE p.user_id = '${user}' AND p.name <> 'From my old player' GROUP BY p.id ORDER BY p.created_at, p.id`) as Promise<{ name: string; titles: string[] }[]>;
const hiddenOf = async (user: string) => (await everything(user)).filter((row) => row.startsWith('member_hidden')).length;
const stored = async (user: string) => ({ playlists: (await playlistsOf(user)).length, hidden: await hiddenOf(user), queued: await queueOf(user) });
const NOTHING = { playlists: 0, hidden: 0, queued: [] };
/** Writes that got an answer, with how often. */
function writes(from: number, who: string, named?: boolean) {
	const seen: Record<string, number> = {};
	for (const e of log.slice(from)) if (e.who === who && e.method !== 'GET' && (named === undefined || e.named === named) && !/^\/v1\/(auth|session)\//.test(e.path)) {
		const key = `${e.status} ${e.method} ${e.path.split('?')[0]!.replace(/[0-9a-f-]{36}/g, ':id')}`; seen[key] = (seen[key] ?? 0) + 1;
	}
	return seen;
}
const allRefused = (seen: Record<string, number>) => Object.keys(seen).every((key) => key.startsWith('412 '));

const ACTIONS = ['Play next', 'Hide this song', 'Save as playlist', 'Add to new playlist'] as const;
type Action = (typeof ACTIONS)[number];
/** Opens what leads to the button, and gives the button. */
async function button(tab: Page, action: Action, at: number): Promise<Locator> {
	if (action === 'Save as playlist') return tab.locator('main').getByRole('button', { name: action });
	await songs(tab).nth(at).click({ button: 'right' });
	const direct = tab.getByRole('menuitem', { name: action, exact: true }), sub = tab.getByRole('menuitem', { name: /^Add to playlist/ });
	if (action !== 'Add to new playlist') return direct;
	await expect(direct.or(sub)).toBeVisible();
	if (await direct.isVisible()) return direct;
	await sub.click();
	return tab.getByRole('menuitem', { name: 'New playlist' });
}
const press = async (tab: Page, action: Action, at: number) => { await tab.bringToFront(); await (await button(tab, action, at)).click({ timeout: 10_000 }); };
/** Presses on a page from before, whose buttons may be gone after a refusal. What it could not press is given back. */
async function pressOld(tab: Page, at: number) {
	const missed: Action[] = [];
	for (const action of ACTIONS) { await tab.keyboard.press('Escape'); await press(tab, action, at).catch(() => missed.push(action)); await tab.waitForTimeout(1500); }
	await tab.waitForTimeout(3000);
	return missed;
}
const saved = (tab: Page) => expect(tab.locator('main').getByRole('link', { name: 'View playlist' })).toBeVisible();
/** Play next, Hide and Save on a page that has the right to it, and each has to be stored once. */
async function works(tab: Page, user: string) {
	const was = await stored(user), list = await titlesOn(tab), count = was.playlists;
	await press(tab, 'Play next', 1); await expect.poll(() => queueOf(user), { timeout: 45_000 }).toContain(list[1]);
	await press(tab, 'Save as playlist', 0); await saved(tab); await expect.poll(async () => (await playlistsOf(user)).length).toBe(count + 1);
	expect((await playlistsOf(user)).at(-1)!.titles).toEqual(list);
	await press(tab, 'Hide this song', 3); await expect.poll(() => hiddenOf(user)).toBe(was.hidden + 1);
	await tab.waitForTimeout(1500);
	expect(await stored(user)).toMatchObject({ playlists: count + 1, hidden: was.hidden + 1 });
}

/** Signs a member in with a made-up passkey in another tab of the browser, whoever is signed in there. */
async function takesOver(context: BrowserContext, user: string, how?: () => void) {
	const side = await context.newPage(); if (how) await side.addInitScript(how);
	await side.addInitScript(() => {
		const bytes = (n: number) => new Uint8Array([n]).buffer;
		class Fixture { id = 'fixture'; rawId = bytes(1); type = 'public-key'; authenticatorAttachment = 'platform'; constructor(readonly response: object) {} getClientExtensionResults() { return {}; } }
		Object.defineProperty(window, 'PublicKeyCredential', { value: Fixture });
		Object.defineProperty(navigator, 'credentials', { configurable: true, value: { get: async () => new Fixture({ clientDataJSON: bytes(2), authenticatorData: bytes(3), signature: bytes(4), userHandle: null }) } });
	});
	await side.goto(`${ORIGIN}/login`);
	await side.getByRole('textbox', { name: 'Email', exact: true }).fill(`${user}@example.test`);
	await side.getByRole('button', { name: 'Sign in with passkey' }).click();
	await side.waitForURL(`${ORIGIN}/library`); await quiet(side);
	return side;
}
/** The two Daylists, and the songs that only A has. */
async function both(browser: import('@playwright/test').Browser) {
	const lists: Record<string, string[]> = {};
	for (const user of [A, B]) { const far = await browser.newContext(), tab = await far.newPage(); await signIn(tab, user); lists[user] = await titlesOn(await daylist(tab)); await far.close(); }
	await exec('DELETE FROM member_devices');
	const only = lists[A]!.filter((title) => !lists[B]!.includes(title));
	expect(only.length).toBeGreaterThan(1);
	return { a: lists[A]!, b: lists[B]!, only, ids: await idsOf(only) };
}
/** Rows of B with a song that only A has. */
const crossed = async (ids: string[]) => (await everything(B)).filter((row) => ids.some((id) => row.includes(id))).map((row) => row.split(' ')[0]);
const listsWith = async (user: string, titles: string[]) => (await playlistsOf(user)).filter((list) => list.titles.some((title) => titles.includes(title))).length;
const nothingCrossed = async (s: { only: string[]; ids: string[] }) => { expect(await crossed(s.ids)).toEqual([]); expect(await listsWith(B, s.only)).toBe(0); };

test('1 a page from before, same member, through release and way back', async ({ context }) => {
	const tab = await context.newPage(); await signIn(tab, A); await daylist(tab);
	await expect.poll(async () => (await rows(`SELECT 1 FROM member_devices WHERE user_id = '${A}'`)).length, { timeout: 60_000 }).toBe(1);
	const seen: Record<string, unknown> = {};
	for (const [i, moment] of (['between', 'released', 'back'] as const).entries()) {
		go(moment); const from = log.length, missed = await pressOld(tab, 1 + i), sent = writes(from, A, false);
		seen[moment] = { sent, missed }; expect(Object.keys(sent).length).toBeGreaterThan(0); expect(allRefused(sent), JSON.stringify(sent)).toBe(true); expect(await stored(A)).toEqual(NOTHING);
	}
	await tab.reload(); await expect(songs(tab).first()).toBeVisible(); await quiet(tab); await works(tab, A);
	note('1', { oldPage: seen, afterOneReload: await stored(A) });
});

test('2 a page from before that A left open, B signed in', async ({ context, browser }) => {
	const s = await both(browser), tab = await context.newPage(); await signIn(tab, A); await daylist(tab);
	await (await takesOver(context, B)).close(); const was = await everything(B), seen: Record<string, unknown> = {};
	for (const [i, moment] of (['between', 'released', 'back'] as const).entries()) {
		go(moment); const from = log.length, missed = await pressOld(tab, 1 + i), sent = writes(from, B, false);
		seen[moment] = { sent, missed }; expect(allRefused(sent), JSON.stringify(sent)).toBe(true); expect(await everything(B)).toEqual(was); expect(await stored(A)).toEqual(NOTHING);
	}
	await tab.reload(); await expect(songs(tab).first()).toBeVisible(); await quiet(tab); expect(await titlesOn(tab)).toEqual(s.b); await works(tab, B); await nothingCrossed(s);
	note('2', { oldPage: seen, bAfterOneReload: await stored(B), a: await stored(A) });
});

for (const moment of ['released', 'back'] as const) test(`3 every write of a page from before, ${moment}`, async ({ page }) => {
	go(moment); await signIn(page, B); await page.goto(`${ORIGIN}/login`);
	const id = (await rows(`SELECT mbid::text AS id FROM mb_recording WHERE title LIKE 'Field%' LIMIT 1`))[0].id as string;
	const binding = await page.evaluate(async () => (await (await fetch('/v1/me/likes/session')).json()).session_binding as string);
	const all: [string, string, unknown?][] = [
		['POST', '/v1/me/playlists', { name: 'Old page', track_mbids: [id] }], ['PUT', `/v1/me/hidden/tracks/${id}`, { title: 'x', artist: 'y' }], ['DELETE', `/v1/me/hidden/tracks/${id}`],
		['POST', '/v1/me/devices/sync', { device_id: 'old-tab', label: 'Old', kind: 'desktop' }], ['PUT', `/v1/me/likes/tracks/${id}`], ['DELETE', `/v1/me/likes/tracks/${id}`],
		['POST', '/v1/me/likes/import', { session_binding: binding, items: [] }], ['PUT', '/v1/me/settings', { autoplay: false }], ['PUT', '/v1/me/taste-exclusions', { kind: 'track', id }],
		['DELETE', '/v1/me/taste-exclusions', { kind: 'track', id }], ['PUT', '/v1/me/taste/session', { kind: 'track', target_id: id, taste: 'more' }], ['PUT', '/v1/me/private-session', { enabled: true }],
		['POST', '/v1/plays', { track_id: id }], ['POST', '/v1/plays/heartbeat', {}], ['POST', '/v1/credentials', { name: 'x', scopes: [] }], ['POST', '/v1/me/invites', {}], ['POST', '/v1/session/revoke-all', {}],
		['DELETE', '/v1/me/likes/session'], ['DELETE', '/v1/me/history'], ['PUT', `/v1/me/library/album/${id}`, { title: 'x', artist: 'y' }], ['POST', '/v1/billing/checkout', { plan: 'plus' }],
		['POST', '/v1/session/reauthenticate/start', {}], ['POST', '/v1/me/library/import', { items: [] }], ['POST', '/v1/me/playlists/import', { playlists: [{ local_id: 'old', name: 'Old', track_mbids: [id] }] }]
	];
	const was = await everything(B), statuses: Record<string, number> = {};
	for (const [method, path, body] of all) statuses[`${method} ${path.replace(id, ':id')}`] = await page.evaluate(async ([method, path, body, binding]) => (await fetch(path as string, {
		method: method as string, headers: { 'content-type': 'application/json', 'x-nntune-session-binding': binding as string }, ...(body ? { body: JSON.stringify(body) } : {})
	})).status, [method, path, body, binding] as const);
	note('3', { moment, writes: all.length, refused: Object.values(statuses).filter((status) => status === 412).length });
	expect(await everything(B)).toEqual(was); for (const [write, status] of Object.entries(statuses)) expect.soft(status, write).toBe(412);
});

test('4 a page from between release and way back, same member', async ({ context }) => {
	go('released'); const tab = await context.newPage(); await signIn(tab, A); await daylist(tab);
	go('back'); await works(tab, A); await press(tab, 'Add to new playlist', 5); await expect.poll(async () => (await playlistsOf(A)).length).toBe(2); await tab.waitForTimeout(2000);
	const once = await stored(A); expect(once.playlists).toBe(2);
	await tab.bringToFront(); await tab.reload(); await expect(songs(tab).first()).toBeVisible(); await quiet(tab);
	const again = tab.locator('main').getByRole('button', { name: 'Save as playlist' }), offered = await again.isVisible(); if (offered) { await again.click(); await saved(tab); await tab.waitForTimeout(1500); }
	note('4', { afterEachOnce: once, saveOfferedAgainAfterReload: offered, playlistsAfterSecondSave: (await playlistsOf(A)).length, writes: writes(0, A) }); expect(await stored(B)).toEqual(NOTHING);
});

/** Storage refuses while B signs in, and works again after that. Only on pages of the release, which have to cope with it. */
const refuse = () => { const p = Storage.prototype as any; for (const name of ['setItem', 'removeItem', 'clear']) { const real = p[name]; p[name] = function (...args: unknown[]) { if (this === window.localStorage && !(window as any).__works) throw new DOMException('no', 'QuotaExceededError'); return real.apply(this, args); }; } };
for (const storage of ['works', 'refused'] as const) for (const order of ['B signs in, then the way back', 'the way back, then B signs in'] as const) for (const action of ACTIONS)
	test(`5 a page of the release that A left open: ${action}, storage ${storage}, ${order}`, async ({ context, browser }) => {
		go('released'); const s = await both(browser), tab = await context.newPage(); await signIn(tab, A); await daylist(tab); const at = s.a.indexOf(s.only[0]!);
		if (order.startsWith('the way')) go('back');
		if (storage === 'refused') await tab.evaluate(refuse);
		await (await takesOver(context, B, storage === 'refused' ? refuse : undefined)).close(); go('back'); const was = await everything(B), from = log.length;
		if (storage === 'refused') await tab.evaluate(() => { (window as any).__works = true; });
		await tab.bringToFront(); const shown = await titlesOn(tab).catch(() => []), pressed = await press(tab, action, Math.min(at, Math.max(shown.length - 1, 0))).then(() => true, () => false); await tab.waitForTimeout(8000);
		await nothingCrossed(s); const sent = writes(from, B), after = (await everything(B)).filter((row) => !was.includes(row) && !row.startsWith('member_devices')).map((row) => row.split(' ')[0]);
		// The page may have gone over to B before the press. Then it is B's own page, and B's song.
		if (shown.join() === s.a.join()) expect(after).toEqual([]);
		note('5', { action, storage, order, listOfAShown: shown.join() === s.a.join(), pressed, sentAsB: sent, storedForB: after });
		const own = await context.newPage(); await exec(`DELETE FROM member_playlists WHERE user_id = '${B}'; DELETE FROM member_hidden WHERE user_id = '${B}'`); await daylist(own); expect(await titlesOn(own)).toEqual(s.b); await works(own, B); await nothingCrossed(s);
		expect(await stored(A)).toMatchObject({ playlists: 0, hidden: 0 });
	});

test('6 a queue of A from the release, then B signs in and the way back', async ({ context, browser }) => {
	go('released'); const s = await both(browser), tab = await context.newPage(); await signIn(tab, A); await daylist(tab);
	await press(tab, 'Play next', s.a.indexOf(s.only[0]!)); await expect.poll(() => queueOf(A), { timeout: 45_000 }).toEqual([s.only[0]]);
	go('back'); await tab.waitForTimeout(20_000); expect(await queueOf(A)).toEqual([s.only[0]]);
	await (await takesOver(context, B)).close(); await tab.bringToFront(); await tab.waitForTimeout(40_000);
	const far = await (await browser.newContext()).newPage(); await signIn(far, B); await daylist(far); await far.waitForTimeout(3000);
	note('6', { queueOfA: await queueOf(A), queueOfB: await queueOf(B) }); expect(await queueOf(B)).toEqual([]); await nothingCrossed(s);
});

test('7 fresh pages after the way back, one member after the other', async ({ context, browser }) => {
	go('back'); const s = await both(browser), tab = await context.newPage(); await signIn(tab, A); expect(await titlesOn(await daylist(tab))).toEqual(s.a); await works(tab, A); const a = await stored(A);
	await tab.getByRole('button', { name: 'Account menu' }).click(); await tab.getByRole('menuitem', { name: 'Sign out' }).click(); await tab.waitForURL(`${ORIGIN}/login`);
	await signIn(tab, B); expect(await titlesOn(await daylist(tab))).toEqual(s.b); await works(tab, B); await nothingCrossed(s);
	expect(await stored(A)).toMatchObject({ playlists: a.playlists, hidden: a.hidden }); note('7', { a: await stored(A), b: await stored(B) });
});

for (const moment of ['released', 'back'] as const) test(`8 a Save whose answer is lost, then ${moment}`, async ({ context }) => {
	go('released'); const tab = await context.newPage(); await signIn(tab, A); await daylist(tab); let lost = 0;
	fault.lose = (e) => e.method === 'POST' && e.path.startsWith('/v1/me/playlists?daylist=') && !lost++; await press(tab, 'Save as playlist', 0); await expect.poll(() => lost).toBeGreaterThan(0); go(moment); await tab.waitForTimeout(6000);
	const alone = (await playlistsOf(A)).length, again = tab.locator('main').getByRole('button', { name: 'Save as playlist' }), offered = await again.isVisible() && await again.isEnabled(); if (offered) await again.click(); await saved(tab).catch(() => {}); await tab.waitForTimeout(2000);
	note('8', { then: moment, stored: alone, saveOfferedAgain: offered, storedInTheEnd: (await playlistsOf(A)).length, writes: writes(0, A) }); expect((await playlistsOf(A)).length).toBeGreaterThan(0); if (moment === 'released') expect((await playlistsOf(A)).length).toBe(1); expect(await stored(B)).toEqual(NOTHING);
});

test('9 a playlist that only the browser has, cut off before the way back, arrives once', async ({ context }) => {
	go('released'); const tab = await context.newPage(); await signIn(tab, A); const ids = await idsOf(['Field 2 Song 1', 'Field 3 Song 1']), IMPORT = '/v1/me/playlists/import', kept = () => tab.evaluate(() => Object.entries(localStorage).filter(([key, value]) => key.startsWith('nntune.unsent.v1') || (key.startsWith('nntune.library.saved.v1') && /"(playlist|waiting)"/.test(value))).map(([key]) => key.split('.').slice(0, 3).join('.')));
	const list = async () => (await playlistsOf(A)).filter(({ name }) => name === 'Only here').length, visit = async (page = tab) => { await page.goto(`${ORIGIN}/library`); await quiet(page); await page.waitForTimeout(3000); };
	await tab.evaluate((trackIds) => { const context = sessionStorage.getItem('nntune.library.auth-context.v1'); if (!context) throw new Error('no context'); localStorage.setItem(`nntune.library.saved.v1.${context}`, JSON.stringify([{ kind: 'playlist', id: 'only-here', title: 'Only here', trackIds }])); }, ids);
	fault.cut = (e) => e.path === IMPORT; await visit(); const release = { stored: await list(), kept: await kept() }; expect(release.stored).toBe(0); expect(release.kept.length).toBeGreaterThan(0); fault.cut = undefined;
	go('back'); let from = log.length; await visit(); const back = { stored: await list(), kept: await kept(), writes: writes(from, A) };
	const other = await takesOver(context, B); await visit(other); const b = await playlistsOf(B); expect(b).toEqual([]); const keptWithB = await kept(); await other.close();
	go('released'); await (await takesOver(context, A)).close(); from = log.length; await visit(); const end = { stored: await list(), kept: await kept(), writes: writes(from, A) };
	note('9', { release, back, keptWhileBIsSignedIn: keptWithB, releasedAgain: end }); expect(back.stored + back.kept.length).toBeGreaterThan(0); expect(end.stored).toBe(1); expect(await playlistsOf(B)).toEqual([]);
});

test('10 after the way back the release goes out again', async ({ context, browser }) => {
	go('released'); const s = await both(browser), tab = await context.newPage(); await signIn(tab, A); await daylist(tab); go('back'); await daylist(tab); go('released'); await works(tab, A); note('10', { a: await stored(A) }); await nothingCrossed(s); expect(await stored(B)).toEqual(NOTHING);
});

// ---------- The library: what the web app that stays sends to the API that goes back ----------
const ALBUM = '5eea0002-0000-4000-8000-000000000032', ARTIST = '5eea0001-0000-4000-8000-00000000000a', ALBUM_NAME = 'Field Notes 10';
const keptOf = async (user: string, kind = 'album') => (await rows(`SELECT title FROM member_library_items WHERE user_id = '${user}' AND kind = '${kind}'`)).map(({ title }) => title as string);
const heart = (tab: Page) => tab.locator('main').getByRole('button', { name: 'Save to Your Library' });
const openAlbum = async (tab: Page) => { await tab.goto(`${ORIGIN}/album/${ALBUM}`); await expect(heart(tab)).toBeVisible(); await quiet(tab); };
/** The kept web app copes with an API that does not have these two. Every other write of a page of the release has to be taken. */
const KNOWN = ['404 POST /v1/me/playlists/import/key', '404 DELETE /v1/me/likes/session'];
/** What the API refused to a page of the release, reads of the member's own things too. */
const refusals = (from: number) => [...new Set(log.slice(from).filter((e) => e.named && !(Number(e.status) < 400) && (e.method !== 'GET' || e.path.startsWith('/v1/me/')))
	.map((e) => `${e.status} ${e.method} ${e.path.split('?')[0]!.replace(/[0-9a-f]{8}-[0-9a-f-]{27}|[\w-]{22}(?=\/|$)/g, ':id')}`))].filter((line) => !KNOWN.includes(line));

for (const moment of ['before', 'released', 'back'] as const) for (const kind of ['a new tab', 'a tab that was on Library'] as const) test(`11 a member saves an album in ${kind}: ${moment}`, async ({ context }) => {
	go(moment === 'back' ? 'released' : moment); const first = await context.newPage(); await signIn(first, A); go(moment);
	const tab = kind === 'a new tab' ? await context.newPage() : first; if (tab !== first) await first.close();
	const from = log.length; await openAlbum(tab); await heart(tab).click(); await expect.poll(() => keptOf(A), { timeout: 15_000 }).toEqual([ALBUM_NAME]);
	await tab.reload(); await expect(heart(tab)).toHaveAttribute('aria-pressed', 'true'); await tab.close();
	// A tab that has not been on Library yet does not know what is saved, on main too.
	const next = await context.newPage(); if (moment === 'back') go('released'); await next.goto(`${ORIGIN}/library`); await quiet(next); await openAlbum(next); await expect(heart(next)).toHaveAttribute('aria-pressed', 'true');
	expect(await keptOf(A)).toEqual([ALBUM_NAME]); if (moment !== 'before') expect(refusals(from)).toEqual([]);
});

for (const moment of ['released', 'back'] as const) test(`12 one member uses all of the library, and nothing is refused: ${moment}`, async ({ context }) => {
	test.setTimeout(240_000); go('released'); const tab = await context.newPage(); await signIn(tab, A); go(moment); const from = log.length, main = tab.locator('main');
	const seen = <T>(read: () => Promise<T>, want: T) => expect.poll(read, { timeout: 15_000 }).toEqual(want), one = async (sql: string) => Object.values((await rows(sql))[0] ?? {})[0];
	await openAlbum(tab); await heart(tab).click(); await seen(() => keptOf(A), [ALBUM_NAME]);
	await tab.goto(`${ORIGIN}/artist/${ARTIST}`); await main.getByRole('button', { name: 'Follow', exact: true }).click(); await seen(() => keptOf(A, 'artist'), ['Quiet Field 10']);
	await tab.goto(`${ORIGIN}/library`); await quiet(tab); await tab.getByRole('button', { name: `Pin ${ALBUM_NAME} to top` }).first().click(); await seen(() => one(`SELECT count(pinned_at)::int FROM member_library_items WHERE user_id = '${A}'`), 1);
	await openAlbum(tab); await heart(tab).click(); await seen(() => keptOf(A), []);
	await daylist(tab); await press(tab, 'Save as playlist', 0); await saved(tab); await press(tab, 'Hide this song', 3); await seen(() => hiddenOf(A), 1);
	const mine = `user_id = '${A}' AND name <> 'From my old player'`, id = await one(`SELECT id FROM member_playlists WHERE ${mine}`) as string, tracks = `SELECT count(*)::int FROM member_playlist_tracks WHERE playlist_id = '${id}'`, count = await one(tracks) as number;
	const pick = async (name: string) => { await main.getByRole('button', { name: 'More options', exact: true }).first().click(); await tab.getByRole('menuitem', { name }).click(); }, box = tab.getByRole('dialog');
	await tab.goto(`${ORIGIN}/playlist/${id}`); await expect(songs(tab).first()).toBeVisible(); await quiet(tab);
	await pick('Edit details'); await box.getByRole('textbox').first().fill('Renamed'); await box.getByRole('button', { name: 'Save' }).click(); await seen(() => one(`SELECT name FROM member_playlists WHERE id = '${id}'`), 'Renamed');
	await pick('Make public'); await seen(() => one(`SELECT is_public FROM member_playlists WHERE id = '${id}'`), true); await quiet(tab); await pick('Make private'); await seen(() => one(`SELECT is_public FROM member_playlists WHERE id = '${id}'`), false); await quiet(tab);
	await main.getByTestId('track-more').first().click(); await tab.getByRole('menuitem', { name: 'Remove from this playlist' }).click(); await seen(() => one(tracks), count - 1); await quiet(tab);
	await pick('Duplicate'); await seen(() => one(`SELECT count(*)::int FROM member_playlists WHERE ${mine}`), 2); await quiet(tab);
	await pick('Add to new folder'); await box.getByRole('textbox').fill('Folder'); await box.getByRole('button', { name: 'Save' }).click(); await seen(() => one(`SELECT f.name FROM member_playlists p JOIN member_playlist_folders f ON f.id = p.folder_id WHERE p.id = '${id}'`), 'Folder'); await quiet(tab);
	await pick('Delete'); await box.getByRole('button', { name: 'Delete' }).click(); await seen(() => one(`SELECT count(*)::int FROM member_playlists WHERE ${mine}`), 1); await quiet(tab);
	note('12', { moment, writes: writes(from, A) }); expect(refusals(from)).toEqual([]); expect(await stored(B)).toEqual(NOTHING);
});

for (const moment of ['released', 'back'] as const) test(`13 a write that names the sign-in of A is not made for B: ${moment}`, async ({ browser }) => {
	go(moment); const bindings: Record<string, string> = {}, tabs: Record<string, Page> = {};
	for (const user of [A, B]) { const tab = tabs[user] = await (await browser.newContext()).newPage(); await signIn(tab, user); bindings[user] = await tab.evaluate(async () => (await (await fetch('/v1/me/likes/session')).json()).session_binding as string); }
	const call = (method: string, path: string, body: unknown, header?: string) => tabs[B]!.evaluate(async ([method, path, body, header]) => { const reply = await fetch(path as string, { method: method as string, headers: { 'content-type': 'application/json', 'x-nntune-page': '1', ...(header ? { 'x-nntune-session-binding': header as string } : {}) }, ...(body ? { body: JSON.stringify(body) } : {}) }); return [reply.status, await reply.text()] as const; }, [method, path, body, header] as const);
	const list = JSON.parse((await call('POST', '/v1/me/playlists', { name: 'Of B' }))[1]).id as string, album = `/v1/me/library/album/${ALBUM}`, item = { title: 'x', subtitle: '', art_path: null };
	const all = (named: string): [string, string, unknown?, string?][] => [
		['POST', '/v1/me/library/import', { session_binding: named, items: [{ kind: 'album', id: ALBUM, ...item, saved_at: 5 }] }], ['PUT', album, item, named], ['PUT', `${album}/pin`, { pinned: true }, named], ['DELETE', album, undefined, named],
		['POST', '/v1/me/playlists/import', { session_binding: named, playlists: [{ local_id: 'x', name: 'X', track_mbids: [] }] }], ['PATCH', `/v1/me/playlists/${list}`, { name: 'New name' }, named], ['POST', '/v1/me/devices/sync', { device_id: 'tab-1', label: 'Chrome', kind: 'desktop' }, named]
	];
	await exec(`DELETE FROM member_devices`); const was = await everything(B), refused = [], taken = [];
	for (const [method, path, body, header] of all(bindings[A]!)) refused.push((await call(method, path, body, header))[0]);
	expect(refused).toEqual(all('').map(() => 412)); expect(await everything(B)).toEqual(was);
	for (const [method, path, body, header] of all(bindings[B]!)) taken.push((await call(method, path, body, header))[0]);
	note('13', { moment, refused, taken }); expect(taken.filter((status) => status >= 300)).toEqual([]);
});

for (const moment of ['released', 'back'] as const) for (const storage of ['works', 'refused'] as const) test(`14 an album save of A that still waits when B signs in: ${moment}, storage ${storage}`, async ({ context }) => {
	go('released'); const tab = await context.newPage(); await signIn(tab, A); go(moment); const list = Promise.withResolvers<void>();
	await tab.route((url) => url.pathname === `/v1/artists/${ARTIST}`, async (route) => { await list.promise; await route.continue(); }); await tab.goto(`${ORIGIN}/album/${ALBUM}`); await heart(tab).click(); await tab.waitForTimeout(500); expect(await keptOf(A)).toEqual([]);
	if (storage === 'refused') await tab.evaluate(refuse);
	await (await takesOver(context, B, storage === 'refused' ? refuse : undefined)).close(); if (storage === 'refused') await tab.evaluate(() => { (window as any).__works = true; });
	list.resolve(); await tab.waitForTimeout(6000); expect(await keptOf(B)).toEqual([]);
	const own = await context.newPage(); await openAlbum(own); await expect(heart(own)).toHaveAttribute('aria-pressed', 'false'); await heart(own).click(); await expect.poll(() => keptOf(B), { timeout: 15_000 }).toEqual([ALBUM_NAME]);
	note('14', { moment, storage, a: await keptOf(A), b: await keptOf(B) });
});

test('15 a playlist that only the browser has, first seen after the way back, goes to its member', async ({ context }) => {
	go('released'); const tab = await context.newPage(); await signIn(tab, A); go('back'); const ids = await idsOf(['Field 2 Song 1', 'Field 3 Song 1']);
	await tab.evaluate((trackIds) => { const context = sessionStorage.getItem('nntune.library.auth-context.v1'); if (!context) throw new Error('no context'); localStorage.setItem(`nntune.library.saved.v1.${context}`, JSON.stringify([{ kind: 'playlist', id: 'only-here', title: 'Only here', trackIds }])); }, ids);
	const from = log.length, list = async (user: string) => (await playlistsOf(user)).filter(({ name }) => name === 'Only here').length; await tab.goto(`${ORIGIN}/library`); await quiet(tab); await expect.poll(() => list(A), { timeout: 15_000 }).toBe(1); expect(refusals(from)).toEqual([]);
	await (await takesOver(context, B)).close(); go('released'); await (await takesOver(context, A)).close(); await tab.goto(`${ORIGIN}/library`); await quiet(tab); await tab.waitForTimeout(3000);
	expect([await list(A), await list(B)]).toEqual([1, 0]);
});
