import { expect, test, type Locator, type Page } from '@playwright/test';

/**
 * DENSITY browser acceptance — protected test-only handoff.
 * Protected files: this spec and src/routes/library/tracks/density.acceptance.test.ts.
 * The paired build makes them green without editing them; suspected test
 * defects route back to the test author. Contract: library-density.acceptance.md.
 *
 * Pinned consumer contract (smallest UI, mirroring the appearance preference):
 * - One native select with accessible name "Density" on the library page,
 *   options Comfortable/Compact with raw values `comfortable`/`compact`,
 *   in that order; Comfortable is the server/default choice.
 * - The validated device-local enum lives only under `nntune:density:v1`
 *   (never the appearance key `nntune:appearance:v1`, no cookie/HTTP write).
 *   Unknown, padded, mixed-case, JSON, blank and missing values fall back to
 *   Comfortable. Storage read/write refusal for that key is fail-soft:
 *   session-only choice, no error banner, no throw.
 * - Compact measurably reduces library-row and queue-row height on the
 *   library page (padding/typography steps only): title/artist text stays
 *   visible, WCAG 2.5.8 AA target size holds in both densities (24x24 CSS
 *   px or the spacing exception) and Compact never shrinks a target, Tab
 *   order and visible focus outlines are unchanged, across
 *   find/order/favorites use. Measured baseline note: existing queue-row
 *   action buttons render 21px tall and pass 2.5.8 only via spacing, so an
 *   absolute-24 pin would fail for a pre-existing reason; the build may
 *   still raise them, and these cases accept either outcome.
 * - No class name, attribute, module or storage-format beyond the raw enum
 *   above is prescribed. Compactness is judged by rendered row geometry.
 *
 * RED at the pre-feature base is assertion-level (the Density control is
 * absent) after the real mocked library hydrates; DEN-00 is a passing
 * control proving the harness, rows, queue and existing controls work.
 * No RED-only ready PR: the build continues this branch in one GREEN PR.
 *
 * Offline setup: pnpm --dir apps/web install --offline --frozen-lockfile --prod=false
 * Run: CI=1 pnpm --dir apps/web exec playwright test \
 *        tests/library-density.acceptance.spec.ts --workers=1
 * Chromium must already be installed; some hosts need LD_LIBRARY_PATH
 * pointing at their provisioned browser libraries. Port 4173 must be free
 * (CI=1 refuses reusing a different preview). All network is loopback-only;
 * no backend, provider, staging or production is contacted.
 *
 * Breaks caught: absent/mislabeled control; density applied to only one of
 * the two lists; hidden or shrunken-away title/artist text; sub-24px
 * targets; changed keyboard order or invisible focus; unvalidated or
 * non-enum persistence; storage-failure banners/throws; density lost
 * across find/order/favorites; appearance preference disturbed.
 *
 * App-shell renegotiation (test-author, design spec v1): the Density
 * native select stays on the library page view-options toolbar, so every
 * DEN case above keeps unchanged — DEN-02's geometry assertions compare
 * the same rows before and after the switch, so they re-baseline onto
 * the new row heights on their own. The one addition is DEN-09 below
 * (`test.fixme`, activates with the app shell build): the left rail's
 * "Sort & view" menu may offer the same Comfortable/Compact choice as
 * menu radios writing the same `nntune:density:v1` raw enum, but it
 * must never create a second combobox named "Density"; the page select
 * stays the single combobox and reflects whichever writer chose last.
 */

const DENSITY_KEY = 'nntune:density:v1';
const APPEARANCE_KEY = 'nntune:appearance:v1';
const ITEMS = [
	{ id: 'den-zulu', title: 'Zulu Waves', artist: 'The Densities' },
	{ id: 'den-alpha', title: 'Alpha Lines', artist: 'Compact Club' },
	{ id: 'den-mango', title: 'Mango Steps', artist: 'Padding Parade' },
	{ id: 'den-beta', title: 'Beta Rows', artist: 'Comfort Zone' }
];
const IDS = ITEMS.map((item) => item.id);

function density(page: Page): Locator {
	return page.getByRole('combobox', { name: 'Density', exact: true });
}
function row(page: Page, id: string): Locator {
	return page.locator(`[data-testid="library-item"][data-id="${id}"]`);
}
function queueRow(page: Page, id: string): Locator {
	return page.locator(`[data-testid="queue-item"][data-track-id="${id}"]`);
}

async function expectDensityControl(page: Page, value: 'comfortable' | 'compact') {
	await expect(density(page), 'library page must expose a native select named "Density"').toHaveCount(1);
	await expect(density(page)).toBeVisible();
	await expect(density(page).getByRole('option')).toHaveText(['Comfortable', 'Compact']);
	await expect.poll(() => density(page).locator('option').evaluateAll(
		(options) => options.map((option) => (option as HTMLOptionElement).value)
	)).toEqual(['comfortable', 'compact']);
	await expect(density(page)).toHaveValue(value);
}

async function chooseDensity(page: Page, value: 'comfortable' | 'compact') {
	await expect(density(page), 'library page must expose a native select named "Density"').toHaveCount(1);
	await density(page).selectOption(value);
	await expect(density(page)).toHaveValue(value);
}

async function rowHeight(locator: Locator): Promise<number> {
	return locator.evaluate((element) => element.getBoundingClientRect().height);
}

async function expectRowHeightBelow(locator: Locator, ceiling: number, message: string) {
	await expect.poll(() => rowHeight(locator), { timeout: 2000, message }).toBeLessThanOrEqual(ceiling - 1);
}

async function textVisiblyRendered(locator: Locator, text: string): Promise<boolean> {
	return locator.evaluate((element, needle) => {
		const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
		for (let node = walker.nextNode(); node; node = walker.nextNode()) {
			if (!node.textContent?.includes(needle)) continue;
			const parent = node.parentElement;
			if (!parent?.checkVisibility({ checkOpacity: true, checkVisibilityCSS: true })) continue;
			const range = document.createRange();
			range.selectNodeContents(node);
			const rect = range.getBoundingClientRect();
			if (rect.width > 0 && rect.height >= 6) return true;
		}
		return false;
	}, text);
}

async function expectLibraryTextsVisible(page: Page) {
	for (const item of ITEMS) {
		expect(await textVisiblyRendered(row(page, item.id), item.title),
			`title "${item.title}" must stay visibly rendered`).toBe(true);
		expect(await textVisiblyRendered(row(page, item.id), item.artist),
			`artist "${item.artist}" must stay visibly rendered`).toBe(true);
	}
}

async function expectRowTextsVisible(page: Page) {
	await expectLibraryTextsVisible(page);
	for (const item of [ITEMS[0]!, ITEMS[2]!]) {
		expect(await textVisiblyRendered(queueRow(page, item.id), item.title),
			`queue title "${item.title}" must stay visibly rendered`).toBe(true);
	}
}

async function openLibrary(page: Page) {
	const writes: string[] = [];
	page.on('request', (request) => {
		if (!['GET', 'HEAD'].includes(request.method())) writes.push(`${request.method()} ${new URL(request.url()).pathname}`);
	});
	await page.route('**/api/library', (route) => route.fulfill({
		status: 200, contentType: 'application/json', body: JSON.stringify(ITEMS)
	}));
	await page.goto('/library/tracks');
	await expect.poll(() => page.getByTestId('library-item').evaluateAll(
		(rows) => rows.map((item) => item.getAttribute('data-id'))
	)).toEqual(IDS);
	return { writes };
}

async function queueTwo(page: Page) {
	await row(page, 'den-zulu').click();
	await row(page, 'den-mango').click();
	await expect(page.getByTestId('queue-item')).toHaveCount(2);
}

test.beforeEach(async ({ context }) => {
	await context.route('**/*', (route) => {
		const url = new URL(route.request().url());
		if (!['localhost', '127.0.0.1'].includes(url.hostname)) return route.abort('blockedbyclient');
		if (url.pathname.startsWith('/api/')) {
			return route.fulfill({ status: 404, contentType: 'application/json', body: '{}' });
		}
		return route.continue();
	});
});

test('DEN-05 persistence: choice stores only the raw enum, survives reload both ways, and never writes the appearance key', async ({ page }) => {
	await page.addInitScript(() => {
		const audit = { writes: [] as [string, string][] };
		(window as Window & { __densityAudit?: typeof audit }).__densityAudit = audit;
		const setItem = Storage.prototype.setItem;
		Storage.prototype.setItem = function (key, value) {
			audit.writes.push([String(key), String(value)]);
			return setItem.call(this, key, value);
		};
	});
	const { writes } = await openLibrary(page);
	// addInitScript re-runs on every navigation and resets the in-page audit,
	// so accumulate writes outside the page realm: collect each realm's audit
	// before reloading destroys it (a reload-time rewrite would still land in
	// the next realm's fragment and be caught below).
	const storageWrites: [string, string][] = [];
	const collectAudit = async () => {
		storageWrites.push(...await page.evaluate(() =>
			(window as Window & { __densityAudit: { writes: [string, string][] } }).__densityAudit.writes));
	};
	await queueTwo(page);
	const comfortable = await rowHeight(row(page, 'den-alpha'));
	await page.evaluate((key) => localStorage.setItem(key, 'dark'), APPEARANCE_KEY);
	await page.evaluate(() => {
		(window as Window & { __densityAudit: { writes: [string, string][] } }).__densityAudit.writes = [];
	});

	await chooseDensity(page, 'compact');
	expect(await page.evaluate((key) => localStorage.getItem(key), DENSITY_KEY)).toBe('compact');
	await collectAudit();
	await page.reload();
	await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
	await expectDensityControl(page, 'compact');
	await expectRowHeightBelow(row(page, 'den-alpha'), comfortable, 'Compact must still apply after reload');

	await chooseDensity(page, 'comfortable');
	expect(await page.evaluate((key) => localStorage.getItem(key), DENSITY_KEY)).toBe('comfortable');
	await collectAudit();
	await page.reload();
	await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
	await expectDensityControl(page, 'comfortable');
	await expect.poll(() => rowHeight(row(page, 'den-alpha'))).toBeGreaterThanOrEqual(comfortable - 0.5);

	await collectAudit();
	expect(storageWrites.filter(([key]) => key === DENSITY_KEY || key === APPEARANCE_KEY),
		'density changes must write only the density enum').toEqual([
		[DENSITY_KEY, 'compact'], [DENSITY_KEY, 'comfortable']
	]);
	expect(await page.evaluate((key) => localStorage.getItem(key), APPEARANCE_KEY)).toBe('dark');
	expect(writes, 'density must not become an HTTP write').toEqual([]);
});

for (const refusal of ['read', 'write'] as const) {
	test(`DEN-07-${refusal}: storage ${refusal} refusal is fail-soft and session-only with no error banner`, async ({ page }) => {
		const pageErrors: string[] = [];
		page.on('pageerror', (error) => pageErrors.push(error.message));
		await page.addInitScript(({ key, mode }) => {
			if (mode === 'read') {
				const getItem = Storage.prototype.getItem;
				Storage.prototype.getItem = function (name) {
					if (name === key) throw new DOMException('Storage unavailable', 'SecurityError');
					return getItem.call(this, name);
				};
			} else {
				const setItem = Storage.prototype.setItem;
				Storage.prototype.setItem = function (name, value) {
					if (name === key) throw new DOMException('Storage unavailable', 'QuotaExceededError');
					return setItem.call(this, name, value);
				};
			}
		}, { key: DENSITY_KEY, mode: refusal });
		await openLibrary(page);
		await queueTwo(page);
		await expectDensityControl(page, 'comfortable');
		const comfortable = await rowHeight(row(page, 'den-alpha'));

		await chooseDensity(page, 'compact');
		await expectRowHeightBelow(row(page, 'den-alpha'), comfortable, 'in-memory Compact must still apply when storage refuses');
		await expectRowTextsVisible(page);
		await expect(page.getByRole('alert'), 'storage refusal must not raise an error banner').toHaveCount(0);
		await expect(page.getByRole('main')).toBeVisible();

		await page.reload();
		await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
		await expectDensityControl(page, 'comfortable');
		expect(pageErrors, 'no uncaught errors from storage refusal').toEqual([]);
	});
}
