import { expect, test, type Page } from '@playwright/test';

const open = async (page: Page, path: string) => {
	await page.goto(path);
	await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
};

const openMenu = async (page: Page) => {
	await page.getByRole('button', { name: 'Account menu' }).click();
	return page.getByRole('menu');
};

test('account menu offers install, shortcuts, help and support', async ({ page }) => {
	await open(page, '/settings');
	const menu = await openMenu(page);
	await expect(menu.getByRole('menuitem', { name: 'Install app' })).toHaveAttribute('href', '/install');
	await expect(menu.getByRole('menuitem', { name: 'Keyboard shortcuts' })).toHaveAttribute('href', '/settings');
	await expect(menu.getByRole('menuitem', { name: 'Help' })).toHaveAttribute('href', /^https:\/\/github\.com\/TogetherWeOwn\/nntunev2\//);
	await expect(menu.getByRole('menuitem', { name: 'Support' })).toHaveAttribute('href', 'mailto:support@nntune.com');
});

test('Keyboard shortcuts opens the dialog every time, from any page', async ({ page }) => {
	await open(page, '/install');
	for (let visit = 0; visit < 2; visit++) {
		await (await openMenu(page)).getByRole('menuitem', { name: 'Keyboard shortcuts' }).click();
		await expect(page).toHaveURL(/\/settings$/);
		await expect(page.getByTestId('shortcuts-dialog')).toBeVisible();
		await page.getByTestId('shortcuts-close').click();
		await expect(page.getByTestId('shortcuts-dialog')).toHaveCount(0);
	}
});

test('Install app runs the browser prompt when one was offered, else shows manual steps', async ({ page }) => {
	await open(page, '/install');
	await expect(page.getByText('Safari on Mac')).toBeVisible();
	await page.evaluate(() => {
		const offer = Object.assign(new Event('beforeinstallprompt', { cancelable: true }), {
			prompt: () => { (window as unknown as { prompted: boolean }).prompted = true; return Promise.resolve(); },
			userChoice: Promise.resolve({ outcome: 'accepted' })
		});
		window.dispatchEvent(offer);
	});
	await page.getByRole('button', { name: 'Install app' }).click();
	await expect.poll(() => page.evaluate(() => (window as unknown as { prompted?: boolean }).prompted)).toBe(true);
});

test('language and explicit-content choices stay on this browser', async ({ page }) => {
	await open(page, '/settings');
	await page.getByLabel('Display language').selectOption('es');
	await expect(page.getByRole('heading', { name: 'Ajustes', level: 1 })).toBeVisible();
	await page.getByRole('switch', { name: 'Permitir contenido explícito' }).click();
	await page.reload();
	await expect(page.locator('html')).toHaveAttribute('data-hydrated', '');
	await expect(page.getByRole('switch', { name: 'Permitir contenido explícito' })).toHaveAttribute('aria-checked', 'false');
	await expect((await openMenu(page)).getByRole('menuitem', { name: 'Cuenta' })).toBeVisible();
});
