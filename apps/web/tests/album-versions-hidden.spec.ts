import { expect, test, type Page } from '@playwright/test';
import { albums, tracks } from './fixtures/catalogue-mocks.js';
import { installHomeMocks } from './fixtures/home-mocks.js';

// Hiding missing music hides an album's editions with nothing to play under Other versions, and showing it brings them back
// with Request. The mock answers like a service that lists every edition whatever it is asked.
const album = albums[1]!;
const { image: _image, ...head } = album;
const edition = (n: number, name: string, playable: number) => ({
	release_mbid: `60000000-0000-4000-8000-${String(n).padStart(12, '0')}`, title: `${album.title} (${name})`, year: 2020 + n, countries: ['XW'],
	track_count: 4, playable_count: playable
});
const current = { release_mbid: album.release_mbid, title: album.title, year: 2024, countries: ['GB'], track_count: 2, playable_count: 1 };
const deluxe = edition(1, 'Deluxe', 0);
const live = edition(2, 'Live', 0);
const mixed = edition(3, 'Remastered', 2);
const full = edition(4, 'Anniversary', 4);
const missing = [deluxe, live];
const playable = [mixed, full];

async function open(page: Page, { show, versions = [current, ...missing, ...playable] }: { show: boolean; versions?: typeof missing }) {
	await installHomeMocks(page);
	const settings = { show_unavailable: show };
	await page.route('**/v1/me/settings', (route) => {
		if (route.request().method() === 'PUT') Object.assign(settings, route.request().postDataJSON());
		return route.fulfill({ json: settings });
	});
	const asked: string[] = [];
	for (const shown of [current, ...versions]) {
		const id = shown === current ? album.mbid : shown.release_mbid;
		await page.route(`**/v1/release-groups/${id}*`, (route) => {
			asked.push(`${id} ${new URL(route.request().url()).searchParams.get('playable') ?? '-'}`);
			const rows = tracks.filter((row) => row.release_mbid === album.release_mbid)
				.map((row) => (shown === current ? row : { ...row, release_mbid: shown.release_mbid, available: shown.playable_count > 0 && row.available }));
			return route.fulfill({ json: { album: { ...head, title: shown.title, release_mbid: shown.release_mbid }, tracks: rows, versions } });
		});
	}
	const sent: unknown[] = [];
	await page.route('**/v1/track-requests', (route) => {
		sent.push(route.request().postDataJSON());
		return route.fulfill({ status: 201, json: { id: 'req1', outcome: 'created', release_mbid: null, title: 'x', artist_name: null, ...(route.request().postDataJSON() as object) } });
	});
	return { asked, sent, settings };
}

/** Every release-group read since `from` asked for this album, all with the same `playable` flag ('1' or '-'). */
function expectAsked(asked: string[], from: number, flag: string) {
	const seen = asked.slice(from);
	expect(seen.length).toBeGreaterThan(0);
	expect(new Set(seen)).toEqual(new Set([`${album.mbid} ${flag}`]));
}

const shelf = (page: Page) => page.getByRole('region', { name: 'Other versions' });
const lines = (v: typeof current) => `${v.year} · ${v.track_count} songs`;

async function expectListed(page: Page, editions: (typeof current)[], requestable: (typeof current)[]) {
	const cards = shelf(page).getByRole('article');
	await expect(cards).toHaveCount(editions.length);
	for (const [i, v] of editions.entries()) {
		const card = cards.nth(i);
		await expect(card.getByRole('link', { name: v.title, exact: true })).toHaveAttribute('href', `/album/${v.release_mbid}`);
		await expect(card).toContainText(lines(v));
		await expect(card.getByText('Not in catalogue')).toHaveCount(v.playable_count ? 0 : 1);
	}
	await expect(shelf(page).getByRole('button', { name: /^Request / })).toHaveCount(requestable.length);
	for (const v of requestable) await expect(shelf(page).getByRole('button', { name: `Request ${v.title}`, exact: true })).toBeAttached();
}

test('with missing music shown, Other versions lists every edition and a missing one is requested once for that edition', async ({ page }) => {
	const { asked, sent } = await open(page, { show: true });
	await page.goto(`/album/${album.mbid}`);
	await expectListed(page, [...missing, ...playable], missing);
	await shelf(page).getByRole('button', { name: `Request ${live.title}`, exact: true }).focus();
	await page.keyboard.press('Enter');
	await expect(shelf(page).getByRole('status').filter({ hasText: `Requested: ${live.title}` })).toBeVisible();
	expect(sent).toEqual([{ kind: 'release', mbid: live.release_mbid }]);
	expectAsked(asked, 0, '-');
});

test('with missing music hidden, Other versions lists only editions with something to play, and each opens its own release', async ({ page }) => {
	const { asked } = await open(page, { show: false });
	await page.goto(`/album/${album.mbid}`);
	await expect(page.getByRole('heading', { level: 1, name: album.title })).toBeVisible();
	await expectListed(page, playable, []);
	await expect(page.getByRole('main').getByRole('button', { name: /^Request / })).toHaveCount(0);
	expectAsked(asked, 0, '1');
	await shelf(page).getByRole('link', { name: mixed.title, exact: true }).click();
	await expect(page).toHaveURL(`/album/${mixed.release_mbid}`);
	await expect(page.getByRole('heading', { level: 1, name: mixed.title })).toBeVisible();
	await expectListed(page, [current, full], []);
});

test('with missing music hidden and every other edition missing, there is no Other versions shelf', async ({ page }) => {
	await open(page, { show: false, versions: [current, ...missing] });
	await page.goto(`/album/${album.mbid}`);
	await expect(page.getByRole('heading', { level: 1, name: album.title })).toBeVisible();
	await expect(page.getByRole('list', { name: `${album.title} tracks` })).toBeVisible();
	await expect(shelf(page)).toHaveCount(0);
	await expect(page.getByText('Not in catalogue')).toHaveCount(0);
});

test('a direct link to a missing edition while hidden opens it and offers only the editions that play', async ({ page }) => {
	await open(page, { show: false });
	await page.goto(`/album/${deluxe.release_mbid}`);
	await expect(page.getByRole('heading', { level: 1, name: deluxe.title })).toBeVisible();
	await expect(page.getByText('Nothing to play from this album yet.')).toBeVisible();
	await expectListed(page, [current, ...playable], []);
});

test('switching missing music off and on changes Other versions each way, and a reload keeps it', async ({ page }) => {
	const { asked, settings } = await open(page, { show: true });
	const toggle = async (to: boolean) => {
		await page.goto('/settings');
		const control = page.getByRole('switch', { name: 'Show songs we don’t have yet' });
		await expect(control).toHaveAttribute('aria-checked', String(!to));
		// The switch updates before the settings save completes.
		const saved = page.waitForResponse((r) => r.request().method() === 'PUT' && r.url().endsWith('/v1/me/settings'));
		await control.click();
		await expect(control).toHaveAttribute('aria-checked', String(to));
		expect((await saved).ok()).toBe(true);
		expect(settings.show_unavailable).toBe(to);
		await page.goto(`/album/${album.mbid}`);
	};
	const phase = async (go: () => Promise<unknown>, flag: string, listed: (typeof current)[], requestable: (typeof current)[]) => {
		const from = asked.length;
		await go();
		await expectListed(page, listed, requestable);
		expectAsked(asked, from, flag);
	};
	await phase(() => page.goto(`/album/${album.mbid}`), '-', [...missing, ...playable], missing);
	await phase(() => toggle(false), '1', playable, []);
	await phase(() => page.reload(), '1', playable, []);
	await phase(() => toggle(true), '-', [...missing, ...playable], missing);
	await phase(() => page.reload(), '-', [...missing, ...playable], missing);
});
