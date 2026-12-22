import { expect, test, type Page } from '@playwright/test';

const LOGIN_GENERIC = 'Sign-in failed. Try again or use an email link.';

declare global {
	interface Window {
		__passkeyGetCalls?: number;
		__releasePasskey?: () => void;
	}
}

async function installGetDouble(page: Page, { hold = false } = {}): Promise<void> {
	await page.addInitScript((holdCeremony) => {
		class FixturePublicKeyCredential {
			id = 'fixture-credential';
			rawId = new Uint8Array([1]).buffer;
			type = 'public-key';
			authenticatorAttachment = 'platform';
			response = {
				clientDataJSON: new Uint8Array([2]).buffer,
				authenticatorData: new Uint8Array([3]).buffer,
				signature: new Uint8Array([4]).buffer,
				userHandle: null
			};
			getClientExtensionResults() {
				return {};
			}
		}
		Object.defineProperty(window, 'PublicKeyCredential', {
			value: FixturePublicKeyCredential
		});
		window.__passkeyGetCalls = 0;
		Object.defineProperty(navigator, 'credentials', {
			value: {
				get: () => {
					window.__passkeyGetCalls = (window.__passkeyGetCalls ?? 0) + 1;
					if (!holdCeremony) return Promise.resolve(new FixturePublicKeyCredential());
					return new Promise((resolve) => {
						window.__releasePasskey = () => resolve(new FixturePublicKeyCredential());
					});
				}
			}
		});
	}, hold);
}

interface LoginTraffic {
	startPosts: number;
	finishPosts: number;
}

async function routeLogin(page: Page, { finishStatus = 200 } = {}): Promise<LoginTraffic> {
	const traffic: LoginTraffic = { startPosts: 0, finishPosts: 0 };
	await page.route('**/v1/auth/passkey/login/start', async (route) => {
		traffic.startPosts += 1;
		await route.fulfill({
			status: 200,
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify({ challenge: 'Y2hhbGxlbmdl', allow_credentials: [], rp_id: 'localhost' })
		});
	});
	await page.route('**/v1/auth/passkey/login/finish', async (route) => {
		traffic.finishPosts += 1;
		await route.fulfill({
			status: finishStatus,
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify(
				finishStatus === 200 ? { ok: true } : { error: 'check your email and try again' }
			)
		});
	});
	return traffic;
}

async function getCalls(page: Page): Promise<number> {
	return page.evaluate(() => window.__passkeyGetCalls ?? 0);
}

test('login: re-clicking while a passkey ceremony is in flight is a no-op, never a failure', async ({
	page
}) => {
	await installGetDouble(page, { hold: true });
	const traffic = await routeLogin(page);

	await page.goto('/login');
	await page.locator('input[type="email"]').fill('alice@example.com');
	const button = page.getByRole('button', { name: /sign in with passkey/i });
	await button.click();

	await expect.poll(() => traffic.startPosts).toBe(1);
	await expect.poll(() => getCalls(page)).toBe(1);

	await expect(button).toBeDisabled();
	const status = page.getByRole('status');
	await expect(status).toBeVisible();
	await expect(status).toContainText(/sign|passkey|working|wait/i);
	await expect(page.getByRole('alert')).toHaveCount(0);
	await expect(page.getByText(LOGIN_GENERIC)).toHaveCount(0);

	await button.click({ force: true }).catch(() => {});
	await button.evaluate((el) => (el as HTMLButtonElement).click()).catch(() => {});
	await expect(page.getByRole('alert')).toHaveCount(0);
	await expect(page.getByText(LOGIN_GENERIC)).toHaveCount(0);
	await expect(button).toBeDisabled();
	expect(traffic.startPosts).toBe(1);
	expect(await getCalls(page)).toBe(1);
	expect(traffic.finishPosts).toBe(0);

	await page.evaluate(() => window.__releasePasskey?.());
	await page.waitForURL('/library');
	expect(traffic.startPosts).toBe(1);
	expect(traffic.finishPosts).toBe(1);
});

test('login: a genuine finish failure still shows the exact generic message and re-enables the button', async ({
	page
}) => {
	await installGetDouble(page);
	const traffic = await routeLogin(page, { finishStatus: 401 });

	await page.goto('/login');
	await page.locator('input[type="email"]').fill('alice@example.com');
	const button = page.getByRole('button', { name: /sign in with passkey/i });
	await button.click();

	await expect(page.getByRole('alert')).toHaveText(LOGIN_GENERIC);
	await expect(button).toBeEnabled();
	expect(traffic.finishPosts).toBe(1);
});
