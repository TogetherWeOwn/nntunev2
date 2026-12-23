import { expect, type Browser, type Page } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { albums, installCatalogueMocks } from './fixtures/catalogue-mocks.js';
import { mockInvitedLibraryPlayback } from './fixtures/invited-library-playback.js';
import { serveRangedAudio, test } from './helpers/private-music-fixture.js';

const SECONDS = 120;
const LONG = 'Twice Told feat. Mira Vale, Fjord Ensemble, Paper Satellites & the Harbor Choir';
const album = { ...albums[0]!, title: 'Harbor Hits', artist: 'Various Artists' };
const song = (n: number, title: string, credit: object) => ({
	mbid: `40000000-0000-4000-8000-${String(n).padStart(12, '0')}`, track_id: `50000000-0000-4000-8000-${String(n).padStart(12, '0')}`,
	title, artist_mbid: album.artist_mbid, release_mbid: album.release_mbid, release: album.title, duration_ms: SECONDS * 1000, available: true, ...credit
});
const songs = [
	song(1, 'Rope Song', { artist: 'Various Artists', artist_credit: 'Rope Walk' }),
	song(2, 'Twice Song', { artist: 'Various Artists', artist_credit: LONG }),
	song(3, 'Plain Song', { artist: 'Various Artists' }),
	song(4, 'Nameless Song', { artist: null })
];
// The devices report to each other once a second.
const reports = expect.configure({ timeout: 15_000 });
const sizes = { desktop: { width: 1280, height: 800 }, phone: { width: 390, height: 844 } };

function silentWav() {
	const rate = 8_000, wav = Buffer.alloc(44 + rate * 2 * SECONDS);
	wav.write('RIFF', 0); wav.writeUInt32LE(wav.length - 8, 4); wav.write('WAVEfmt ', 8);
	wav.writeUInt32LE(16, 16); wav.writeUInt16LE(1, 20); wav.writeUInt16LE(1, 22); wav.writeUInt32LE(rate, 24);
	wav.writeUInt32LE(rate * 2, 28); wav.writeUInt16LE(2, 32); wav.writeUInt16LE(16, 34);
	wav.write('data', 36); wav.writeUInt32LE(wav.length - 44, 40);
	return wav;
}

/** `/v1/me/devices` for one member, in memory: what each device last reported and the commands waiting for it. */
function deviceStore() {
	type Report = { device_id: string; label: string; kind: string; state?: object; at: number };
	const seen = new Map<string, Report>(), inbox = new Map<string, object[]>();
	let id = 0;
	return {
		sync(body: Omit<Report, 'at'>) {
			seen.set(body.device_id, { ...body, at: Date.now() });
			const commands = inbox.get(body.device_id) ?? [];
			inbox.delete(body.device_id);
			return { commands, poll_hint_ms: 1_000, devices: [...seen.values()].map(({ at, state, ...device }) => ({
				...device, is_self: device.device_id === body.device_id, seen_ago_ms: Date.now() - at,
				state: state ? { ...state, state_ago_ms: Date.now() - at } : null
			})) };
		},
		command: (target: string, body: object) => inbox.set(target, [...(inbox.get(target) ?? []), { ...body, id: ++id }]),
		tracks: () => [...seen.values()].map(({ state }) => (state as { track_id?: string } | undefined)?.track_id)
	};
}

async function openDevice(browser: Browser, origin: string, store: ReturnType<typeof deviceStore>, size: keyof typeof sizes) {
	const context = await browser.newContext({ viewport: sizes[size], serviceWorkers: 'block' });
	const page = await context.newPage();
	const audio = silentWav();
	await installCatalogueMocks(page);
	const fixture = await mockInvitedLibraryPlayback(page, origin, {
		libraryItems: () => [], playableTrackId: (id) => songs.find(({ track_id }) => track_id === id)?.track_id,
		durationMsFor: () => SECONDS * 1000, audio: (route) => serveRangedAudio(route, audio, 'audio/wav')
	});
	await fixture.signIn();
	await page.route(`${origin}/v1/release-groups/${album.mbid}`, (route) => route.fulfill({ json: { album, tracks: songs } }));
	await page.route(`${origin}/v1/tracks/*`, (route) => {
		const row = songs.find(({ mbid }) => route.request().url().includes(mbid));
		return row ? route.fulfill({ json: row }) : route.fulfill({ status: 404 });
	});
	await page.route(`${origin}/v1/me/devices/**`, (route) => {
		const call = route.request(), [target, action] = new URL(call.url()).pathname.split('/').slice(4);
		if (target === 'sync') return route.fulfill({ json: store.sync(call.postDataJSON()) });
		if (action === 'commands') store.command(target!, call.postDataJSON());
		return route.fulfill({ status: 202, json: { ok: true } });
	});
	await page.goto(`${origin}/album/${album.mbid}`);
	await expect(page.getByRole('button', { name: 'Play Harbor Hits', exact: true })).toBeVisible();
	return page;
}

const player = (page: Page) => page.getByTestId('library-now-playing');
const bar = (page: Page) => page.getByRole('region', { name: 'Listening on another device' });
const line = (page: Page) => bar(page).locator('> .text small');

/** The part of `name` a person cannot see in the bar: cut off, scrolled out or under something else. */
const unseen = (page: Page, name: string) => line(page).evaluate((element, name) => {
	const nodes = [...element.childNodes].filter((node): node is Text => node instanceof Text);
	const letters = nodes.flatMap((node) => [...node.data].map((letter, at) => ({ node, at, letter })));
	const from = letters.map(({ letter }) => letter).join('').indexOf(name);
	if (from < 0) return `no ${name}`;
	return letters.slice(from, from + name.length).filter(({ node, at, letter }) => {
		const range = document.createRange();
		range.setStart(node, at);
		range.setEnd(node, at + 1);
		const { left, right, top, bottom } = range.getBoundingClientRect();
		return letter.trim() && document.elementFromPoint((left + right) / 2, (top + bottom) / 2) !== element;
	}).map(({ letter }) => letter).join('');
}, name);

/** What the bar covers: the navigation, this device's own player, or its own buttons over its text. */
const overlaps = (page: Page) => bar(page).evaluate((bar) => {
	const box = (element: Element) => element.getBoundingClientRect();
	const meet = (a: DOMRect, b: DOMRect) => a.width > 0 && b.width > 0 && a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
	const around = [...document.querySelectorAll('[data-testid="player-bar"], [data-testid="shell-tabbar"]')].filter((element) => meet(box(bar), box(element)));
	const text = bar.querySelector('.text small')!;
	return [...around, ...[...bar.querySelectorAll('button')].filter((button) => meet(box(text), box(button)))]
		.map((element) => element.getAttribute('data-testid'));
});
const paused = (page: Page) => page.getByTestId(PRIVATE_MUSIC.player.audio).evaluate((audio: HTMLAudioElement) => audio.paused);

for (const [here, there] of [['phone', 'desktop'], ['desktop', 'phone']] as const) {
	test(`the bar on a ${here} names the performer the ${there} player names`, async ({ browser, origin }) => {
		test.setTimeout(90_000);
		const store = deviceStore();
		const playing = await openDevice(browser, origin, store, there), watching = await openDevice(browser, origin, store, here);
		const agree = async (index: number, name: string) => {
			await reports(player(playing)).toHaveText(name);
			await reports(line(watching)).toHaveText(new RegExp(`^${name} · \\d+:\\d\\d$`));
			for (const width of here === 'phone' ? [320, 390] : [800, 1280]) {
				await watching.setViewportSize({ ...sizes[here], width });
				await expect.poll(() => unseen(watching, name), `${name} at ${width} px`).toBe('');
				await expect.poll(() => overlaps(watching), `the bar at ${width} px`).toEqual([]);
			}
			expect(store.tracks()).toContain(`${songs[index]!.mbid}_${songs[index]!.track_id}`);
		};

		await playing.getByRole('button', { name: 'Play Harbor Hits', exact: true }).click();
		await agree(0, 'Rope Song — Rope Walk');
		await bar(watching).getByRole('button', { name: 'Pause', exact: true }).click();
		await reports.poll(() => paused(playing)).toBe(true);
		await bar(watching).getByRole('button', { name: 'Play', exact: true }).click();
		await reports.poll(() => paused(playing)).toBe(false);
		await agree(0, 'Rope Song — Rope Walk');
		// A song in this device's own queue brings up its own player under the bar.
		await watching.getByRole('button', { name: 'More options for Plain Song', exact: true }).click();
		await watching.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
		await expect(watching.getByTestId('player-bar')).toBeVisible();
		await agree(0, 'Rope Song — Rope Walk');
		await bar(watching).getByRole('button', { name: 'Next', exact: true }).click();
		await agree(1, `Twice Song — ${LONG}`);
		await bar(watching).getByRole('button', { name: 'Next', exact: true }).click();
		await agree(2, 'Plain Song — Various Artists');
		await bar(watching).getByRole('button', { name: 'Next', exact: true }).click();
		await agree(3, 'Nameless Song');
		await playing.context().close();
		await watching.context().close();
	});
}
