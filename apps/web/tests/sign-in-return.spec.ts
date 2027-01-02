import { expect, test, type BrowserContext, type Page } from '@playwright/test';

const SONG = '/track/0ed0bcfc-ffd4-5be3-8395-03d4708562f7';
const CHART = '/browse/charts/songs?period=day';

type IssuedLinks = {
	tokens: Map<string, string | null>;
	issued: string[];
	used: Set<string>;
};

async function installMockApi(context: BrowserContext, links: IssuedLinks) {
	await context.route('**/v1/**', (route) => route.fulfill({ status: 401, json: { code: 'unauthorized' } }));
	await context.route('**/v1/auth/magic/start', async (route) => {
		const body = JSON.parse(route.request().postData() ?? '{}') as { return_path?: unknown };
		const token = `fixture-token-${links.issued.length + 1}`;
		const returnPath = typeof body.return_path === 'string' ? body.return_path : null;
		links.issued.push(token);
		links.tokens.set(token, returnPath);
		await route.fulfill({ json: { ok: true } });
	});
	await context.route('**/v1/auth/magic/finish', async (route) => {
		const body = JSON.parse(route.request().postData() ?? '{}') as { token?: string };
		const token = body.token ?? '';
		if (!links.tokens.has(token) || links.used.has(token)) {
			await route.fulfill({ status: 401, json: { error: 'check your email and try again' } });
			return;
		}
		links.used.add(token);
		const returnPath = links.tokens.get(token);
		await route.fulfill({
			json: {
				ok: true,
				email: 'ada@example.com',
				...(returnPath ? { return_path: returnPath } : {})
			}
		});
	});
	await context.route('**/v1/auth/passkey/login/start', (route) =>
		route.fulfill({ json: { challenge: 'Y2hhbGxlbmdl', allow_credentials: [], rp_id: 'localhost' } }));
	await context.route('**/v1/auth/passkey/login/finish', (route) => route.fulfill({ json: { ok: true } }));
}

/** A signed-out browser in which either way of signing in works. */
async function signedOut(page: Page): Promise<IssuedLinks> {
	const links: IssuedLinks = { tokens: new Map(), issued: [], used: new Set() };
	await installMockApi(page.context(), links);
	await page.addInitScript(() => {
		const bytes = new Uint8Array([1]).buffer;
		class Credential {
			id = 'fixture-credential';
			rawId = bytes;
			type = 'public-key';
			authenticatorAttachment = 'platform';
			response = { clientDataJSON: bytes, authenticatorData: bytes, signature: bytes, userHandle: null };
			getClientExtensionResults() { return {}; }
		}
		Object.defineProperty(window, 'PublicKeyCredential', { value: Credential });
		Object.defineProperty(navigator, 'credentials', { value: { get: async () => new Credential() } });
	});
	return links;
}

async function signInFromSong(page: Page) {
	await page.goto(SONG);
	const promise = page.getByText('Songs are for members. Sign in and we will bring you back.');
	await expect(promise).toBeVisible();
	await promise.getByRole('link', { name: 'Sign in' }).click();
	await page.waitForURL((url) => url.pathname === '/login');
	await page.locator('input[type="email"]').fill('ada@example.com');
}

const passkey = (page: Page) => page.getByRole('button', { name: 'Sign in with passkey' }).click();
const askForLink = (page: Page) => page.getByRole('button', { name: 'Email me a sign-in link' }).click();
const useLink = async (page: Page, token: string) => {
	await page.goto(`/auth/magic?token=${encodeURIComponent(token)}`);
	await page.getByRole('button', { name: 'Sign in with this link' }).click();
	await page.waitForURL((url) => url.pathname !== '/auth/magic');
};

test('a passkey sign-in returns to the song it started from', async ({ page }) => {
	await signedOut(page);
	await signInFromSong(page);
	await passkey(page);
	await page.waitForURL((url) => url.pathname !== '/login');
	expect(new URL(page.url()).pathname).toBe(SONG);
});

for (const length of [2048, 2049]) {
	test(`the song prompt promises a return only when the ${length}-byte destination survives sign-in`, async ({ page }) => {
		await signedOut(page);
		const song = (SONG + '?t=90&campaign=').padEnd(length, 'a');
		await page.goto(song);
		const prompt = page.getByText('Songs are for members.');
		await expect(prompt).toBeVisible();
		const returns = length === 2048;
		expect.soft(await prompt.innerText()).toBe(returns
			? 'Songs are for members. Sign in and we will bring you back.'
			: 'Songs are for members. Sign in.');
		await prompt.getByRole('link', { name: 'Sign in' }).click();
		await page.waitForURL((url) => url.pathname === '/login');
		expect.soft(new URL(page.url()).searchParams.get('next')).toBe(returns ? song : null);
		await page.locator('input[type="email"]').fill('ada@example.com');
		await passkey(page);
		await page.waitForURL((url) => url.pathname !== '/login');
		const landed = new URL(page.url());
		expect(landed.pathname + landed.search).toBe(returns ? song : '/library');
	});
}

test('multiple email links each return to the page that requested them, even across browsers', async ({ page, browser }) => {
	const links = await signedOut(page);

	await signInFromSong(page);
	await askForLink(page);
	await expect(page.getByText('Open it and we will bring you back.')).toBeVisible();

	await page.goto(`/login?next=${encodeURIComponent(CHART)}`);
	await page.locator('input[type="email"]').fill('ada@example.com');
	await askForLink(page);
	await expect(page.getByText('Open it and we will bring you back.')).toBeVisible();

	await page.goto('/login');
	await page.locator('input[type="email"]').fill('ada@example.com');
	await askForLink(page);
	await expect(page.getByText('Check your inbox for a sign-in link.')).toBeVisible();
	await expect(page.getByText('bring you back')).toHaveCount(0);

	expect(links.issued).toHaveLength(3);
	const [songToken, chartToken, bareToken] = links.issued;

	// Opening the first link first still returns to the song, not the chart or Library.
	const fromInbox = await page.context().newPage();
	await useLink(fromInbox, songToken!);
	expect(new URL(fromInbox.url()).pathname).toBe(SONG);

	// Opening the second link in a separate browser context with no shared storage returns to the chart.
	const otherBrowser = await browser.newContext();
	try {
		await installMockApi(otherBrowser, links);
		const otherPage = await otherBrowser.newPage();
		await useLink(otherPage, chartToken!);
		const chartUrl = new URL(otherPage.url());
		expect(chartUrl.pathname + chartUrl.search).toBe(CHART);

		await useLink(otherPage, bareToken!);
		expect(new URL(otherPage.url()).pathname).toBe('/library');
	} finally {
		await otherBrowser.close();
	}
});

test('a redeemed link retains its retry until another tab makes the destination ambiguous', async ({ page }) => {
	await signedOut(page);
	await signInFromSong(page);
	await askForLink(page);
	await expect(page.getByText('Check your inbox')).toBeVisible();
	await useLink(page, 'fixture-token-1');

	await page.goto('/auth/magic?token=fixture-token-1');
	await page.getByRole('button', { name: 'Sign in with this link' }).click();
	const retry = page.getByRole('link', { name: 'Request a new one', exact: true });
	await expect(retry).toHaveAttribute('href', '/login?next=' + encodeURIComponent(SONG));

	const other = await page.context().newPage();
	await other.goto(`/login?next=${encodeURIComponent(CHART)}`);
	await other.locator('input[type="email"]').fill('bob@example.com');
	await askForLink(other);
	await expect(other.getByText('Check your inbox')).toBeVisible();
	await expect(retry).toHaveAttribute('href', '/login');
});

test('asking for a second link from the email page keeps a single target and drops an ambiguous one', async ({ page }) => {
	await signedOut(page);
	await signInFromSong(page);
	await askForLink(page);
	await expect(page.getByText('Check your inbox')).toBeVisible();

	await page.goto('/auth/magic?token=fixture-token-1');
	await page.getByRole('link', { name: 'Cancel — request a new one' }).click();
	await page.waitForURL((url) => url.pathname === '/login');
	expect(new URL(page.url()).searchParams.get('next')).toBe(SONG);

	await page.goto(`/login?next=${encodeURIComponent(CHART)}`);
	await page.locator('input[type="email"]').fill('ada@example.com');
	await askForLink(page);
	await expect(page.getByText('Check your inbox')).toBeVisible();

	await page.goto('/auth/magic?token=fixture-token-2');
	await page.getByRole('link', { name: 'Cancel — request a new one' }).click();
	await page.waitForURL((url) => url.pathname === '/login');
	expect(new URL(page.url()).searchParams.get('next')).toBeNull();
});

for (const query of ['', '?next=%2F%2Fevil.example', '?next=https%3A%2F%2Fevil.example', '?next=%2F.%2F%2Fevil.example']) {
	test(`a sign-in at /login${query} ends in the Library and promises no return`, async ({ page }) => {
		await signedOut(page);
		await page.goto(`/login${query}`);
		await page.locator('input[type="email"]').fill('ada@example.com');
		await askForLink(page);
		await expect(page.getByText('Check your inbox for a sign-in link.')).toBeVisible();
		await expect(page.getByText('bring you back')).toHaveCount(0);
		await passkey(page);
		await page.waitForURL((url) => url.pathname !== '/login');
		expect(new URL(page.url()).pathname).toBe('/library');
	});
}

test('long multibyte search returns while paths over 2048 bytes promise nothing and omit return_path', async ({ page }) => {
	const links = await signedOut(page);
	const longSearch = `/search?${new URLSearchParams({ q: '音'.repeat(60) })}`;
	await page.goto(`/login?next=${encodeURIComponent(longSearch)}`);
	await page.locator('input[type="email"]').fill('ada@example.com');
	await askForLink(page);
	await expect(page.getByText('Open it and we will bring you back.')).toBeVisible();

	const overLimit = `/search?q=${'a'.repeat(2039)}`;
	await page.goto(`/login?next=${encodeURIComponent(overLimit)}`);
	await page.locator('input[type="email"]').fill('ada@example.com');
	await askForLink(page);
	await expect(page.getByText('Check your inbox for a sign-in link.')).toBeVisible();
	await expect(page.getByText('bring you back')).toHaveCount(0);

	expect(links.issued).toHaveLength(2);
	const [longToken, overToken] = links.issued;
	expect(links.tokens.get(longToken!)).toBe(longSearch);
	expect(links.tokens.get(overToken!)).toBeNull();

	await useLink(page, longToken!);
	const returned = new URL(page.url());
	expect(returned.pathname + returned.search).toBe(longSearch);

	await useLink(page, overToken!);
	expect(new URL(page.url()).pathname).toBe('/library');
});
