import { expect, test, type Locator, type Page, type TestInfo } from '@playwright/test';

/**
 * Acceptance-owned: the paired build makes this file pass without editing
 * it. Offline browser contract for finding canonically equivalent track
 * names across the three find surfaces — the loaded-library find, the
 * library PlayerQueue filter and the demo queue filter — not
 * implementation/source-shape pins. The pure halves are
 * `src/lib/library/canonical-find-acceptance.test.ts` and
 * `src/lib/player/canonical-queue-find-acceptance.test.ts`. The existing
 * library-local-filter, library-find-scope, library-queue-filter,
 * library-queue-filter-pins, demo-queue-filter and ordering/favorites
 * banks stay protected and unedited, and every behavior they pin must
 * keep passing.
 *
 * Matching contract (mirrors the pure halves): NFC canonical equivalence
 * over title/artist metadata in both query directions; accents stay
 * significant; compatibility-only lookalikes never match; the stable-id
 * fallback stays byte-literal (case-fold/trim only); metacharacters stay
 * literal; stored metadata, ids, the typed query text and row order are
 * never rewritten. Filtering is presentation-only: truthful counts, no
 * requests or queue/favorites/selection/media change. Typing never persists;
 * finishing a library find may save only its scoped recent-query history.
 *
 * Fixture discipline: visible title/artist text is digit-free and avoids
 * the words "star" and "favorite". Rows canon-eclair/canon-decomposed,
 * canon-ring/canon-ring-back, canon-combined/canon-combined-back and
 * canon-hangul/canon-hangul-back store the composed and decomposed
 * spelling of one name. Every RED case first runs an ASCII control query
 * proving the surface filters at all, so RED always means the canonical
 * behavior is missing — never a load, hydration or selector failure.
 *
 * The demo queue ships fixed ASCII tracks, so NFC is a no-op there by
 * construction: the demo half pins controls (baseline match, ligature and
 * combining-mark non-matches, literal metacharacters, no-mutation) that
 * pass before AND after the build and prove the shared-matcher change
 * did not alter demo behavior.
 *
 * Case IDs (stable): CF-B00 fixture guard, CF-B01 composed/decomposed
 * title both directions, CF-B02 keyboard flow and text preservation,
 * CF-B03 artist both directions with scope narrowing, CF-B04 combined
 * marks and Hangul, CF-B05 accent/compatibility negatives, CF-B06 id
 * fallback byte-literal, CF-B07 presentation-only find, CF-B08 library
 * queue canonical filter, CF-B09 library queue id/literal controls,
 * CF-B10 demo unicode controls, CF-B11 demo no-mutation.
 *
 * Focused command (repo root, deterministic, offline):
 *   CI=1 PUBLIC_API_BASE_URL='' pnpm --dir apps/web exec playwright test tests/canonical-track-find.spec.ts --workers=1 --retries=0
 */

// Canonical pairs as literal UTF-8 (see the pure halves for the scalar
// identities); [CF-B00] pins every code point numerically. Outside these
// constants the file is pure ASCII.
const E_ACUTE = 'é';
const E_DECOMPOSED = 'é';
const A_RING = 'Å';
const A_RING_DECOMPOSED = 'Å';
const A_CIRCUMFLEX_ACUTE = 'ấ';
const A_CIRCUMFLEX_ACUTE_DECOMPOSED = 'ấ';
const HANGUL_GA = '가';
const HANGUL_GA_DECOMPOSED = '가';
const LIGATURE_FI = 'ﬁ';

const ITEMS = [
	{ id: 'canon-eclair', title: `${E_ACUTE}clair`, artist: `${E_ACUTE}cho Band` },
	{ id: 'canon-decomposed', title: `${E_DECOMPOSED}clair Tune`, artist: 'Plain Band' },
	{ id: 'canon-ring', title: 'Northern Song', artist: `${A_RING}ngstrom` },
	{ id: 'canon-ring-back', title: 'Southern Song', artist: `${A_RING_DECOMPOSED}ngstrom` },
	{ id: 'canon-combined', title: `S${A_CIRCUMFLEX_ACUTE}o Paulo Nights`, artist: 'Coast Band' },
	{ id: 'canon-combined-back', title: `S${A_CIRCUMFLEX_ACUTE_DECOMPOSED}o Paulo Days`, artist: 'Harbor Band' },
	{ id: 'canon-hangul', title: `${HANGUL_GA} Morning`, artist: 'Seoul Band' },
	{ id: 'canon-hangul-back', title: `${HANGUL_GA_DECOMPOSED} Evening`, artist: 'River Band' },
	{ id: 'canon-bare', title: 'Eclair', artist: 'Echo' },
	{ id: 'canon-ligature', title: `${LIGATURE_FI}nishing Song`, artist: 'Close Band' },
	{ id: `canon-${E_DECOMPOSED}-id` },
	{ id: 'canon-plain', title: 'Plain Tune', artist: 'Plain Band' }
];
const API_IDS = ITEMS.map((item) => item.id);
const DECOMPOSED_ID = `canon-${E_DECOMPOSED}-id`;
const COMPOSED_ID_FORM = `canon-${E_ACUTE}-id`;

test.setTimeout(30_000);
test.use({ hasTouch: true });

async function receipt(info: TestInfo, expected: unknown, observe: () => Promise<unknown>) {
	let actual: unknown = { error: 'case did not run' };
	let passed = false;
	try {
		actual = await observe();
		expect(actual).toEqual(expected);
		passed = true;
	} catch (error) {
		if (actual !== null && typeof actual === 'object' && 'error' in (actual as object)) {
			actual = { error: error instanceof Error ? error.message : String(error) };
		}
		throw error;
	} finally {
		const line = JSON.stringify({
			case_id: info.title.split(' ')[0],
			expected,
			actual,
			status: passed ? 'PASS' : 'FAIL',
			error_code: passed ? null : 'CANONICAL_TRACK_FIND_CONTRACT',
			next_action: passed
				? 'none'
				: 'Apply NFC canonical equivalence to title/artist matching on every find surface; keep ids byte-literal.'
		});
		console.log(line);
		await info.attach('acceptance-case', { body: line, contentType: 'application/json' });
	}
}

/* ---- library surface helpers ---- */

type LibraryReply = { items: unknown; status?: number };

async function mockLibrary(page: Page, reply: LibraryReply = { items: ITEMS }) {
	let requests = 0;
	await page.route('**/api/library', (route) => {
		requests += 1;
		return route.fulfill({
			status: reply.status ?? 200,
			contentType: 'application/json',
			body: JSON.stringify(reply.items)
		});
	});
	return { requests: () => requests };
}

async function openLibrary(page: Page) {
	await page.goto('/library/tracks');
	await expect(page.getByTestId('library-item')).toHaveCount(ITEMS.length);
	await expectRows(page, API_IDS);
}

function findField(page: Page): Locator {
	return page
		.getByRole('searchbox', { name: 'Find in loaded tracks' })
		.or(page.getByRole('textbox', { name: 'Find in loaded tracks' }));
}

function clearSearch(page: Page): Locator {
	return page.getByRole('button', { name: /clear search/i }).first();
}

async function expectRows(page: Page, ids: string[]) {
	await expect
		.poll(() =>
			page
				.getByTestId('library-item')
				.evaluateAll((rows) => rows.map((row) => row.getAttribute('data-id')))
		)
		.toEqual(ids);
}

function findCountText(visible: number, loaded: number): string {
	return `Showing ${visible} of ${loaded} ${visible === 1 ? 'track' : 'tracks'}`;
}

async function expectFindCount(page: Page, visible: number, loaded = ITEMS.length) {
	await expect(page.getByTestId('library-find-count')).toHaveText(findCountText(visible, loaded));
}

async function expectNoLibraryMatches(page: Page) {
	await expect(page.getByTestId('library-item')).toHaveCount(0);
	await expect(page.locator('main').getByText('No matches in your loaded tracks.')).toBeVisible();
	await expect(clearSearch(page)).toBeVisible();
}

type LibraryProbe = {
	media: string[];
	storage: { area: 'local' | 'session'; method: string; args: unknown[] }[];
};

async function instrument(page: Page) {
	await page.addInitScript(() => {
		const probe: LibraryProbe = { media: [], storage: [] };
		(window as unknown as Record<string, unknown>)['canonProbe'] = probe;
		for (const method of ['play', 'pause', 'load'] as const) {
			Object.defineProperty(HTMLMediaElement.prototype, method, {
				configurable: true,
				value() {
					probe.media.push(method);
					return method === 'play' ? Promise.resolve() : undefined;
				}
			});
		}
		for (const method of ['setItem', 'removeItem', 'clear'] as const) {
			const native = Storage.prototype[method];
			Object.defineProperty(Storage.prototype, method, {
				configurable: true,
				value(this: Storage, ...args: unknown[]) {
					probe.storage.push({ area: this === localStorage ? 'local' : 'session', method, args });
					return Reflect.apply(native, this, args);
				}
			});
		}
	});
}

async function probe(page: Page): Promise<LibraryProbe> {
	return page.evaluate(() => (window as unknown as Record<string, LibraryProbe>)['canonProbe']);
}

async function resetProbe(page: Page) {
	await page.evaluate(() => {
		const current = (window as unknown as Record<string, LibraryProbe>)['canonProbe'];
		current.media.length = 0;
		current.storage.length = 0;
	});
}

/* ---- library queue surface helpers ---- */

const queueInput = (page: Page) =>
	page
		.getByRole('textbox', { name: 'Filter queue', exact: true })
		.or(page.getByRole('searchbox', { name: 'Filter queue', exact: true }));
const queueClear = (page: Page) => page.getByRole('button', { name: 'Clear queue filter', exact: true });
const queueOrder = (page: Page) =>
	page.getByTestId('queue-item').evaluateAll((rows) => rows.map((row) => row.getAttribute('data-track-id')));
const queueRow = (page: Page, id: string) => page.locator(`[data-testid="queue-item"][data-track-id="${id}"]`);

const settle = (page: Page) =>
	page.evaluate(() => new Promise<void>((resolve) => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))));

/* ---- demo surface helpers ---- */

type DemoProbe = { play: number; pause: number; load: number; seek: number; audio: HTMLAudioElement | null };
declare global {
	interface Window {
		__canonDemo?: DemoProbe;
	}
}
const DEMO_ORDER = ['demo-track', 'second-signal', 'third-light'];

async function openDemo(page: Page, baseURL: string) {
	const origin = new URL(baseURL);
	expect(['localhost', '127.0.0.1', '[::1]']).toContain(origin.hostname);
	await page.route('**/*', (route) => {
		const target = new URL(route.request().url());
		if (target.origin !== origin.origin) return route.abort();
		// Keep browser media pending locally; deterministic media doubles below
		// isolate the external decoder, not the real playback state machine.
		if (target.pathname === '/api/demo/audio') return;
		if (target.pathname.startsWith('/api/')) return route.abort();
		return route.continue();
	});
	await page.addInitScript(() => {
		const probe: DemoProbe = { play: 0, pause: 0, load: 0, seek: 0, audio: null };
		window.__canonDemo = probe;
		const times = new WeakMap<HTMLMediaElement, number>();
		Object.defineProperty(HTMLMediaElement.prototype, 'currentTime', {
			configurable: true,
			get() {
				return times.get(this) ?? 0;
			},
			set(value: number) {
				probe.seek += 1;
				times.set(this, value);
			}
		});
		HTMLMediaElement.prototype.play = function () {
			probe.play += 1;
			Object.defineProperty(this, 'paused', { value: false, configurable: true });
			Object.defineProperty(this, 'ended', { value: false, configurable: true });
			return Promise.resolve();
		};
		HTMLMediaElement.prototype.pause = function () {
			probe.pause += 1;
			Object.defineProperty(this, 'paused', { value: true, configurable: true });
		};
		HTMLMediaElement.prototype.load = function () {
			probe.load += 1;
		};
	});
	await page.goto('/demo/player');
	await expect(page.getByTestId('queue-item')).toHaveCount(3);
	// SSR rows alone are insufficient: this real mutation proves hydration.
	await page.getByTestId('queue-move-up-third-light').click();
	await expect.poll(() => queueOrder(page)).toEqual(['demo-track', 'third-light', 'second-signal']);
	await page.getByTestId('queue-move-down-third-light').click();
	await expect.poll(() => queueOrder(page)).toEqual(DEMO_ORDER);
	await settle(page);
}

async function demoSnapshot(page: Page) {
	return page.getByTestId('demo-audio').evaluate((audio: HTMLAudioElement) => {
		const probe = window.__canonDemo!;
		const metadata = navigator.mediaSession?.metadata;
		return {
			src: audio.getAttribute('src'),
			time: audio.currentTime,
			paused: audio.paused,
			rate: audio.playbackRate,
			calls: { play: probe.play, pause: probe.pause, load: probe.load, seek: probe.seek },
			metadata: metadata ? { title: metadata.title, artist: metadata.artist } : null,
			local: { ...localStorage },
			session: { ...sessionStorage },
			now: document.querySelector('[data-testid="now-playing"]')?.textContent,
			status: document.querySelector('[data-testid="player-status"]')?.textContent
		};
	});
}

test('CF-B07 filtering is presentation-only; blur and Clear save only scoped recent history', async ({ page }, info) => {
	await instrument(page);
	const library = await mockLibrary(page);
	await openLibrary(page);
	const context = await page.evaluate(() => sessionStorage.getItem('nntune.library.auth-context.v1'));
	expect(context, 'loaded-library history requires an auth context').toBeTruthy();
	const historyKey = `nntune.library.recent-finds.v1.${context}`;
	const historyValue = '["finishing"]';
	const allowedHistoryWrite = { area: 'local', method: 'setItem', args: [historyKey, historyValue] };
	await receipt(info, {
		restored: API_IDS, hidden: '1 selected track is hidden by this find.', libraryCalls: 1,
		requests: [], media: [], typingStorageWrites: [], blurHistory: ['finishing'], clearHistory: ['finishing'],
		historyWriteShapes: [allowedHistoryWrite], unstarred: 0
	}, async () => {
		const callsBefore = library.requests();
		const stored = await page.evaluate(() => ({ local: { ...localStorage }, session: { ...sessionStorage } }));
		const requests: string[] = [];
		page.on('request', (request) => requests.push(`${request.method()} ${new URL(request.url()).pathname}`));
		await resetProbe(page);
		const field = findField(page);
		// Hidden-selection behavior: the checked row stays checked while hidden.
		await page.locator('[data-testid="library-item"][data-id="canon-plain"] input.nt-library-select').check();
		await field.fill('eclair');
		await expectRows(page, ['canon-bare']);
		const hidden = await page.getByTestId('selection-hidden-count').textContent();
		await field.fill(`${E_DECOMPOSED}clair`);
		await expectRows(page, ['canon-eclair', 'canon-decomposed']);
		await field.fill('finishing');
		await expectNoLibraryMatches(page);
		await settle(page);
		// Typing/canonical filtering has no persistence boundary, even for no matches.
		expect(await page.evaluate(() => ({ local: { ...localStorage }, session: { ...sessionStorage } }))).toEqual(stored);
		const typingEffects = await probe(page);
		expect(typingEffects.storage).toEqual([]);

		// Blur may add exactly this query at exactly this context's local key.
		// All other local entries and the complete session snapshot stay exact.
		const afterHistory = { local: { ...stored.local, [historyKey]: historyValue }, session: stored.session };
		await field.blur();
		await settle(page);
		const blurred = await page.evaluate(() => ({ local: { ...localStorage }, session: { ...sessionStorage } }));
		expect(blurred).toEqual(afterHistory);
		const blurEffects = await probe(page);
		expect(blurEffects.storage.length).toBeGreaterThan(0);
		for (const write of blurEffects.storage) expect(write).toEqual(allowedHistoryWrite);
		await clearSearch(page).click();
		await expectRows(page, API_IDS);
		await expectFindCount(page, ITEMS.length);
		await expect(field).toHaveValue('');
		const restored = await page.getByTestId('library-item').evaluateAll((rows) => rows.map((row) => row.getAttribute('data-id')));
		const stillChecked = await page.locator('[data-testid="library-item"][data-id="canon-plain"] input.nt-library-select').isChecked();
		expect(stillChecked).toBe(true);
		const cleared = await page.evaluate(() => ({ local: { ...localStorage }, session: { ...sessionStorage } }));
		expect(cleared).toEqual(afterHistory);
		const effects = await probe(page);
		// Reject even transient unrelated writes (including other history contexts),
		// while allowing idempotent saves of the same query at blur/Clear.
		for (const write of effects.storage) expect(write).toEqual(allowedHistoryWrite);
		await info.attach('history-storage-writes', { body: JSON.stringify(effects.storage), contentType: 'application/json' });
		const historyWriteShapes = [...new Map(effects.storage.map((write) => [JSON.stringify(write), write])).values()];
		await expect(page.locator('audio')).toHaveCount(0);
		await expect(page.getByTestId('queue-item')).toHaveCount(0);
		const unstarred = await page.getByRole('button', { name: /^Unstar / }).count();
		const { local: blurLocal } = blurred;
		const { local: clearLocal } = cleared;
		return {
			restored, hidden: hidden?.replace(/\s+/g, ' ').trim(), libraryCalls: library.requests() - callsBefore + 1,
			requests, media: effects.media, typingStorageWrites: typingEffects.storage,
			blurHistory: JSON.parse(blurLocal[historyKey]), clearHistory: JSON.parse(clearLocal[historyKey]),
			historyWriteShapes, unstarred
		};
	});
});

test('CF-B11 demo unicode filtering leaves playback, order, selection and storage untouched', async ({ page, baseURL }, info) => {
	await openDemo(page, baseURL!);
	await page.getByTestId('queue-select-second-signal').click();
	await page.getByTestId('demo-audio').evaluate((audio: HTMLAudioElement) => {
		audio.dispatchEvent(new Event('playing'));
		audio.currentTime = 42.5;
		audio.dispatchEvent(new Event('timeupdate'));
		window.__canonDemo!.audio = audio;
	});
	await expect(page.getByTestId('player-status')).toHaveText('Status: playing');
	await settle(page);
	const before = await demoSnapshot(page);
	expect(before.time).toBe(42.5);
	const requests: string[] = [];
	page.on('request', (request) => requests.push(`${request.method()} ${new URL(request.url()).pathname}`));
	await receipt(info, { filtered: [], restored: DEMO_ORDER, unchanged: true, requests: [] }, async () => {
		const input = queueInput(page);
		if ((await input.count()) !== 1) return { error: 'demo queue-only Filter queue input missing' };
		await input.tap();
		await input.pressSequentially(`${LIGATURE_FI}xture ${E_DECOMPOSED}mo`, { delay: 5 });
		await settle(page);
		const filtered = await queueOrder(page);
		const during = await demoSnapshot(page);
		await input.fill('');
		await input.pressSequentially('k j m r ');
		await input.press('ArrowLeft');
		await input.press('Enter');
		await queueClear(page).click();
		await settle(page);
		const after = await demoSnapshot(page);
		const current = await page.evaluate(() => JSON.parse(sessionStorage.getItem('nntune:demo-queue:v1') ?? 'null')?.currentId);
		expect(current).toBe('second-signal');
		return { filtered, restored: await queueOrder(page), unchanged: JSON.stringify(during) === JSON.stringify(before) && JSON.stringify(after) === JSON.stringify(before), requests };
	});
});
