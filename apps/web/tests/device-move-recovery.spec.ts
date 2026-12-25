import { expect, type BrowserContext, type Page } from '@playwright/test';
import { privateStagingAudio } from '../../../e2e/helpers/private-staging-fixture.js';
import { serveFlac, test } from './helpers/private-music-fixture.js';

// Two real pages of one member: one plays as the phone, the other controls it. A tablet is listed too, and never starts anything.
const song = (n: number) => `cccccccc-0000-4000-8000-00000000000${n}`;
const songs = [1, 2, 3, 4].map((n) => ({ mbid: song(n), track_id: song(n), title: `Song ${n}`, artist: 'Fixture Band', artist_mbid: null, release_mbid: null, release: null,
	year: 2025, duration_ms: 14_000, medium_no: 1, track_no: n, art_url: null, available: true }));
const binding = `${'B'.repeat(42)}A`;
const COMMAND_LIFE_MS = 30_000, LIVE_MS = 45_000, THROTTLE_MS = 250;
const wait = (ms: number) => new Promise<void>((resolve) => setTimeout(resolve, ms));

type State = { track_id: string | null; position_ms: number; paused: boolean; volume: number };
type Row = { label: string; kind: string; state?: State; stateAt: number; seenAt: number };
type Command = { id: number; target: string; kind: string; args: { track_id?: string }; at: number };

/** The Worker's device store: a sync writes the report, then lists the devices, then takes the commands, each as its own step. */
function deviceService() {
	const rows = new Map<string, Row>(), queued: Command[] = [], sent: Command[] = [], trace: string[] = [];
	/** The song each device was last shown with, to the page here. */
	const shown = new Map<string, string | null | undefined>();
	const began = performance.now(), waiting = new Set<() => void>();
	const log = (text: string) => { trace.push(`${Math.round(performance.now() - began)} ${text}`); for (const check of waiting) check(); };
	let id = 0;
	return {
		rows, sent, trace,
		shown: (target: string) => shown.get(target),
		/** The commands `target` was sent, oldest first. */
		to: (target: string) => sent.filter((command) => command.target === target).map(({ kind }) => kind),
		when: (check: () => boolean) => new Promise<void>((resolve) => {
			const run = () => { if (check()) { waiting.delete(run); resolve(); } };
			waiting.add(run);
			run();
		}),
		async sync({ device_id, state }: { device_id: string; state?: State }, name: string) {
			const now = performance.now(), before = rows.get(device_id);
			if (before && before.seenAt > now - THROTTLE_MS) return undefined;
			rows.set(device_id, { label: name, kind: name === 'Phone' ? 'phone' : 'desktop', state: state ?? before?.state, stateAt: state ? now : before?.stateAt ?? now, seenAt: now });
			if (state) log(`${name} reports ${state.track_id?.at(-1)} ${state.paused ? 'paused' : 'playing'} at ${state.position_ms}`);
			await wait(2);
			const listed = performance.now();
			const devices = [...rows].filter(([, row]) => row.seenAt > listed - LIVE_MS).map(([key, row]) => ({ device_id: key, label: row.label, kind: row.kind, is_self: key === device_id,
				seen_ago_ms: Math.floor(listed - Math.min(listed, row.seenAt)), state: row.state ? { ...row.state, state_ago_ms: Math.floor(listed - row.stateAt) } : null }));
			if (name === 'Here') {
				for (const device of devices) shown.set(device.device_id, device.state?.track_id);
				log('Here is shown the list');
			}
			await wait(2);
			const commands = queued.filter(({ target, at }) => target === device_id && at > performance.now() - COMMAND_LIFE_MS);
			for (const command of commands) queued.splice(queued.indexOf(command), 1);
			if (commands.length) log(`${name} takes ${commands.map(({ kind }) => kind).join(', ')}`);
			return { poll_hint_ms: 2_000, devices, commands: commands.map(({ id, kind, args }) => ({ id, kind, args })) };
		},
		command(target: string, kind: string, args: Command['args']) {
			const command = { id: ++id, target, kind, args, at: performance.now() };
			queued.push(command);
			sent.push(command);
			log(`${rows.get(target)?.label} is sent ${kind}`);
		}
	};
}

const TABLET = 'tablet-1';
const captureSystemControls = (page: Page) => page.addInitScript(() => {
	const kept: Record<string, unknown> = (window as unknown as { system: Record<string, unknown> }).system = {};
	const set = MediaSession.prototype.setActionHandler;
	MediaSession.prototype.setActionHandler = function (name, handler) { kept[name] = handler; return set.call(this, name, handler); };
});
const bar = (page: Page) => page.getByRole('region', { name: 'Listening on another device' });
const press = (page: Page, name: string) => bar(page).getByRole('button', { name, exact: true }).click();
const sound = (page: Page) => page.evaluate(() => {
	const audio = [...document.querySelectorAll('audio')].find((audio) => !audio.paused && !audio.error);
	return audio && { src: audio.currentSrc, time: audio.currentTime };
});

const pick = (page: Page, n: number) => page.getByRole('main').getByRole('list').getByRole('listitem').filter({ hasText: `Song ${n}` }).first().dblclick();

/** The phone plays song 2, and this page shows it in its bar. */
async function besidePhone(context: BrowserContext, here: Page, origin: string) {
	const service = deviceService(), phone = await context.newPage();
	const lag = { /** Before the phone's report arrives. */ phone: 0, /** Each way, for every report and command. */ network: 0, /** Answer a command to the phone only once the phone has taken it. */ answer: false };
	let refuse: Promise<void> | undefined;
	service.rows.set(TABLET, { label: 'Tablet', kind: 'tablet', stateAt: 0, seenAt: Infinity });
	const [{ body: audio }] = privateStagingAudio();
	const replies: Record<string, unknown> = {
		'/v1/charts/tracks/week': { items: songs.map((track, index) => ({ rank: index + 1, plays: 1, track })) },
		'/v1/charts/albums/week': { items: [] },
		'/v1/me/likes/session': { session_binding: binding, items: [] },
		'/v1/me/taste/session': { session_binding: binding, items: [] },
		'/v1/me/likes': { session_binding: binding, items: [] },
		'/v1/me/hidden': { tracks: [], artists: [] },
		'/api/library': [],
		...Object.fromEntries(songs.map((track) => [`/v1/tracks/${track.mbid}`, track]))
	};
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.route((url) => url.origin === origin && (url.pathname.startsWith('/v1/') || url.pathname === '/api/library'), async (route) => {
		const request = route.request(), { pathname } = new URL(request.url());
		if (pathname === '/v1/auth/magic/finish') return route.fulfill({ headers: { 'set-cookie': 'sid=B; Path=/; HttpOnly; SameSite=Lax' }, json: { ok: true, email: 'B@example.test' } });
		if (!(await request.headerValue('cookie'))?.includes('sid=B')) return route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'x', retryable: false } });
		if (pathname.startsWith('/v1/plays/media/')) return serveFlac(route, audio);
		if (pathname === '/v1/plays') {
			const { track_id: trackId, session_id: playbackSessionId } = request.postDataJSON();
			return route.fulfill({ json: { sessionBinding: binding, playbackSessionId, trackId, playId: 'synthetic_play', durationMs: 14_000 } });
		}
		if (pathname.startsWith('/v1/me/devices/')) await wait(lag.network);
		if (pathname === '/v1/me/devices/sync') {
			const isPhone = request.frame().page() === phone;
			if (isPhone) await wait(lag.phone);
			const reply = await service.sync(request.postDataJSON(), isPhone ? 'Phone' : 'Here');
			await wait(lag.network);
			return reply ? route.fulfill({ json: reply }) : route.fulfill({ status: 429, headers: { 'retry-after': '1' }, json: { code: 'rate_limited', message: 'x', retryable: true } });
		}
		const target = /^\/v1\/me\/devices\/([^/]+)\/commands$/.exec(pathname)?.[1];
		if (target) {
			const { kind, args } = request.postDataJSON();
			if (target === TABLET && refuse) {
				await refuse;
				if (kind === 'pause') service.command(target, kind, args);
				return route.fulfill({ status: 503, json: { code: 'unavailable', message: 'x', retryable: true } });
			}
			service.command(target, kind, args);
			if (lag.answer && target !== TABLET) await service.when(() => service.trace.at(-1)!.includes('Phone takes'));
			await wait(lag.network);
			return route.fulfill({ status: 202, json: { ok: true } });
		}
		if (replies[pathname]) return route.fulfill({ headers: { 'x-nntune-session-binding': binding }, json: replies[pathname] });
		return route.fulfill({ status: 404, json: { code: 'not_found', message: 'x', retryable: false } });
	});
	await captureSystemControls(phone);
	// The app shows its plan limit notice for any 429, so also for the store's own throttle. That is not what these cases are about.
	await context.addInitScript(() => {
		const show = HTMLDialogElement.prototype.showModal;
		HTMLDialogElement.prototype.showModal = function () { if (this.dataset['testid'] !== 'plan-limit-notice') show.call(this); };
	});
	const start = async (page: Page, n: number) => {
		await page.goto(`${origin}/browse/charts/songs`);
		await pick(page, n);
		await expect.poll(async () => (await sound(page))?.src).toContain(song(n));
	};
	await here.goto(`${origin}/auth/magic?token=B`);
	await here.getByRole('button', { name: /sign in with this link/i }).click();
	await here.waitForURL('**/library');
	// The picker shows once this page has a song of its own.
	await start(here, 1);
	await here.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Pause', exact: true }).click();
	await start(phone, 2);
	await expect(bar(here)).toContainText('Song 2', { timeout: 10_000 });
	const device = () => [...service.rows].find(([, { label }]) => label === 'Phone')![0];
	return {
		service, phone, lag, here, device,
		sent: () => service.to(device()),
		report: () => service.rows.get(device())!.state!,
		/** The tablet refuses the move `ms` after it is asked, and says no to anything else. */
		refuseAfter: (ms: number) => { refuse = service.when(() => service.to(device()).at(-1) === 'pause').then(() => wait(ms)); }
	};
}
type Kit = Awaited<ReturnType<typeof besidePhone>>;

async function moveToTablet(here: Page, ready?: Promise<void>) {
	await here.locator('[data-testid^="connect-trigger"]:visible').first().click();
	await ready;
	await here.locator('[data-testid^="connect-device"]:visible').filter({ hasText: 'Tablet' }).click();
}
/** The same press without opening the picker, for cases that must act before the phone's next report. */
const moveToTabletAtOnce = (here: Page) => here.evaluate(() =>
	[...document.querySelectorAll<HTMLElement>('[data-testid^="connect-device"]')].find((row) => row.textContent!.includes('Tablet'))!.click());
/** A move that fails is taken back from the tablet. */
const moveFails = ({ service }: Kit) => service.when(() => service.to(TABLET).at(-1) === 'pause');
/** The phone sounds song `n`, and its time moves on. */
async function expectAdvances(phone: Page, n: number) {
	const time = async () => { const now = await sound(phone); return now?.src.includes(song(n)) ? now.time : 0; };
	await expect.poll(time, { timeout: 8_000 }).toBeGreaterThan(0);
	const before = await time();
	await expect.poll(time).toBeGreaterThan(before + 0.3);
}
/** Long enough for the phone to take any command that is still on its way. */
const settle = (page: Page) => page.waitForTimeout(3_500);
async function expectStaysSilent({ phone, sent }: Kit) {
	const before = sent().length;
	await settle(phone);
	expect(await sound(phone)).toBeUndefined();
	expect(sent()).toHaveLength(before);
}
/** The member presses Pause on the phone. True if the phone was still sounding, so the press is what stopped it. */
const pauseOnPhone = (phone: Page) => phone.evaluate(() => {
	const sounding = [...document.querySelectorAll('audio')].some((audio) => !audio.paused);
	(window as unknown as { system: { pause(): void } }).system.pause();
	return sounding;
});

test.use({ viewport: { width: 1440, height: 900 } });
let kit: Kit;
test.beforeEach(async ({ context, page, origin }) => { test.setTimeout(75_000); kit = await besidePhone(context, page, origin); });
test.afterEach(async ({}, info) => { await info.attach('trace', { body: kit.service.trace.join('\n'), contentType: 'text/plain' }); if (info.status !== info.expectedStatus) console.log(`${info.title}\n${kit.service.trace.join('\n')}`); });

/** The phone is paused from the bar here, and this page has seen it. */
async function pausedFromHere({ here, phone, report }: Kit) {
	await press(here, 'Pause');
	await expect.poll(() => report().paused).toBe(true);
	expect(await sound(phone)).toBeUndefined();
	await here.waitForTimeout(2_300);
}

for (const delay of [0, 1_000]) for (const how of ['refused late', 'unconfirmed'] as const) for (const reports of ['', ', with slow reports']) {
	test(`Play in the bar, then a move ${delay} ms later that is ${how}, leaves the phone playing${reports}`, async () => {
		const { here, phone, lag, sent, refuseAfter } = kit;
		await pausedFromHere(kit);
		if (reports) lag.phone = 1_500;
		await press(here, 'Play');
		await expect(bar(here).getByRole('button', { name: 'Pause', exact: true })).toBeVisible();
		await here.waitForTimeout(delay);
		if (how === 'refused late') refuseAfter(5_000);
		await moveToTablet(here);
		await moveFails(kit);
		await expectAdvances(phone, 2);
		expect(sent()).toEqual(['pause', 'play', 'pause', 'play']);
	});
}

test('a member who pauses the phone after a failed move gave playback back is left alone', async () => {
	const { here, phone } = kit;
	await pausedFromHere(kit);
	await press(here, 'Play');
	await moveToTablet(here);
	await moveFails(kit);
	await expectAdvances(phone, 2);
	expect(await pauseOnPhone(phone)).toBe(true);
	await expectStaysSilent(kit);
});

/** How reports and commands travel. Whatever the phone reports, and whenever, it goes on when a move fails. */
const networks = [['', {}], [', with reports 700 ms late', { phone: 700 }], [', over a network with a 60 ms delay', { network: 60 }]] as const;
/** The tablet never starts the song, or when this page has waited long enough for the phone's reports, refuses it. */
function travel({ lag, refuseAfter }: Kit, how: (typeof networks)[number][1]) {
	Object.assign(lag, how);
	if (lag.phone || lag.network) refuseAfter(5_000);
}
const seek = (phone: Page, seconds: number) => phone.evaluate((to) => document.querySelectorAll('audio').forEach((audio) => { audio.currentTime = to < 0 ? audio.duration + to : to; }), seconds);
const starts = (phone: Page, n: number) => phone.waitForFunction((id) => [...document.querySelectorAll('audio')].some((audio) => !audio.paused && audio.currentSrc.includes(id)), song(n), { polling: 10 });

/** Keeps the phone near the start of its song until `work` is done. Previous starts a song over once it has played for three seconds, and a late report can take that long. */
async function whileEarly(phone: Page, work: () => Promise<unknown>) {
	const timer = await phone.evaluate(() => {
		const early = () => document.querySelectorAll('audio').forEach((audio) => { if (audio.currentTime > 1.5) audio.currentTime = 0.5; });
		early();
		return window.setInterval(early, 50);
	});
	await work();
	await phone.evaluate((id) => clearInterval(id), timer);
}

/** Presses `name` in the bar, and moves to the tablet once the phone has done it but this page still shows the old song. */
async function stepThenMove({ here, phone }: Kit, name: 'Next' | 'Previous', n: number, move = moveToTablet) {
	await whileEarly(phone, async () => {
		await press(here, name);
		await starts(phone, n);
	});
	await move(here);
}
/** Presses both in the bar, the second as soon as the phone has done the first and this page still shows song 2, then moves as soon as the phone has done the second. */
async function stepTwiceThenMove({ here, phone, service, device, lag }: Kit, [first, n]: Choice, [second, m]: Choice, behind = false) {
	await whileEarly(phone, async () => {
		await press(here, first);
		await starts(phone, n);
		await expect(bar(here)).toContainText('Song 2');
		await press(here, second);
		await starts(phone, m);
	});
	// Opening the picker asks for the list again, which has the first press but not yet the second. Without it this page still has neither.
	if (behind) await moveToTabletAtOnce(here);
	else await moveToTablet(here, lag.phone || lag.network ? undefined : service.when(() => service.shown(device()) === song(n)));
}
type Choice = readonly ['Next' | 'Previous', number];

for (const [over, how] of networks) {
	for (const [name, n] of [['Next', 3], ['Previous', 1]] as const) {
		test(`${name} in the bar, then a move that fails, leaves the phone playing the song it went to${over}`, async () => {
			const { phone, sent } = kit;
			travel(kit, how);
			await stepThenMove(kit, name, n);
			await moveFails(kit);
			await expectAdvances(phone, n);
			expect(sent()).toEqual([name.toLowerCase(), 'pause', 'play']);
		});
	}

	for (const [first, second, behind] of [
		[['Next', 3], ['Next', 4], false], [['Next', 3], ['Previous', 2], false], [['Previous', 1], ['Next', 2], false], [['Next', 3], ['Previous', 2], true]
	] as const) {
		test(`${first[0]} then ${second[0]}, then a move that fails while the bar shows ${behind ? 'neither' : 'only the first'}, leaves the phone playing the second choice${over}`, async () => {
			const { here, phone, sent } = kit;
			travel(kit, how);
			await stepTwiceThenMove(kit, first, second, behind);
			await moveFails(kit);
			await expectAdvances(phone, second[1]);
			await settle(here);
			expect(sent()).toEqual([first[0].toLowerCase(), second[0].toLowerCase(), 'pause', 'play']);
		});
	}

	test(`a song that ends on the phone just before a move that fails leaves the phone playing the next one${over}`, async () => {
		const { here, phone, sent } = kit;
		travel(kit, how);
		await seek(phone, -0.4);
		await starts(phone, 3);
		await moveToTabletAtOnce(here);
		await moveFails(kit);
		await expectAdvances(phone, 3);
		expect(sent()).toEqual(['pause', 'play']);
	});

	test(`a song that ends on the phone during a move that fails leaves the phone playing${over}`, async () => {
		const { here, phone, sent } = kit;
		travel(kit, how);
		await seek(phone, -0.4);
		await moveToTabletAtOnce(here);
		await moveFails(kit);
		await expect.poll(() => sound(phone), { timeout: 8_000 }).toBeTruthy();
		expect(sent()).toEqual(['pause', 'play']);
	});

	test(`a song that ends on the phone just before a Next leaves the phone playing what Next chose${over}`, async () => {
		const { here, phone, sent } = kit;
		travel(kit, how);
		await seek(phone, -0.4);
		await starts(phone, 3);
		await expect(bar(here)).toContainText('Song 2');
		await press(here, 'Next');
		await starts(phone, 4);
		await moveToTablet(here);
		await moveFails(kit);
		await expectAdvances(phone, 4);
		expect(sent()).toEqual(['next', 'pause', 'play']);
	});
}

for (const [name, from] of [['Next', 0.5], ['Previous', 0.5], ['Previous, which starts the song over,', 5]] as const) {
	test(`${name} in the bar and a move at once, taken by the phone together, leaves it playing`, async () => {
		const { here, phone, service, sent } = kit, key = name.split(',')[0]!;
		await seek(phone, from);
		// Right after a report, so the next one is up to two seconds away.
		const reports = () => service.trace.filter((line) => line.includes('Phone reports')).length, before = reports();
		await service.when(() => reports() > before);
		await press(here, key);
		await moveToTablet(here);
		await moveFails(kit);
		// The pause reaches the phone while the other song still waits for its grant, so the phone stays on the one it had.
		await expectAdvances(phone, 2);
		expect(sent()).toEqual([key.toLowerCase(), 'pause', 'play']);
	});
}

test('a phone whose report overlaps the move’s own pause goes on after Next', async () => {
	const { phone, lag, sent } = kit;
	await stepThenMove(kit, 'Next', 3, (page) => { lag.answer = true; return moveToTabletAtOnce(page); });
	await moveFails(kit);
	await expectAdvances(phone, 3);
	expect(sent()).toEqual(['next', 'pause', 'play']);
});
