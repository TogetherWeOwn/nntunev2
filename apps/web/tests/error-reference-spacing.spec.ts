import { expect, test, type Page } from '@playwright/test';
import { albums, artists } from './fixtures/catalogue-mocks.js';
import { installSearchMocks } from './fixtures/search-mocks.js';

const reference = '0123456789abcdef';
const [artist] = artists;
const request = 'Request Glass Harbor';

type Case = { place: string; path: string; api: RegExp; message: string; before?: (page: Page) => Promise<unknown> };
const cases: Case[] = [
	{ place: 'a chart', path: '/browse/charts/songs', api: /^\/v1\/charts\/tracks\//, message: 'This chart didn’t load.' },
	{ place: 'an artist', path: `/artist/${artist.mbid}`, api: /^\/v1\/artists\/[^/]+$/, message: 'Something went wrong.' },
	{ place: 'an artist section', path: `/artist/${artist.mbid}/appears-on`, api: /^\/v1\/artists\/[^/]+\/sections\//, message: 'Something went wrong.' },
	{ place: 'the Daylist', path: '/daylist', api: /^\/v1\/me\/daylist$/, message: 'Something went wrong.' },
	{ place: 'search', path: '/search?q=Fjord', api: /^\/v1\/search$/, message: 'Search isn’t available right now.' },
	{ place: 'new releases', path: '/new-releases', api: /^\/v1\/new-releases$/, message: 'New releases aren’t available right now.' },
	{
		place: 'more new releases', path: '/new-releases', api: /^\/v1\/new-releases$/, message: 'Couldn’t load more.',
		before: (page) => page.getByRole('button', { name: 'Show more' }).click()
	},
	{
		place: 'a song request', path: `/artist/${artist.mbid}`, api: /^\/v1\/track-requests$/, message: 'The request wasn’t sent. Try again.',
		before: (page) => page.getByRole('main').getByRole('button', { name: request, exact: true }).click()
	}
];

/** `api` fails, except for the first page of new releases when the case asks for more. */
async function open(page: Page, { path, api, before }: Case, headers: Record<string, string>) {
	await installSearchMocks(page);
	await page.route((url) => api.test(url.pathname), (route) => {
		const url = new URL(route.request().url());
		if (before && url.pathname === '/v1/new-releases' && !url.searchParams.has('cursor')) {
			const { image: _, ...row } = albums[0]!;
			return route.fulfill({ json: { items: [{ ...row, release_date: '2026-12-05', available: true }], next_cursor: 'next' } });
		}
		return route.fulfill({ status: 503, headers, json: { code: 'unavailable', message: 'down', retryable: true } });
	});
	await page.goto(path);
	await before?.(page);
}

for (const item of cases) {
	test(`a failure in ${item.place} puts a space before the support code sentence, and says only its message without a code`, async ({ page }) => {
		const alert = page.getByRole('main').getByRole('alert').filter({ hasText: item.message });
		await open(page, item, { 'x-request-id': reference });
		await expect(alert).toContainText(`${item.message} Give us this code if you contact support. ${reference}`);

		await page.unrouteAll();
		await open(page, item, {});
		await expect(alert).toHaveText(new RegExp(`^\\s*${item.message.replaceAll('.', '\\.')}\\s*(Try again)?\\s*$`));
	});
}
