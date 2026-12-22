import { expect, test, type Page } from '@playwright/test';

const FINISH = '**/v1/auth/magic/finish';

function confirmButton(page: Page) {
	return page.getByRole('button', { name: /sign in with this link/i });
}

async function expectRetryableConfirmState(page: Page) {
	const alert = page.getByRole('alert').first();
	await expect(alert).toContainText(/could not reach/i);
	await expect(alert).toContainText(/try again/i);
	await expect(page.getByText(/didn't work/i)).toHaveCount(0);
	await expect(confirmButton(page)).toBeVisible();
	await expect(confirmButton(page)).toBeEnabled();
}

for (const { status, error } of [
	{ status: 500, error: 'internal error' },
	{ status: 503, error: 'RAW_UPSTREAM_DETAIL_SENTINEL' }
]) {
	test(`${status} on redeem stays on confirm with a retryable alert, then the same link redeems`, async ({
		page
	}) => {
		let finishPosts = 0;
		await page.route(FINISH, async (route) => {
			finishPosts += 1;
			if (finishPosts === 1) {
				await route.fulfill({
					status,
					contentType: 'application/json',
					body: JSON.stringify({ error })
				});
			} else {
				await route.fulfill({
					status: 200,
					contentType: 'application/json',
					body: JSON.stringify({ ok: true, email: 'retry@example.com' })
				});
			}
		});

		await page.goto(`/auth/magic?token=fixture-retryable-${status}-token`);
		await expect(confirmButton(page)).toBeVisible();
		await confirmButton(page).click();

		await expectRetryableConfirmState(page);
		await expect(page.getByText(error, { exact: false })).toHaveCount(0);
		await page.waitForTimeout(1000);
		expect(finishPosts).toBe(1);

		await confirmButton(page).click();
		await page.waitForURL('/library');
		expect(finishPosts).toBe(2);
		await expect(page.getByRole('heading', { level: 1 })).toContainText('Library');
	});
}

test('network failure on redeem stays on confirm with a retryable alert, then the same link redeems', async ({
	page
}) => {
	let finishPosts = 0;
	await page.route(FINISH, async (route) => {
		finishPosts += 1;
		if (finishPosts === 1) {
			await route.abort('failed');
		} else {
			await route.fulfill({
				status: 200,
				contentType: 'application/json',
				body: JSON.stringify({ ok: true, email: 'offline@example.com' })
			});
		}
	});

	await page.goto('/auth/magic?token=fixture-retryable-offline-token');
	await expect(confirmButton(page)).toBeVisible();
	await confirmButton(page).click();

	await expectRetryableConfirmState(page);
	await page.waitForTimeout(1000);
	expect(finishPosts).toBe(1);

	await confirmButton(page).click();
	await page.waitForURL('/library');
	expect(finishPosts).toBe(2);
	await expect(page.getByRole('heading', { level: 1 })).toContainText('Library');
});

for (const status of [400, 404, 410]) {
	test(`${status} on redeem shows the generic spent-link state, not the retryable alert`, async ({
		page
	}) => {
		let finishPosts = 0;
		await page.route(FINISH, async (route) => {
			finishPosts += 1;
			await route.fulfill({
				status,
				contentType: 'application/json',
				body: JSON.stringify({ error: 'check your email and try again' })
			});
		});

		await page.goto(`/auth/magic?token=fixture-spent-${status}-token`);
		await expect(confirmButton(page)).toBeVisible();
		await confirmButton(page).click();

		await expect(page.getByRole('alert').first()).toContainText(/didn't work/i);
		await expect(page.getByText(/could not reach/i)).toHaveCount(0);
		expect(finishPosts).toBe(1);
	});
}

test('held redeem disables confirm, announces working politely, and ignores a second click', async ({
	page
}) => {
	let finishPosts = 0;
	let release!: () => void;
	const gate = new Promise<void>((resolve) => {
		release = resolve;
	});
	await page.route(FINISH, async (route) => {
		finishPosts += 1;
		await gate;
		await route.fulfill({
			status: 200,
			contentType: 'application/json',
			body: JSON.stringify({ ok: true, email: 'held@example.com' })
		});
	});

	await page.goto('/auth/magic?token=fixture-held-token');
	const confirm = confirmButton(page);
	const workingAnnouncement = page.getByRole('status').filter({ hasText: /signing you in/i });
	await expect(confirm).toBeVisible();
	await expect(workingAnnouncement).toHaveCount(0);
	await confirm.click();

	await expect.poll(() => finishPosts).toBe(1);
	const busyConfirm = page.getByRole('button', { name: /sign(ing)? in/i });
	await expect(busyConfirm).toBeDisabled();

	await expect(workingAnnouncement).toBeVisible();
	await expect(workingAnnouncement).not.toHaveAttribute('aria-live', /^(assertive|off)$/);

	await busyConfirm.evaluate((el) =>
		el.dispatchEvent(new MouseEvent('click', { bubbles: true, cancelable: true }))
	);
	await page.waitForTimeout(300);
	expect(finishPosts).toBe(1);

	release();
	await page.waitForURL('/library');
	expect(finishPosts).toBe(1);
	await expect(page.getByRole('heading', { level: 1 })).toContainText('Library');
});
