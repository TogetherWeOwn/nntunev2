import { expect, test, type Page, type Route } from '@playwright/test';
import { installApprovedDesignFixture } from './fixtures/approved-design.js';
import { installCatalogueMocks } from './fixtures/catalogue-mocks.js';
import { installPlaylistMocks, PlaylistApi } from './fixtures/playlist-mocks.js';
import { visualBinding } from './fixtures/signed-in-visual.js';
import { routeOnce } from './helpers/route-once.js';

const ASSETS = '**/_app/immutable/**';
const LOAD_FAILURE = 'We couldn’t open that. Try again, or reload the page.';
const SIGN_OUT_FAILURE = 'Could not sign out. Please try again.';
const DUPLICATE_FAILURE = 'We couldn’t duplicate that playlist.';
const fail = (route: Route) => route.abort();

interface LiveInsertion {
	text: string;
}

declare global {
	interface Window {
		__toastLiveInsertions?: LiveInsertion[];
	}
}

function trackLiveInsertions(): void {
	const selector = '[role="status"], [role="alert"], [aria-live="polite"], [aria-live="assertive"]';
	const records: LiveInsertion[] = [];
	window.__toastLiveInsertions = records;
	const visible = (el: Element): boolean => {
		if (el.closest('[aria-hidden="true"], [aria-live="off"], [hidden], [inert]')) return false;
		for (let cur: Element | null = el; cur; cur = cur.parentElement) {
			const style = getComputedStyle(cur);
			if (style.display === 'none' || style.visibility === 'hidden') return false;
		}
		return true;
	};
	const textOf = (node: Node) => node.textContent?.replace(/\s+/g, ' ').trim() ?? '';
	new MutationObserver((mutations) => {
		for (const mutation of mutations) {
			if (mutation.type === 'childList') {
				for (const node of mutation.addedNodes) {
					if (node.nodeType !== Node.ELEMENT_NODE && node.nodeType !== Node.TEXT_NODE) continue;
					const host = node.nodeType === Node.ELEMENT_NODE ? (node as Element) : mutation.target.parentElement;
					const region = host?.closest(selector);
					if (!region || !visible(region)) continue;
					const text = textOf(node);
					if (text) records.push({ text });
				}
			} else if (mutation.type === 'characterData') {
				const region = mutation.target.parentElement?.closest(selector);
				if (!region || !visible(region)) continue;
				const text = textOf(mutation.target);
				if (text) records.push({ text });
			}
		}
	}).observe(document.body, { subtree: true, childList: true, characterData: true });
}

async function announcementsContaining(page: Page, snippet: string): Promise<string[]> {
	return page.evaluate(
		(needle) => (window.__toastLiveInsertions ?? []).map((entry) => entry.text).filter((text) => text.includes(needle)),
		snippet
	);
}

async function openLibrary(page: Page) {
	const errors: Error[] = [];
	page.on('pageerror', (error) => errors.push(error));
	await installCatalogueMocks(page);
	await installApprovedDesignFixture(page);
	await installPlaylistMocks(page, new PlaylistApi({ playlists: [{ id: 'run', name: 'Morning run' }] }));
	await page.route('**/v1/me/likes/session', (route) => route.fulfill({ json: { session_binding: visualBinding } }));
	await page.goto('/library');
	await expect(page.getByTestId('library-sidebar').locator('a[href="/playlist/run"]')).toBeVisible();
	await page.waitForLoadState('networkidle');
	await expect(page.getByTestId('toast')).toHaveCount(0);
	return { errors };
}

test('first message appears with immutable assets blocked, recovers after assets return, and announces once', async ({ page }) => {
	const { errors } = await openLibrary(page);
	await page.evaluate(trackLiveInsertions);

	const openCreateFolder = async () => {
		await page.getByRole('main').getByRole('button', { name: 'Create', exact: true }).click();
		await page.getByRole('menuitem', { name: 'Create a playlist folder', exact: true }).click();
	};
	const duplicateRun = async () => {
		const row = page.getByTestId('library-sidebar').locator('a[href="/playlist/run"]');
		await row.focus();
		await page.keyboard.press('Shift+F10');
		await page.getByRole('menuitem', { name: 'Duplicate', exact: true }).click();
	};

	await page.route(ASSETS, fail);
	const failed = page.waitForEvent('requestfailed', {
		predicate: (request) => request.url().includes('/PlaylistDialogs.'),
		timeout: 5_000
	});
	await openCreateFolder();
	await failed;

	const failure = page.getByTestId('toast').filter({ hasText: LOAD_FAILURE });
	await expect(failure).toHaveCount(1);
	await expect(failure).toBeInViewport();
	await expect(page.getByRole('dialog')).toHaveCount(0);

	const region = page.locator('[role="status"]').filter({ hasText: LOAD_FAILURE });
	await expect(region).toHaveCount(1);
	await expect(region).toHaveAttribute('aria-live', 'polite');
	expect(await region.evaluate((el) => getComputedStyle(el).position)).toBe('fixed');
	expect(await announcementsContaining(page, LOAD_FAILURE)).toHaveLength(1);

	await page.unroute(ASSETS, fail);

	await duplicateRun();
	const duplicated = page.getByTestId('toast').filter({ hasText: 'Made Morning run (copy)' });
	await expect(duplicated).toHaveCount(1);
	await expect(duplicated).toBeVisible();
	await expect(duplicated.getByRole('button', { name: 'View', exact: true })).toBeVisible();
	await expect(failure).toHaveCount(1);
	await expect(page.locator('[role="status"]').filter({ hasText: 'Made Morning run (copy)' })).toHaveCount(1);
	expect(await announcementsContaining(page, LOAD_FAILURE)).toHaveLength(1);
	expect(await announcementsContaining(page, 'Made Morning run (copy)')).toHaveLength(1);

	await openCreateFolder();
	const dialog = page.getByRole('dialog', { name: 'Create folder' });
	await expect(dialog).toHaveCount(1);
	await expect(failure).toHaveCount(0);
	await page.keyboard.press('Escape');
	await expect(dialog).toHaveCount(0);

	await duplicated.getByRole('button', { name: 'View', exact: true }).click();
	await page.waitForURL('**/playlist/p1');
	await expect(page.getByTestId('toast')).toHaveCount(0);

	await routeOnce(page, '**/v1/me/playlists/run/duplicate', (route) => route.fulfill({
		status: 409,
		headers: { 'x-request-id': '0123456789abcdef' },
		json: { code: 'conflict', message: 'Busy', retryable: false }
	}));
	await duplicateRun();

	const withReference = page.getByTestId('toast').filter({ hasText: DUPLICATE_FAILURE });
	await expect(withReference).toHaveCount(1);
	await expect(withReference).toContainText('0123456789abcdef');
	await expect(withReference.getByRole('button', { name: 'Copy code', exact: true })).toBeVisible();
	expect(await announcementsContaining(page, DUPLICATE_FAILURE)).toHaveLength(1);
	expect(errors).toEqual([]);
});

test('first message with immutable assets blocked keeps its 8-second auto-dismiss timeout', async ({ page }) => {
	const errors: Error[] = [];
	page.on('pageerror', (error) => errors.push(error));
	await page.clock.install({ time: new Date('2026-10-19T12:00:00Z') });
	await page.route('**/api/library', (route) => route.fulfill({ json: [] }));
	await page.route('**/v1/me/subscription', (route) => route.fulfill({
		status: 200,
		json: {
			state: 'no_subscription',
			planId: null,
			status: null,
			currentPeriodEnd: null,
			graceUntil: null,
			cancelAtPeriodEnd: false
		}
	}));

	await page.goto('/account/security');
	await expect(page.getByRole('button', { name: /sign out everywhere/i })).toBeVisible();
	await page.waitForLoadState('networkidle');
	await expect(page.getByTestId('toast')).toHaveCount(0);

	await page.clock.pauseAt(new Date('2026-10-19T12:05:00Z'));
	await page.route(ASSETS, fail);
	await page.route('**/v1/session/logout', fail);

	await page.getByRole('button', { name: 'Account menu', exact: true }).click();
	await page.getByRole('menuitem', { name: 'Sign out', exact: true }).click();

	const toast = page.getByTestId('toast').filter({ hasText: SIGN_OUT_FAILURE });
	await expect(toast).toHaveCount(1);
	await expect(toast).toBeInViewport();

	await page.clock.runFor(7_500);
	await expect(toast).toHaveCount(1);

	await page.clock.runFor(600);
	await expect(toast).toHaveCount(0);
	expect(errors).toEqual([]);
});
