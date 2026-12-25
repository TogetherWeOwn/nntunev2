import { expect, test, type Page } from '@playwright/test';

const SONG = '/track/0ed0bcfc-ffd4-5be3-8395-03d4708562f7';

/** A signed-out browser in which either way of signing in works. */
async function signedOut(page: Page) {
	const context = page.context();
	await context.route('**/v1/**', (route) => route.fulfill({ status: 401, json: { code: 'unauthorized' } }));
	await context.route('**/v1/auth/magic/start', (route) => route.fulfill({ json: { ok: true } }));
	await context.route('**/v1/auth/magic/finish', (route) => route.fulfill({ json: { ok: true, email: 'ada@example.com' } }));
	await context.route('**/v1/auth/passkey/login/start', (route) =>
		route.fulfill({ json: { challenge: 'Y2hhbGxlbmdl', allow_credentials: [], rp_id: 'localhost' } }));
	await context.route('**/v1/auth/passkey/login/finish', (route) => route.fulfill({ json: { ok: true } }));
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
const useLink = async (page: Page) => {
	await page.goto('/auth/magic?token=fixture-token');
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

test('an email link opened in another tab returns to the song, once', async ({ page }) => {
	await signedOut(page);
	await signInFromSong(page);
	await askForLink(page);
	await expect(page.getByText('Open it in this browser and we will bring you back.')).toBeVisible();

	const fromInbox = await page.context().newPage();
	await useLink(fromInbox);
	expect(new URL(fromInbox.url()).pathname).toBe(SONG);

	await useLink(fromInbox);
	expect(new URL(fromInbox.url()).pathname).toBe('/library');
});

test('asking for a second link from the email page still returns to the song', async ({ page }) => {
	await signedOut(page);
	await signInFromSong(page);
	await askForLink(page);
	await expect(page.getByText('Check your inbox')).toBeVisible();

	await page.goto('/auth/magic?token=fixture-token');
	await page.getByRole('link', { name: 'Cancel — request a new one' }).click();
	await page.waitForURL((url) => url.pathname === '/login');
	expect(new URL(page.url()).searchParams.get('next')).toBe(SONG);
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
