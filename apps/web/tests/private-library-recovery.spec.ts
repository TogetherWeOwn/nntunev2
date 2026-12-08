import { expect, type Page } from '@playwright/test';
import { PRIVATE_MUSIC } from '../../../e2e/helpers/private-music-journey.js';
import { fixtureCookie, hasFixtureSession, test } from './helpers/private-music-fixture.js';
import { pageAction } from './helpers/library-page.js';

const { library, player } = PRIVATE_MUSIC;
const verifierPath = '/v1/me/likes/session';
const listener = { account: 'synthetic-listener', binding: 'A'.repeat(43) };
const nextListener = { account: 'synthetic-next-listener', binding: 'E'.repeat(43) };
const first = { id: '00000000-0000-4000-8000-000000000001', title: 'First catalogue track' };
const selected = { id: '00000000-0000-4000-8000-000000000002', title: 'Selected catalogue track' };
const added = { id: '00000000-0000-4000-8000-000000000003', title: 'New catalogue track' };

type Invitee = typeof listener;
type Track = typeof first;
type Listing = Track[] | 503;

async function mockCatalogue(
	page: Page,
	origin: string,
	readListing: (invitee: Invitee) => Listing | Promise<Listing>,
	invitees = [listener]
) {
	const context = page.context();
	const listingAccounts: (string | undefined)[] = [];
	await context.route('**/*', async (route) => {
		const request = route.request();
		const url = new URL(request.url());
		if (url.origin !== origin || request.method() !== 'GET') return route.abort();
		if (!url.search && (url.pathname === library.api || url.pathname === verifierPath)) {
			const cookie = await request.headerValue('cookie');
			const invitee = invitees.find(({ account }) => hasFixtureSession(cookie, account));
			if (url.pathname === library.api) listingAccounts.push(invitee?.account);
			if (!invitee) return route.fulfill({ status: 401 });
			if (url.pathname === verifierPath) return route.fulfill({ json: { session_binding: invitee.binding } });
			const listing = await readListing(invitee);
			if (listing === 503) return route.fulfill({ status: 503, json: { code: 'unavailable', retryable: true } });
			return route.fulfill({ headers: { 'x-nntune-session-binding': invitee.binding }, json: listing });
		}
		if (url.pathname.startsWith('/api/') || url.pathname.startsWith('/v1/')) return route.fulfill({ status: 404 });
		return route.continue();
	});

	return {
		listingAccounts,
		signIn: (invitee = listener) => context.addCookies([
			{ name: fixtureCookie, value: invitee.account, url: origin, httpOnly: true }
		])
	};
}

function row(page: Page, track: Track) {
	return page.getByTestId(library.item).and(page.locator(`[${library.id}="${track.id}"]`));
}

async function expectCatalogue(page: Page, tracks: Track[]) {
	await expect(page.getByTestId(library.item)).toHaveCount(tracks.length);
	for (const track of tracks) {
		await expect(row(page, track)).toContainText(track.title);
		await expect(row(page, track)).toBeVisible();
	}
}

test('Retry after a first-load 503 reads the current invited Library', async ({ page, origin }) => {
	let firstRead = true;
	const fixture = await mockCatalogue(page, origin, (invitee) => {
		if (firstRead) {
			firstRead = false;
			return 503;
		}
		return [invitee === listener ? first : added];
	}, [listener, nextListener]);
	await fixture.signIn();
	const listingUrl = origin + library.api;
	const [initial] = await Promise.all([page.waitForResponse(listingUrl), page.goto(origin + library.path)]);
	expect(initial.status()).toBe(503);
	const documentTimeOrigin = await page.evaluate(() => performance.timeOrigin);
	const alert = page.getByRole('alert');
	const retry = page.getByRole('button', { name: 'Retry', exact: true });
	await expect(alert).toHaveText('Library is not reachable right now.');
	await expectCatalogue(page, []);
	expect(fixture.listingAccounts).toEqual([listener.account]);

	// Replace the synthetic session while the failed Library document is still open.
	await fixture.signIn(nextListener);
	const [retried, verification] = await Promise.all([
		page.waitForResponse(listingUrl),
		page.waitForResponse(origin + verifierPath),
		retry.click()
	]);
	expect(retried.status()).toBe(200);
	expect(verification.status()).toBe(200);
	expect(await verification.json()).toEqual({ session_binding: nextListener.binding });
	await expectCatalogue(page, [added]);
	await expect(alert).toHaveCount(0);
	await expect(retry).toHaveCount(0);
	expect(fixture.listingAccounts).toEqual([listener.account, nextListener.account]);
	expect(await page.evaluate(() => performance.timeOrigin)).toBe(documentTimeOrigin);
});
