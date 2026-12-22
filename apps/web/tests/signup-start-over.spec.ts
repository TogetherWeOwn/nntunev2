import { expect, test, type Page } from '@playwright/test';

const SIGNUP_GENERIC =
	"That didn't work — re-enter the email code and invite code and try again. If it keeps failing, start over to get a fresh code.";
const FIRST_CHALLENGE = 'Zmlyc3Q=';
const SECOND_CHALLENGE = 'c2Vjb25k';

declare global {
	interface Window {
		__passkeyCreateCalls?: number;
		__releasePasskeyCreate?: () => void;
		__signupCreationOptions?: Array<{ handle: number[]; challenge: number[]; rpId?: string }>;
	}
}

async function installCreateDouble(
	page: Page,
	{ rejectNames = {}, hold = false }: { rejectNames?: Record<number, string>; hold?: boolean } = {}
): Promise<void> {
	await page.addInitScript(
		({ rejects, holdCeremony }) => {
			class FixturePublicKeyCredential {
				id = 'fixture-credential';
				rawId = new Uint8Array([1]).buffer;
				type = 'public-key';
				authenticatorAttachment = 'platform';
				response = {
					clientDataJSON: new Uint8Array([2]).buffer,
					attestationObject: new Uint8Array([3]).buffer
				};
				getClientExtensionResults() {
					return {};
				}
			}
			Object.defineProperty(window, 'PublicKeyCredential', {
				value: FixturePublicKeyCredential
			});
			window.__passkeyCreateCalls = 0;
			window.__signupCreationOptions = [];
			Object.defineProperty(navigator, 'credentials', {
				value: {
					create: async (options: CredentialCreationOptions) => {
						const key = options.publicKey!;
						window.__signupCreationOptions?.push({
							handle: Array.from(new Uint8Array(key.user.id as ArrayBuffer)),
							challenge: Array.from(new Uint8Array(key.challenge as ArrayBuffer)),
							rpId: key.rp.id
						});
						window.__passkeyCreateCalls = (window.__passkeyCreateCalls ?? 0) + 1;
						const calls = window.__passkeyCreateCalls;
						if (holdCeremony && calls === 1) {
							await new Promise<void>((resolve) => {
								window.__releasePasskeyCreate = () => resolve();
							});
						}
						const name = (rejects as Record<number, string>)[calls];
						if (name) throw new DOMException('fixture ceremony rejection', name);
						return new FixturePublicKeyCredential();
					}
				}
			});
		},
		{ rejects: rejectNames, holdCeremony: hold }
	);
}

interface SignupTraffic {
	startPosts: number;
	startBodies: Array<Record<string, unknown>>;
	finishPosts: number;
	finishBodies: Array<Record<string, unknown>>;
}

async function routeSignup(page: Page, { finishStatus = 200 } = {}): Promise<SignupTraffic> {
	const traffic: SignupTraffic = { startPosts: 0, startBodies: [], finishPosts: 0, finishBodies: [] };
	const challenges = [FIRST_CHALLENGE, SECOND_CHALLENGE];
	await page.route('**/v1/auth/passkey/register/start', async (route) => {
		traffic.startPosts += 1;
		traffic.startBodies.push(route.request().postDataJSON() as Record<string, unknown>);
		const challenge = challenges[Math.min(traffic.startPosts - 1, challenges.length - 1)];
		await route.fulfill({
			status: 200,
			headers: { 'content-type': 'application/json' },
			body: JSON.stringify({ challenge, user_id: 'dXNlcg', rp_id: 'localhost' })
		});
	});
	await page.route('**/v1/auth/passkey/register/finish', async (route) => {
		traffic.finishPosts += 1;
		traffic.finishBodies.push(route.request().postDataJSON() as Record<string, unknown>);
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

async function createCalls(page: Page): Promise<number> {
	return page.evaluate(() => window.__passkeyCreateCalls ?? 0);
}

function startOver(page: Page) {
	return page.getByRole('button', { name: /start over/i });
}

async function reachSignupCodeStep(page: Page, email = 'alice@example.com'): Promise<void> {
	await page.goto('/signup');
	await page.getByTestId('signup-email').fill(email);
	await page.getByTestId('signup-submit').click();
	await expect(page.getByLabel('Email code')).toBeVisible();
}

test('signup: Start over from code-sent sends nothing; the next start finishes with the fresh challenge', async ({
	page
}) => {
	await installCreateDouble(page);
	const traffic = await routeSignup(page);

	await reachSignupCodeStep(page, 'alice@example.com');
	await expect(startOver(page)).toBeVisible();
	await page.getByLabel('Email code').fill('stale-code');
	await page.getByLabel(/invite code/i).fill('stale-invite');

	await startOver(page).click();

	expect(traffic.startPosts).toBe(1);
	expect(traffic.finishPosts).toBe(0);
	expect(await createCalls(page)).toBe(0);
	const email = page.getByTestId('signup-email');
	await expect(email).toBeVisible();
	await expect(email).toBeEnabled();
	await expect(email).toHaveValue('alice@example.com');
	await expect(page.getByLabel('Email code')).toHaveCount(0);
	await expect(page.getByRole('alert')).toHaveCount(0);

	await email.fill('alice.corrected@example.com');
	await page.getByTestId('signup-submit').click();
	const code = page.getByLabel('Email code');
	await expect(code).toBeVisible();
	await expect(code).toHaveValue('');
	await expect(page.getByLabel(/invite code/i)).toHaveValue('');
	expect(traffic.startPosts).toBe(2);
	expect(traffic.startBodies[1]).toMatchObject({ email: 'alice.corrected@example.com' });

	await code.fill('fresh-code');
	await page.getByRole('button', { name: /finish creating account/i }).click();
	await page.waitForURL('/account/billing');

	expect(traffic.finishPosts).toBe(1);
	expect(traffic.finishBodies[0]).toMatchObject({
		challenge: SECOND_CHALLENGE,
		magic_token: 'fresh-code'
	});
	expect(traffic.finishBodies[0]?.challenge).not.toBe(FIRST_CHALLENGE);
	expect(traffic.finishBodies[0]).not.toHaveProperty('invite_code');
});

test('signup: Start over is hidden while finishing and returns with the settled state', async ({
	page
}) => {
	await installCreateDouble(page, { hold: true });
	const traffic = await routeSignup(page, { finishStatus: 401 });

	await reachSignupCodeStep(page);
	await page.getByLabel('Email code').fill('fixture-code');
	const finish = page.getByRole('button', { name: /finish creating account/i });
	await finish.click();

	await expect.poll(() => createCalls(page)).toBe(1);
	await expect(page.getByRole('button', { name: /creating/i })).toBeVisible();
	await expect(startOver(page)).toHaveCount(0);

	await page.evaluate(() => window.__releasePasskeyCreate?.());
	await expect(page.getByRole('alert')).toHaveText(SIGNUP_GENERIC);
	await expect(startOver(page)).toBeVisible();
	expect(traffic.finishPosts).toBe(1);
});

test('signup: RNG failure sends neither a creation nor a finish request', async ({ page }) => {
	await installCreateDouble(page);
	await page.addInitScript(() => {
		Object.defineProperty(crypto, 'getRandomValues', {
			value: () => { throw new Error('randomness unavailable'); }
		});
	});
	const traffic = await routeSignup(page);
	await reachSignupCodeStep(page);
	await page.getByLabel('Email code').fill('fixture-code');
	await page.getByRole('button', { name: /finish creating account/i }).click();
	await expect(page.getByRole('alert')).toHaveText(SIGNUP_GENERIC);
	expect(await createCalls(page)).toBe(0);
	expect(traffic.finishPosts).toBe(0);
});

test('signup: Start over activates from the keyboard', async ({ page }) => {
	await installCreateDouble(page);
	const traffic = await routeSignup(page);

	await reachSignupCodeStep(page);
	await page.getByLabel('Email code').fill('stale-code');

	await startOver(page).focus();
	await page.keyboard.press('Enter');

	await expect(page.getByTestId('signup-email')).toBeVisible();
	await expect(page.getByLabel('Email code')).toHaveCount(0);
	expect(traffic.startPosts).toBe(1);
	expect(traffic.finishPosts).toBe(0);
	expect(await createCalls(page)).toBe(0);
});
