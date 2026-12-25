import AxeBuilder from '@axe-core/playwright';
import { fileURLToPath } from 'node:url';
import { expect, test as base, type Browser, type BrowserContext, type Locator, type Page } from '@playwright/test';
import { preview } from 'vite';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { deviceStore } from './helpers/device-store.js';
import { openQueue, pageAction } from './helpers/library-page.js';
import { fixtureCookie, serveRangedAudio } from './helpers/private-music-fixture.js';

// Two of a member's devices, a desktop and a phone-sized Chromium, share one in-memory device store. Audio is
// runtime-generated tones; nothing leaves the loopback origin.
const binding = 'A'.repeat(43);
const { library, player: contract } = PRIVATE_MUSIC;
const SECONDS = 120;
// More than the 100 entries a handoff once carried.
const TRACKS = Array.from({ length: 110 }, (_, i) => ({
	id: `00000000-0000-4000-8000-${String(i + 1).padStart(12, '0')}`, title: `Tone ${String(i + 1).padStart(3, '0')}`
}));
const PHONE_UA = 'Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.0 Mobile/15E148 Safari/604.1';

function tone(hz: number): Buffer {
	const rate = 8_000, samples = rate * SECONDS, wav = Buffer.alloc(44 + samples * 2);
	wav.write('RIFF', 0); wav.writeUInt32LE(36 + samples * 2, 4); wav.write('WAVEfmt ', 8);
	wav.writeUInt32LE(16, 16); wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22); wav.writeUInt32LE(rate, 24);
	wav.writeUInt32LE(rate * 2, 28); wav.writeUInt16LE(2, 32); wav.writeUInt16LE(16, 34); wav.write('data', 36);
	wav.writeUInt32LE(samples * 2, 40);
	for (let n = 0; n < samples; n++) wav.writeInt16LE(Math.round(3_000 * Math.sin((2 * Math.PI * hz * n) / rate)), 44 + n * 2);
	return wav;
}

const test = base.extend<{ origin: string }>({
	origin: async ({}, use) => {
		const previous = process.env['PUBLIC_BROWSER_PLAYBACK'];
		process.env['PUBLIC_BROWSER_PLAYBACK'] = '1';
		const server = await preview({ root: fileURLToPath(new URL('../', import.meta.url)), mode: 'browser-fixtures',
			preview: { host: '127.0.0.1', port: 0 } }).finally(() => {
			if (previous === undefined) delete process.env['PUBLIC_BROWSER_PLAYBACK'];
			else process.env['PUBLIC_BROWSER_PLAYBACK'] = previous;
		});
		try {
			const address = server.httpServer.address();
			if (!address || typeof address === 'string') throw new Error('Missing fixture address');
			await use(`http://127.0.0.1:${address.port}`);
		} finally {
			await server.close();
		}
	}
});
test.use({ serviceWorkers: 'block', actionTimeout: 15_000 });

async function device(browser: Browser, origin: string, store: ReturnType<typeof deviceStore>, phone: boolean) {
	const context: BrowserContext = await browser.newContext(phone
		? { viewport: { width: 390, height: 844 }, userAgent: PHONE_UA, isMobile: true, hasTouch: true, serviceWorkers: 'block' }
		: { viewport: { width: 1280, height: 800 }, serviceWorkers: 'block' });
	const audio = new Map<string, Buffer>();
	const grants: { track_id: string }[] = [];
	const link = { up: true, devices: true };
	await context.route('**/*', (route) => new URL(route.request().url()).origin === origin ? route.continue() : route.abort());
	await context.addCookies([{ name: fixtureCookie, value: 'synthetic-listener', url: origin, httpOnly: true }]);
	await context.route(`${origin}/v1/me/likes/session`, (route) => route.fulfill({ json: { session_binding: binding } }));
	await context.route(origin + library.api, (route) => route.fulfill({ headers: { 'x-nntune-session-binding': binding },
		json: TRACKS.map(({ id, title }) => ({ id, title, duration_ms: SECONDS * 1000 })) }));
	// A fixed 60 ms per catalogue read stands in for network time, so the timing compares the reads a handoff waits on.
	await context.route(`${origin}/v1/tracks/*`, async (route) => {
		await new Promise((done) => setTimeout(done, 60));
		const id = new URL(route.request().url()).pathname.split('/').pop()!;
		const track = TRACKS.find((row) => row.id === id);
		return track ? route.fulfill({ json: { mbid: id, title: track.title, artist: 'Fixture Band', available: true, duration_ms: SECONDS * 1000 } })
			: route.fulfill({ status: 404 });
	});
	await context.route(`${origin}/v1/me/devices/**`, (route) => {
		if (!link.up || !link.devices) return route.abort('internetdisconnected');
		return store.answer(route);
	});
	await context.route(origin + contract.plays, (route) => {
		if (!link.up) return route.abort('internetdisconnected');
		const { track_id, session_id, play_id, check, device } = route.request().postDataJSON();
		const index = TRACKS.findIndex(({ id }) => id === track_id);
		if (index < 0) return route.fulfill({ status: 404 });
		if (check) return route.fulfill({ json: { turnstile: null } });
		const stop = device && store.report(session_id, device);
		if (stop || device?.state.paused) return route.fulfill({ json: { stop } });
		const playId = `private_browser_${String.fromCharCode(97 + (index % 26)).repeat(22)}`;
		audio.set(`${origin}${contract.plays}/media/${track_id}/${session_id}/${playId}`, tone(200 + index * 20));
		if (!play_id) grants.push({ track_id });
		return route.fulfill({ json: { trackId: track_id, playbackSessionId: session_id, sessionBinding: binding, playId, durationMs: SECONDS * 1000 } });
	});
	await context.route(`${origin}${contract.plays}/media/**`, (route) => {
		const body = audio.get(route.request().url());
		return body ? serveRangedAudio(route, body, 'audio/wav') : route.fulfill({ status: 404 });
	});
	const page = await context.newPage();
	await page.goto(origin + library.path);
	await expect(page.getByTestId(library.item)).toHaveCount(TRACKS.length);
	return { context, page, phone, grants, link, ...probes(page) };
}

function probes(page: Page) {
	const media = page.getByTestId(contract.audio);
	const sounding = async () => (await media.count()) > 0 &&
		media.evaluate((a: HTMLAudioElement) => !a.paused && !a.ended && a.currentTime > 0).catch(() => false);
	const position = () => media.evaluate((a: HTMLAudioElement) => a.currentTime);
	const source = () => media.getAttribute('src');
	const queue = () => page.evaluate(() => {
		for (let i = 0; i < sessionStorage.length; i++) {
			const raw = sessionStorage.getItem(sessionStorage.key(i)!) ?? '';
			if (raw.includes('"orderIds"')) {
				const { orderIds, currentId } = JSON.parse(raw) as { orderIds: string[]; currentId: string };
				return orderIds.slice(orderIds.indexOf(currentId));
			}
		}
		return [];
	});
	return { sounding, position, source, queue };
}

type Device = Awaited<ReturnType<typeof device>>;

// A phone's mini player shows only play and pause; the member opens Now Playing for the rest.
async function reach(page: Page, control: Locator) {
	const shown = control.filter({ visible: true }).first();
	if (!(await shown.count())) await page.locator('#nt-player-track').click();
	await expect(shown, 'the control is reachable on this device').toBeVisible({ timeout: 10_000 });
	return shown;
}

// A phone's queue is its own page, reached from Now Playing; a computer's opens beside the player.
async function showQueue(page: Page) {
	if ((page.viewportSize()?.width ?? 0) >= 800) return openQueue(page);
	await page.locator('#nt-player-track').click();
	const link = page.getByRole('link', { name: 'Queue', exact: true });
	await link.focus();
	await page.keyboard.press('Enter');
	await expect(page.getByRole('list', { name: 'Playback queue' })).toBeVisible();
}

// Keyboard only: open the picker, walk to the other device's row and choose it.
async function moveTo(from: Device, label: RegExp) {
	const trigger = await reach(from.page, from.page.getByRole('button', { name: 'Connect to a device' }));
	await trigger.focus();
	await from.page.keyboard.press('Enter');
	const picker = from.page.getByRole('dialog', { name: 'Connect to a device' });
	await expect(picker).toBeVisible();
	await expect(picker.getByRole('button', { name: /Current device/ })).toBeFocused();
	const row = picker.getByRole('button', { name: label });
	await expect(row).toBeVisible({ timeout: 20_000 });
	for (let i = 0; i < 4 && !(await row.evaluate((el) => el === document.activeElement)); i++) await from.page.keyboard.press('Tab');
	await expect(row).toBeFocused();
	expect((await new AxeBuilder({ page: from.page }).include('[role="dialog"][aria-label="Connect to a device"]:popover-open').analyze()).violations).toEqual([]);
	const at = await from.position();
	const started = Date.now();
	await from.page.keyboard.press('Enter');
	return { at, started };
}

async function landed(to: Device, from: Device, move: { at: number; started: number }) {
	await expect.poll(to.sounding, { timeout: 30_000 }).toBe(true);
	const ms = Date.now() - move.started;
	const at = await to.position();
	expect(at).toBeGreaterThanOrEqual(move.at - 1);
	expect(at).toBeLessThanOrEqual(move.at + ms / 1000 + 2);
	await expect.poll(from.sounding, { timeout: 25_000 }).toBe(false);
	await expect(from.page.getByRole('region', { name: 'Listening on another device' })).toBeVisible({ timeout: 20_000 });
	expect((await new AxeBuilder({ page: from.page }).include('[data-testid="listening-bar"]').analyze()).violations).toEqual([]);
	return ms;
}

// Samples both devices until playback has moved; at no sample may both be sounding.
async function handover(to: Device, from: Device) {
	for (const end = Date.now() + 40_000; Date.now() < end; await to.page.waitForTimeout(100)) {
		const now = [await to.sounding(), await from.sounding()];
		expect(now, 'only one device plays').not.toEqual([true, true]);
		if (now[0] && !now[1]) return;
	}
	throw new Error('Playback did not move');
}

async function pair(browser: Browser, origin: string) {
	const store = deviceStore();
	const computer = await device(browser, origin, store, false);
	const phone = await device(browser, origin, store, true);
	await computer.page.getByRole('button', { name: `2. Play ${TRACKS[1]!.title}`, exact: true }).click();
	await expect.poll(computer.sounding).toBe(true);
	await expect.poll(computer.position).toBeGreaterThan(3);
	return { store, computer, phone, close: async () => { await computer.context.close(); await phone.context.close(); } };
}

const ids = TRACKS.map(({ id }) => id);

test('the whole queue moves between a phone and a computer both ways, after a reorder and past the twentieth entry', async ({ browser, origin }) => {
	test.setTimeout(240_000);
	const { store, computer, phone, close } = await pair(browser, origin);
	const timings: number[] = [];
	try {
		// Computer to phone, mid-track: same entry, place and the whole rest of the queue.
		timings.push(await landed(phone, computer, await moveTo(computer, /Safari on iPhone/)));
		await expect.poll(phone.queue, { timeout: 20_000 }).toEqual(ids.slice(1));
		expect(store.transfers.at(-1)!.queue).toHaveLength(TRACKS.length - 1);
		expect(phone.grants.at(-1)).toEqual({ track_id: ids[1] });
		await expect(computer.page.getByRole('region', { name: 'Listening on another device' }).getByRole('status'))
			.toHaveText('Listening on Safari on iPhone');

		// Phone back to computer from the phone's own picker.
		await expect.poll(phone.position).toBeGreaterThan((await phone.position()) + 1);
		timings.push(await landed(computer, phone, await moveTo(phone, /Chrome on Linux/)));
		await expect.poll(computer.queue, { timeout: 20_000 }).toEqual(ids.slice(1));

		// Reorder on the computer by keyboard: the fifth entry moves up to play next.
		await openQueue(computer.page);
		const moved = TRACKS[5]!;
		const up = computer.page.getByRole('button', { name: `Move ${moved.title} up`, exact: true });
		for (let i = 0; i < 3; i++) { await up.focus(); await computer.page.keyboard.press('Enter'); }
		const reordered = [ids[1]!, moved.id, ...ids.slice(2, 5), ...ids.slice(6)];
		await expect.poll(computer.queue).toEqual(reordered);

		timings.push(await landed(phone, computer, await moveTo(computer, /Safari on iPhone/)));
		await expect.poll(phone.queue, { timeout: 20_000 }).toEqual(reordered);

		// Play past the twentieth entry on the phone.
		const next = await reach(phone.page, phone.page.getByRole('button', { name: 'Next track', exact: true }));
		for (let i = 0; i < 21; i++) {
			await next.focus(); await phone.page.keyboard.press('Enter');
			await expect.poll(async () => phone.grants.at(-1)?.track_id).toBe(reordered[i + 1]);
			await expect.poll(phone.sounding).toBe(true);
		}

		timings.push(await landed(computer, phone, await moveTo(phone, /Chrome on Linux/)));
		await expect.poll(computer.queue, { timeout: 20_000 }).toEqual(reordered.slice(21));

		// Through to the final entry, which plays its own audio.
		await openQueue(computer.page);
		const final = computer.page.getByRole('button', { name: new RegExp(`^Play ${TRACKS.at(-1)!.title}`) });
		await final.focus(); await computer.page.keyboard.press('Enter');
		await expect.poll(async () => computer.grants.at(-1)?.track_id).toBe(ids.at(-1));
		await expect.poll(computer.sounding).toBe(true);
		console.log(`Handoff ms: ${timings.join(' ')}`);
	} finally {
		await close();
	}
});

test('Play here takes the order the playing phone has, on a computer that held an older copy and on a fresh tab', async ({ browser, origin }) => {
	test.setTimeout(180_000);
	const { store, computer, phone, close } = await pair(browser, origin);
	const fresh = await device(browser, origin, store, false);
	try {
		await landed(phone, computer, await moveTo(computer, /Safari on iPhone/));
		// The phone reorders by keyboard after the handoff; the computer's own copy is now stale.
		await showQueue(phone.page);
		const moved = TRACKS[5]!;
		const up = phone.page.getByRole('button', { name: `Move ${moved.title} up`, exact: true });
		for (let i = 0; i < 3; i++) { await up.focus(); await phone.page.keyboard.press('Enter'); }
		const reordered = [ids[1]!, moved.id, ...ids.slice(2, 5), ...ids.slice(6)];
		await expect.poll(phone.queue).toEqual(reordered);

		// The member taps Play here at once, before the phone has had a chance to share its new order.
		const pull = async (to: Device, from: Device) => {
			await expect(to.page.getByRole('region', { name: 'Listening on another device' })).toBeVisible({ timeout: 20_000 });
			const left = await from.position();
			const here = await reach(to.page, to.page.getByRole('button', { name: 'Play here', exact: true }));
			await here.focus();
			const started = Date.now();
			await to.page.keyboard.press('Enter');
			await handover(to, from);
			const ms = Date.now() - started;
			expect(await to.position()).toBeGreaterThanOrEqual(left - 1);
			expect(to.grants.at(-1)).toEqual({ track_id: ids[1] });
			await expect.poll(to.queue, { timeout: 20_000 }).toEqual(reordered);
			return ms;
		};
		const back = await pull(computer, phone);
		const fromFresh = await pull(fresh, computer);
		console.log(`Play here ms: ${back} ${fromFresh}`);
	} finally {
		await fresh.context.close();
		await close();
	}
});

// A phone plays a song from its row; a computer shows a play button on it.
const press = (on: Device, place: number) => on.phone ? on.page.getByTestId(library.item).nth(place - 1).tap()
	: on.page.getByRole('button', { name: `${place}. Play ${TRACKS[place - 1]!.title}`, exact: true }).click();

test('a row pressed on the silent device plays there once the other one has stopped, both ways', async ({ browser, origin }) => {
	test.setTimeout(120_000);
	const { computer, phone, close } = await pair(browser, origin);
	try {
		for (const [to, from, presses] of [[phone, computer, [5]], [computer, phone, [30, 40, 8]]] as const) {
			const before = to.grants.length, last = presses.at(-1)!;
			// The other device hears of it after the last press, however slow the presses are.
			from.link.up = false;
			for (const place of presses) await press(to, place);
			from.link.up = true;
			await handover(to, from);
			await expect.poll(to.queue).toEqual(ids.slice(last - 1));
			expect(to.grants.slice(before)).toEqual([{ track_id: ids[last - 1] }]);
			// Past the other device's next check: it stays silent.
			for (const end = Date.now() + 4_000; Date.now() < end; await to.page.waitForTimeout(200)) expect([await to.sounding(), await from.sounding()]).toEqual([true, false]);
		}
	} finally {
		await close();
	}
});

test('a row pressed on a page that has just opened waits for the device that plays', async ({ browser, origin }) => {
	test.setTimeout(120_000);
	const { store, computer, close } = await pair(browser, origin);
	const fresh = await device(browser, origin, store, false);
	try {
		await press(fresh, 5);
		await handover(fresh, computer);
		expect(fresh.grants).toEqual([{ track_id: ids[4] }]);
		await expect.poll(fresh.queue).toEqual(ids.slice(4));
	} finally {
		await fresh.context.close();
		await close();
	}
});

for (const cut of ['the whole connection', 'only the devices link'] as const) {
	test(`a computer that loses ${cut} mid-handover leaves one stream, then Play here resumes its own queue`, async ({ browser, origin }) => {
		test.setTimeout(180_000);
		const { store, computer, phone, close } = await pair(browser, origin);
		try {
			const move = await moveTo(computer, /Safari on iPhone/);
			await expect.poll(() => store.transfers.length).toBe(1);
			const lose = (down: boolean) => cut === 'only the devices link' ? void (computer.link.devices = !down) : computer.context.setOffline(down);
			await lose(true);
			await expect.poll(phone.sounding, { timeout: 30_000 }).toBe(true);
			await computer.page.waitForTimeout(25_000);
			expect([await computer.sounding(), await phone.sounding()]).toEqual([false, true]);
			await lose(false);
			await expect(computer.page.getByRole('region', { name: 'Listening on another device' })).toBeVisible({ timeout: 30_000 });
			expect([await computer.sounding(), await phone.sounding()]).toEqual([false, true]);
			expect(await phone.position()).toBeGreaterThanOrEqual(move.at);

			// Same-device resume: the computer still holds this queue, so Play here picks up the same entry and place.
			const left = await phone.position();
			const here = computer.page.getByRole('button', { name: 'Play here', exact: true });
			await here.focus();
			await computer.page.keyboard.press('Enter');
			await expect.poll(computer.sounding, { timeout: 30_000 }).toBe(true);
			await expect.poll(phone.sounding, { timeout: 25_000 }).toBe(false);
			expect(await computer.position()).toBeGreaterThanOrEqual(left - 1);
			await expect.poll(computer.queue, { timeout: 20_000 }).toEqual(ids.slice(1));
		} finally {
			await close();
		}
	});
}

for (const [pause, seconds] of [['late', 5], ['lost', 35]] as const) {
	test(`Play here while the phone's pause is ${pause} never leaves both devices playing`, async ({ browser, origin }) => {
		test.setTimeout(180_000);
		const { computer, phone, close } = await pair(browser, origin);
		try {
			await landed(phone, computer, await moveTo(computer, /Safari on iPhone/));
			phone.link.up = false;
			const here = computer.page.getByRole('button', { name: 'Play here', exact: true });
			await here.focus();
			await computer.page.keyboard.press('Enter');
			const status = computer.page.getByRole('region', { name: 'Listening on another device' }).getByRole('status');
			await expect(status).toHaveText('Moving playback…');
			for (const end = Date.now() + seconds * 1000; Date.now() < end; await computer.page.waitForTimeout(200)) {
				expect([await computer.sounding(), await phone.sounding()], 'the phone has not paused').toEqual([false, true]);
			}
			if (pause === 'late') phone.link.up = true;
			// The phone reports the pause. Without its network it stops itself 43 s after its last answer, and the API gives up on it after 45.
			await handover(computer, phone);
			expect(computer.grants.at(-1)).toEqual({ track_id: ids[1] });
			if (pause === 'lost') {
				phone.link.up = true;
				// Past the phone's next check: it stays silent.
				for (const end = Date.now() + 20_000; Date.now() < end; await computer.page.waitForTimeout(200)) {
					expect([await computer.sounding(), await phone.sounding()]).toEqual([true, false]);
				}
			}
		} finally {
			await close();
		}
	});
}

test('remote Pause then Play resumes the phone at its place with the same queue', async ({ browser, origin }) => {
	test.setTimeout(120_000);
	const { store, computer, phone, close } = await pair(browser, origin);
	try {
		await landed(phone, computer, await moveTo(computer, /Safari on iPhone/));
		const toggle = computer.page.getByTestId('remote-play-pause');
		await expect(toggle).toHaveAccessibleName('Pause');
		await toggle.click();
		await expect.poll(phone.sounding, { timeout: 20_000 }).toBe(false);
		await expect.poll(() => [...store.rows.values()].find((row) => row.label.includes('iPhone'))?.state?.paused,
			{ timeout: 20_000 }).toBe(true);
		const at = await phone.position();
		await expect(toggle).toHaveAccessibleName('Play');
		await toggle.click();
		await expect.poll(phone.sounding, { timeout: 20_000 }).toBe(true);
		await expect.poll(phone.position).toBeGreaterThan(at + 1);
		expect(await computer.sounding()).toBe(false);
		expect(phone.grants.map(({ track_id }) => track_id)).toEqual([ids[1]]);
		expect(await phone.queue()).toEqual(ids.slice(1));
	} finally { await close(); }
});

/** One page beside a phone outside this browser, which plays `order` and is `seconds` into its first song. */
async function besidePhone(browser: Browser, origin: string, order: string[], seconds: number) {
	const store = deviceStore();
	const here = await device(browser, origin, store, false);
	let paused = false;
	const beat = setInterval(() => {
		const { commands } = store.sync({ device_id: 'phone', label: 'Safari on iPhone', kind: 'phone', accepted: 0, queue: { rev: 'q5-phone', ids: order },
			state: { track_id: order[0]!, position_ms: seconds * 1000, paused, volume: 70 } });
		paused ||= commands.some((command) => (command as { kind?: string }).kind === 'pause');
	}, 400);
	const press = async (name: string) => {
		const button = here.page.getByRole('button', { name, exact: true }).filter({ visible: true }).first();
		await button.focus();
		await here.page.keyboard.press('Enter');
	};
	// The panel gives a row's buttons no width until the row has the focus.
	const pressRow = async (name: string) => {
		await here.page.getByTestId('queue-item').getByRole('button', { name, exact: true }).focus();
		await here.page.keyboard.press('Enter');
	};
	return {
		...here, press, pressRow,
		rows: () => here.page.getByTestId('queue-item').evaluateAll((rows) => rows.map((row) => row.getAttribute('data-track-id'))),
		granted: () => here.grants.map(({ track_id }) => track_id),
		playNext: async () => {
			await here.page.getByTestId('track-more').click();
			await here.page.getByRole('menuitem', { name: 'Play next', exact: true }).click();
		},
		playHere: async () => {
			await expect(here.page.getByRole('region', { name: 'Listening on another device' })).toBeVisible({ timeout: 20_000 });
			await press('Play here');
			await expect.poll(here.sounding, { timeout: 20_000 }).toBe(true);
			expect(await here.position()).toBeGreaterThanOrEqual(seconds - 1);
		},
		close: async () => { clearInterval(beat); await here.context.close(); }
	};
}

const pick = (...places: number[]) => places.map((at) => ids[at]!);

test('songs that still load after a move stay through Play next, a skip, a removal and a reorder', async ({ browser, origin }) => {
	test.setTimeout(120_000);
	const here = await besidePhone(browser, origin, pick(0, 1, 2, 3, 4, 5, 6, 7, 8, 9), 20);
	const slow = Promise.withResolvers<void>();
	try {
		await here.context.route(`${origin}/v1/tracks/${ids[4]}*`, async (route) => { await slow.promise; await route.fallback(); });
		await here.page.goto(`${origin}/track/${ids[6]}`);
		await here.playHere();
		await showQueue(here.page);
		await expect.poll(here.rows).toEqual(pick(0, 1, 2, 3));
		await here.playNext();
		await expect.poll(here.rows).toEqual(pick(0, 6, 1, 2, 3));
		await here.press('Next track');
		await expect.poll(here.granted).toEqual(pick(0, 6));
		await expect.poll(here.sounding).toBe(true);
		// The panel lists the playing song and what follows it.
		await here.pressRow(`Remove ${TRACKS[1]!.title} from queue`);
		await expect.poll(here.rows).toEqual(pick(6, 2, 3));
		await here.pressRow(`Move ${TRACKS[3]!.title} up`);
		await expect.poll(here.rows).toEqual(pick(6, 3, 2));
		slow.resolve();
		await expect.poll(here.rows, { timeout: 20_000 }).toEqual(pick(6, 3, 2, 4, 5, 7, 8, 9));
		await expect.poll(here.sounding).toBe(true);
		expect(here.granted()).toEqual(pick(0, 6));
	} finally {
		slow.resolve();
		await here.close();
	}
});

test('Play next moves one copy of a song that is queued twice, and the later copy keeps its place', async ({ browser, origin }) => {
	test.setTimeout(120_000);
	const here = await besidePhone(browser, origin, pick(0, 1, 5, 2, 5, 3), 20);
	try {
		await here.page.goto(`${origin}/track/${ids[5]}`);
		await here.playHere();
		await showQueue(here.page);
		await expect.poll(here.rows, { timeout: 20_000 }).toEqual(pick(0, 1, 5, 2, 5, 3));
		await here.playNext();
		await expect.poll(here.rows).toEqual(pick(0, 5, 1, 2, 5, 3));
		await here.press('Next track');
		await expect.poll(here.granted).toEqual(pick(0, 5));
		await expect.poll(here.sounding).toBe(true);
	} finally {
		await here.close();
	}
});

// The page has the songs in its own Library, which does not say who the artists are. The first song plays to its real end.
for (const down of [false, true]) {
	test(`after a move, ${down ? 'a Library song plays on although its artist cannot be looked up' : 'a Library song of a hidden artist is skipped'}`, async ({ browser, origin }) => {
		test.setTimeout(120_000);
		const artist = (id: string) => id.replace(/^0{8}/, '50000000');
		const here = await besidePhone(browser, origin, pick(0, 1, 2), 112);
		let asked = 0;
		try {
			await here.context.route('**/v1/me/hidden', (route) => route.fulfill({ json: { tracks: [], artists: down ? [] : [{ id: artist(ids[1]!), name: 'Hidden Band' }] } }));
			await here.context.route(`${origin}/v1/tracks/*`, (route) => {
				const id = new URL(route.request().url()).pathname.split('/').pop()!;
				asked++;
				return down ? route.fulfill({ status: 503, json: { code: 'unavailable', message: 'Unavailable', retryable: true } })
					: route.fulfill({ json: { mbid: id, title: 'Another edition', artist: 'Some Band', artist_mbid: artist(id), available: true, duration_ms: SECONDS * 1000 } });
			});
			await here.page.reload();
			await expect(here.page.getByTestId(library.item)).toHaveCount(TRACKS.length);
			await pageAction(here.page, 'Add all to queue');
			await expect.poll(here.queue).toEqual(ids);
			await here.playHere();
			await expect.poll(here.queue).toEqual(pick(0, 1, 2));
			await expect.poll(here.granted, { timeout: 30_000 }).toEqual(pick(0, down ? 1 : 2));
			await expect.poll(here.sounding).toBe(true);
			expect(asked).toBeGreaterThan(0);
		} finally {
			await here.close();
		}
	});
}
