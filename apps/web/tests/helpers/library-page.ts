import { expect, type Locator, type Page } from '@playwright/test';

export async function queueSong(row: Locator): Promise<void> {
	await row.getByTestId('track-more').click();
	const page = row.page();
	await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
	await openQueue(page);
}

export async function openQueue(page: Page): Promise<void> {
	if ((page.viewportSize()?.width ?? 0) < 800) return;
	const toggle = page.locator('#nt-player-queue');
	if (await toggle.getAttribute('aria-pressed') !== 'true') await toggle.click();
}

export async function pageAction(page: Page, name: string): Promise<void> {
	await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name, exact: true }).click();
}

export async function setRepeat(page: Page, mode: 'off' | 'queue' | 'one'): Promise<void> {
	const button = page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Repeat playback', exact: true });
	for (let step = 0; step < 3 && await repeatMode(button) !== mode; step++) await button.click();
	await expectRepeat(page, mode);
}

async function repeatMode(button: Locator): Promise<'off' | 'queue' | 'one'> {
	if (await button.getAttribute('aria-pressed') !== 'true') return 'off';
	return await button.getAttribute('title') === 'Repeat track' ? 'one' : 'queue';
}

export async function expectRepeat(page: Page, mode: 'off' | 'queue' | 'one'): Promise<void> {
	const button = page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Repeat playback', exact: true });
	await expect.poll(() => repeatMode(button)).toBe(mode);
}

export async function queueClick(button: Locator): Promise<void> {
	await button.locator('xpath=ancestor::*[@data-testid="queue-item"]').hover();
	await button.click();
}

export function nextButton(page: Page): Locator {
	return page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Next track', exact: true });
}

export async function visitNewSongs(page: Page): Promise<void> {
	await page.getByRole('main').evaluate((main) => {
		const link = Object.assign(document.createElement('a'), { href: '/library/tracks', textContent: 'Visit new songs' });
		main.append(link);
	});
	await page.getByRole('link', { name: 'Visit new songs', exact: true }).click();
}
