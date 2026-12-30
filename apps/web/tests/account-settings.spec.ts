import { expect, test, type Page } from '@playwright/test';

async function mockAccount(page: Page) {
	const settings: Record<string, unknown> = {
		show_unavailable: true, tailored_recommendations: true, streaming_quality: 'auto', mono_audio: false,
		country: null, birthday: null, gender: null, email_news: false, email_new_music: false, autoplay: true
	};
	const puts: unknown[] = [];
	await page.route('**/v1/me/settings', async (route) => {
		if (route.request().method() === 'PUT') {
			const patch = route.request().postDataJSON() as Record<string, unknown>;
			puts.push(patch);
			Object.assign(settings, patch);
		}
		await route.fulfill({ status: 200, contentType: 'application/json', body: JSON.stringify(settings) });
	});
	await page.route('**/v1/me/export', (route) =>
		route.fulfill({ status: 200, contentType: 'application/zip', headers: { 'content-disposition': 'attachment; filename="nntune-export.zip"' }, body: 'PK' }));
	return puts;
}

test('profile saves optional fields and a reload shows them', async ({ page }) => {
	await mockAccount(page);
	await page.goto('/account/profile');
	await page.getByLabel('Country or region').selectOption('NZ');
	await page.getByLabel('Birthday').fill('1990-02-03');
	await page.getByLabel('Non-binary').check();
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('status').filter({ hasText: 'Saved.' })).toBeVisible();
	await page.reload();
	await expect(page.getByLabel('Country or region')).toHaveValue('NZ');
	await expect(page.getByLabel('Birthday')).toHaveValue('1990-02-03');
	await expect(page.getByLabel('Non-binary')).toBeChecked();
});

test('profile shows an error when saving fails', async ({ page }) => {
	await mockAccount(page);
	await page.route('**/v1/me/settings', (route) =>
		route.request().method() === 'PUT' ? route.fulfill({ status: 422, contentType: 'application/json', body: '{"code":"validation_failed","message":"no","retryable":false}' }) : route.fallback());
	await page.goto('/account/profile');
	await page.getByLabel('Birthday').fill('1990-02-03');
	await page.getByRole('button', { name: 'Save' }).click();
	await expect(page.getByRole('alert')).toContainText('We couldn’t save your profile');
	await expect(page.getByLabel('Birthday')).toHaveValue('1990-02-03');
});

test('notification choices and tailored recommendations persist, and the export downloads a zip', async ({ page }) => {
	const puts = await mockAccount(page);
	await page.goto('/account/notifications');
	const news = page.getByRole('switch', { name: 'News about NNTune' });
	await expect(news).toBeEnabled();
	await news.click();
	await expect(news).toHaveAttribute('aria-checked', 'true');
	await expect.poll(() => puts.length).toBe(1);
	await page.reload();
	await expect(page.getByRole('switch', { name: 'News about NNTune' })).toHaveAttribute('aria-checked', 'true');
	expect(puts).toEqual([{ email_news: true }]);

	await page.goto('/account/privacy');
	const tailored = page.getByRole('switch', { name: 'Tailored recommendations' });
	await expect(tailored).toBeEnabled();
	await tailored.click();
	await expect(tailored).toHaveAttribute('aria-checked', 'false');
	const [download] = await Promise.all([page.waitForEvent('download'), page.getByRole('button', { name: 'Download your data' }).click()]);
	expect(download.suggestedFilename()).toBe('nntune-export.zip');
	await expect(page.getByText('Your download has started.')).toBeVisible();
	await expect(page.getByText(/delete account/i)).toHaveCount(0);
});

test('audio settings save the quality and mono choices', async ({ page }) => {
	const puts = await mockAccount(page);
	await page.goto('/settings');
	const audio = page.getByTestId('settings-audio');
	await expect(audio.getByRole('radio', { name: /Data saver/ })).toBeEnabled();
	await audio.getByRole('radio', { name: /Data saver/ }).check();
	await expect.poll(() => puts.length).toBe(1);
	await audio.getByRole('switch', { name: 'Mono audio' }).click();
	await expect.poll(() => puts.length).toBe(2);
	await page.reload();
	await expect(audio.getByRole('radio', { name: /Data saver/ })).toBeChecked();
	await expect(audio.getByRole('switch', { name: 'Mono audio' })).toHaveAttribute('aria-checked', 'true');
	expect(puts).toEqual([{ streaming_quality: 'data_saver' }, { mono_audio: true }]);
});

for (const width of [360, 700, 1280]) {
	test(`account pages fit a ${width}px window`, async ({ page }) => {
		await mockAccount(page);
		await page.setViewportSize({ width, height: 900 });
		for (const path of ['/account/profile', '/account/notifications', '/account/privacy']) {
			await page.goto(path);
			await expect(page.getByRole('heading', { level: 1 })).toBeVisible();
			expect(await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth)).toBe(true);
		}
	});
}

for (const [path, name, subject] of [
	['/settings', 'Mono audio', 'this setting'],
	['/settings', 'Show songs we don’t have yet', 'this setting'],
	['/account/notifications', 'News about NNTune', 'this choice'],
	['/account/privacy', 'Tailored recommendations', 'this setting'],
	['/account/profile', 'Save', 'your profile']
] as const) {
	test(`${name} shows the refused save while settings cannot reload`, async ({ page }) => {
		await mockAccount(page);
		await page.route('**/v1/me/likes/session', (route) => route.fulfill({ status: 503, json: {} }));
		let refused = false;
		await page.route('**/v1/me/settings', async (route) => {
			if (route.request().method() === 'PUT') {
				expect(await route.request().headerValue('x-nntune-session-binding')).toBeNull();
				refused = true;
				return route.fulfill({ status: 412, json: {} });
			}
			return refused ? route.fulfill({ status: 503, json: {} }) : route.fallback();
		});
		await page.goto(path);
		const control = page.getByRole(name === 'Save' ? 'button' : 'switch', { name, exact: true });
		await Promise.all([
			page.waitForResponse((response) => response.url().endsWith('/v1/me/settings') && response.status() === 503),
			control.click()
		]);
		await expect(page.getByText(`We couldn’t save ${subject}. Reload this page and try again.`, { exact: true })).toBeVisible();
	});
}
