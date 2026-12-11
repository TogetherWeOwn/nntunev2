import { expect, test, type Locator, type Page } from '@playwright/test';

const LOGIN_GENERIC = 'Sign-in failed. Try again or use an email link.';
const DISMISSAL = 'You dismissed the passkey prompt';
const LABEL_KEY = 'nntune:signed-in-email';
const ATTEMPTED = 'alice@example.com';
const RELABEL = 'mallory@example.com';

declare global {
	interface Window {
		__passkeyGetCalls?: number;
		__releasePasskey?: () => void;
		__dismissPasskey?: (errorName?: string) => void;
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
					return new Promise((resolve, reject) => {
						window.__releasePasskey = () => resolve(new FixturePublicKeyCredential());
						window.__dismissPasskey = (errorName = 'NotAllowedError') =>
							reject(new DOMException('fixture ceremony rejection', errorName));
					});
				}
			}
		});
	}, hold);
}

interface LoginTraffic {
	startBodies: Array<Record<string, unknown>>;
	finishPosts: number;
}

async function routeLogin(page: Page, { finishStatus = 200 } = {}): Promise<LoginTraffic> {
	const traffic: LoginTraffic = { startBodies: [], finishPosts: 0 };
	await page.route('**/v1/auth/passkey/login/start', async (route) => {
		traffic.startBodies.push(route.request().postDataJSON() as Record<string, unknown>);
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

async function storedLabel(page: Page): Promise<string | null> {
	return page.evaluate((key) => window.sessionStorage.getItem(key), LABEL_KEY);
}

async function isLocked(input: Locator): Promise<boolean> {
	return input.evaluate((el) => {
		const field = el as HTMLInputElement;
		return field.disabled || field.readOnly;
	});
}

async function startHeldAttempt(page: Page, traffic: LoginTraffic, email: string): Promise<Locator> {
	await page.goto('/login');
	const input = page.locator('input[type="email"]');
	await input.fill(email);
	await page.getByRole('button', { name: /sign in with passkey/i }).click();
	await expect.poll(() => traffic.startBodies.length).toBe(1);
	await expect.poll(() => getCalls(page)).toBe(1);
	return input;
}

test('login: a programmatic mid-flight mutation of the email field cannot relabel the completed sign-in', async ({
	page
}) => {
	await installGetDouble(page, { hold: true });
	const traffic = await routeLogin(page);
	const input = await startHeldAttempt(page, traffic, ATTEMPTED);
	await expect.poll(() => isLocked(input)).toBe(true);

	await input.evaluate((el, relabel) => {
		const field = el as HTMLInputElement;
		const setter = Object.getOwnPropertyDescriptor(
			window.HTMLInputElement.prototype,
			'value'
		)?.set;
		if (setter) setter.call(field, relabel);
		else field.value = relabel;
		field.dispatchEvent(new Event('input', { bubbles: true }));
		field.dispatchEvent(new Event('change', { bubbles: true }));
	}, RELABEL);
	await expect(input).toHaveValue(RELABEL);

	await page.evaluate(() => window.__releasePasskey?.());
	await page.waitForURL('/library');

	expect(traffic.startBodies).toEqual([{ email: ATTEMPTED }]);
	expect(traffic.finishPosts).toBe(1);
	await expect.poll(() => storedLabel(page)).toBe(ATTEMPTED);
});

test('login: dismissing the held passkey prompt restores email editing and stores no display label', async ({
	page
}) => {
	await installGetDouble(page, { hold: true });
	const traffic = await routeLogin(page);
	const input = await startHeldAttempt(page, traffic, ATTEMPTED);
	await expect.poll(() => isLocked(input)).toBe(true);

	await page.evaluate(() => window.__dismissPasskey?.('NotAllowedError'));

	const alert = page.getByRole('alert');
	await expect(alert).toContainText(DISMISSAL);
	await expect(alert).not.toHaveText(LOGIN_GENERIC);
	await expect.poll(() => isLocked(input)).toBe(false);
	await expect(input).toHaveValue(ATTEMPTED);
	await input.fill(RELABEL);
	await expect(input).toHaveValue(RELABEL);
	await expect(page.getByRole('button', { name: /sign in with passkey/i })).toBeEnabled();
	expect(page.url()).toContain('/login');
	expect(traffic.startBodies).toEqual([{ email: ATTEMPTED }]);
	expect(traffic.finishPosts).toBe(0);
	expect(await storedLabel(page)).toBeNull();
});

test('login: duplicate clicks during a held ceremony stay a no-op and the completed sign-in is labeled with the attempted email', async ({
	page
}) => {
	await installGetDouble(page, { hold: true });
	const traffic = await routeLogin(page);
	await startHeldAttempt(page, traffic, ATTEMPTED);

	const button = page.getByRole('button', { name: /sign in with passkey/i });
	await expect(button).toBeDisabled();
	await button.click({ force: true }).catch(() => {});
	await button.evaluate((el) => (el as HTMLButtonElement).click()).catch(() => {});
	await expect(page.getByRole('alert')).toHaveCount(0);
	await expect(page.getByText(LOGIN_GENERIC)).toHaveCount(0);
	expect(traffic.startBodies).toEqual([{ email: ATTEMPTED }]);
	expect(await getCalls(page)).toBe(1);
	expect(traffic.finishPosts).toBe(0);

	await page.evaluate(() => window.__releasePasskey?.());
	await page.waitForURL('/library');
	expect(traffic.startBodies).toEqual([{ email: ATTEMPTED }]);
	expect(traffic.finishPosts).toBe(1);
	await expect.poll(() => storedLabel(page)).toBe(ATTEMPTED);
});

for (const [label, email] of [
	['empty', ''],
	['whitespace-only', '   ']
] as const) {
	test(`login: ${label} email attempts nothing, stores no display label, and leaves the email editable`, async ({
		page
	}) => {
		await installGetDouble(page);
		const traffic = await routeLogin(page);

		await page.goto('/login');
		const input = page.locator('input[type="email"]');
		if (email.length > 0) await input.fill(email);
		const button = page.getByRole('button', { name: /sign in with passkey/i });
		await button.click();

		await expect(page.getByText(LOGIN_GENERIC)).toHaveCount(0);
		await expect(
			page.getByRole('status').or(page.getByRole('alert')).filter({ hasText: /email/i })
		).toBeVisible();
		await expect.poll(() => isLocked(input)).toBe(false);
		await expect(button).toBeEnabled();
		expect(page.url()).toContain('/login');
		expect(traffic.startBodies).toEqual([]);
		expect(traffic.finishPosts).toBe(0);
		expect(await getCalls(page)).toBe(0);
		expect(await storedLabel(page)).toBeNull();
	});
}
