import { appendFileSync } from 'node:fs';
import { gzipSync } from 'node:zlib';
import { expect, test, type Page } from '@playwright/test';

// CEIL-BUNDLE: LCP, INP, CLS and the client JS a cold load fetches, per route,
// on the preview build. Targets are advisory like the bundle budgets: a miss is
// a test annotation and a job-summary row. A metric that is not measured fails.
const TARGETS = { lcpMs: 1_000, inpMs: 100, cls: 0.02, jsRaw: 150_000, jsGzip: 60_000 };
// Route, its own <h1> and fixture content: proves the intended page rendered, not a redirect or error page.
const ROUTES = [['/', 'NNTune', null], ['/login', 'Sign in', null], ['/pricing', 'Plans and pricing', null],
	['/home', 'Home', 'Alpha'], ['/library', 'Library', 'Alpha']] as const;
const rows = ['Alpha', 'Bravo', 'Charlie'].map((title, i) => ({ id: `recording-${i}`, title, artist: 'Example Artist' }));
const libraryBinding = 'A'.repeat(43);

type Vitals = { supported: boolean; lcp: number | null; cls: number; inp: number | null; shifted: string[] };

function observeVitals() {
	const state = { lcp: null as number | null, shifts: [] as { t: number; v: number; nodes: string[] }[], events: new Map<number, number>() };
	Object.assign(window, { __vitals: state });
	if (!['largest-contentful-paint', 'layout-shift', 'event', 'first-input'].every((type) => PerformanceObserver.supportedEntryTypes.includes(type))) return;
	const observe = (type: string, onEntry: (entry: never) => void, extra = {}) =>
		new PerformanceObserver((list) => list.getEntries().forEach((entry) => onEntry(entry as never)))
			.observe({ type, buffered: true, ...extra });
	observe('largest-contentful-paint', (entry: PerformanceEntry) => { state.lcp = entry.startTime; });
	observe('layout-shift', (entry: PerformanceEntry & { value: number; hadRecentInput: boolean; sources?: { node?: Node | null }[] }) => {
		if (entry.hadRecentInput) return;
		// Name what moved so a CLS miss points at its cause.
		const nodes = (entry.sources ?? []).map(({ node }) => {
			const el = node instanceof Element ? node : node?.parentElement;
			const tag = el?.getAttribute('data-testid') ?? el?.classList[0];
			return el ? `${el.tagName.toLowerCase()}${tag ? `.${tag}` : ''}` : '#text';
		});
		state.shifts.push({ t: entry.startTime, v: entry.value, nodes });
	});
	observe('event', (entry: PerformanceEntry & { interactionId?: number }) => {
		const id = entry.interactionId ?? 0;
		if (id > 0) state.events.set(id, Math.max(state.events.get(id) ?? 0, entry.duration));
	}, { durationThreshold: 16 });
}

function readVitals(): Vitals {
	const state = (window as unknown as { __vitals: { lcp: number | null; shifts: { t: number; v: number; nodes: string[] }[]; events: Map<number, number> } }).__vitals;
	let cls = 0, current = 0, start = 0, previous = 0; // largest session window: gap < 1 s, span < 5 s
	for (const { t, v } of state.shifts) {
		current = current && t - previous < 1_000 && t - start < 5_000 ? current + v : ((start = t), v);
		previous = t;
		cls = Math.max(cls, current);
	}
	// Interactions under the 16 ms event threshold fall back to the first input's own duration.
	const firstInput = performance.getEntriesByType('first-input')[0];
	const inp = state.events.size ? Math.max(...state.events.values()) : (firstInput?.duration ?? null);
	const supported = ['largest-contentful-paint', 'layout-shift', 'event', 'first-input'].every((type) => PerformanceObserver.supportedEntryTypes.includes(type));
	const shifted = [...new Set(state.shifts.flatMap(({ nodes }) => nodes))].slice(0, 4);
	return { supported, lcp: state.lcp, cls, inp, shifted };
}

// A point in <main> on non-interactive content, so the click navigates nowhere.
function inertPoint(): { x: number; y: number } | null {
	const main = document.querySelector('main');
	const box = main?.getBoundingClientRect();
	if (!main || !box) return null;
	for (let y = box.top + 4; y < Math.min(box.bottom, innerHeight) - 2; y += 16) {
		for (let x = box.left + 4; x < Math.min(box.right, innerWidth) - 2; x += 16) {
			const hit = document.elementFromPoint(x, y);
			if (hit && main.contains(hit) && !hit.closest('a, button, input, select, textarea, label, summary, [role="button"], [tabindex]')) return { x, y };
		}
	}
	return null;
}

const summarise = (line: string) => process.env['GITHUB_STEP_SUMMARY'] && appendFileSync(process.env['GITHUB_STEP_SUMMARY'], `${line}\n`);

test.describe('Web Vitals and initial JS (advisory targets)', () => {
	test.describe.configure({ mode: 'serial' });
	test.beforeAll(() => {
		summarise(`## Web Vitals and initial JS per route (advisory)\n\nTargets: ${JSON.stringify(TARGETS)}; preview build, no throttling.\n`);
		summarise('| Route | LCP ms | INP ms | CLS | JS files | JS raw B | JS gzip B | Misses |\n| --- | ---: | ---: | ---: | ---: | ---: | ---: | --- |');
	});

	for (const [path, heading, content] of ROUTES) {
		test(`measures ${path}`, async ({ page }: { page: Page }) => {
			const signedInLibrary = path === '/library';
			await page.route('**/api/library', (route) => route.fulfill({
				json: rows,
				headers: signedInLibrary ? { 'x-nntune-session-binding': libraryBinding } : undefined
			}));
			if (signedInLibrary) {
				await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: libraryBinding } }));
				for (const preferencePath of ['/v1/me/likes', '/v1/me/taste/session']) {
					await page.route(`**${preferencePath}`, (route) => route.fulfill({ json: { session_binding: libraryBinding, items: [] } }));
				}
			}
			const scripts = new Map<string, Promise<Buffer>>();
			const origin = new URL(test.info().project.use.baseURL!).origin;
			page.on('response', (response) => {
				// Same-origin scripts, including the render-blocking appearance-init.js.
				const url = new URL(response.url());
				if (url.origin === origin && url.pathname.endsWith('.js') && !scripts.has(url.href)) {
					scripts.set(url.href, response.body());
				}
			});
			await page.addInitScript(observeVitals);
			const [response] = await Promise.all([
				page.goto(path),
				signedInLibrary && page.waitForResponse((response) =>
					response.ok() && new URL(response.url()).pathname === '/v1/me/taste/session')
			]);
			expect(response?.ok(), `${path} loaded`).toBe(true);
			await expect(page.locator('html[data-hydrated]')).toHaveCount(1);
			await expect(page.locator('main').first()).toBeVisible();
			const marker = page.locator('main h1').filter({ hasText: new RegExp(`^\\s*${heading}\\s*$`) });
			await expect(marker).toBeVisible();
			if (content) await expect(page.locator('main').getByText(content).first()).toBeVisible();
			if (signedInLibrary && process.env['PUBLIC_BROWSER_PLAYBACK'] === '1') {
				await expect(page.getByRole('button', { name: 'Private listening' })).toBeVisible();
			}
			// LCP stops at the first input: let the page settle and paint before clicking.
			await page.waitForLoadState('networkidle');
			await page.waitForFunction(() => (window as unknown as { __vitals: { lcp: number | null } }).__vitals.lcp !== null);
			const bodies = await Promise.all(scripts.values()); // include startup chunks fetched after hydration
			const point = await page.evaluate(inertPoint);
			expect(point, 'main has an inert point to click').not.toBeNull();
			await page.mouse.click(point!.x, point!.y);
			await page.waitForFunction(() => performance.getEntriesByType('first-input').length > 0);
			await page.waitForTimeout(250);
			const vitals = await page.evaluate(readVitals);
			expect(new URL(page.url()).pathname, 'still on the measured route').toBe(path);
			await expect(marker, 'the route rendered, not the error page').toBeVisible();
			expect(vitals.supported, 'LCP, layout-shift and event timing are observable').toBe(true);
			const raw = bodies.reduce((sum, body) => sum + body.length, 0);
			const gzip = bodies.reduce((sum, body) => sum + gzipSync(body, { level: 9 }).length, 0);

			expect(vitals.lcp, 'LCP was measured').not.toBeNull();
			expect(vitals.inp, 'an interaction was measured').not.toBeNull();
			expect(raw, 'client JS was fetched').toBeGreaterThan(0);
			const [lcp, inp, cls] = [Math.round(vitals.lcp!), Math.round(vitals.inp!), vitals.cls.toFixed(3)];
			const misses = [
				lcp > TARGETS.lcpMs && `LCP ${lcp} ms`,
				inp > TARGETS.inpMs && `INP ${inp} ms`,
				vitals.cls > TARGETS.cls && `CLS ${cls} (${vitals.shifted.join(' ') || 'unattributed'})`,
				raw > TARGETS.jsRaw && `JS ${raw} B raw`,
				gzip > TARGETS.jsGzip && `JS ${gzip} B gzip`
			].filter((miss): miss is string => Boolean(miss));
			for (const miss of misses) test.info().annotations.push({ type: 'warning', description: `${path}: ${miss} over target` });
			summarise(`| \`${path}\` | ${lcp} | ${inp} | ${cls} | ${bodies.length} | ${raw} | ${gzip} | ${misses.join(', ') || 'none'} |`);
			console.log(`web vitals: ${path} LCP ${lcp} ms, INP ${inp} ms, CLS ${cls}, JS ${bodies.length} files ${raw} B raw / ${gzip} B gzip${misses.length ? ` (advisory misses: ${misses.join(', ')})` : ''}`);
		});
	}
});
