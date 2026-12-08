import { expect, type Locator, type Page } from '@playwright/test';

/** Queues one song from its row menu, then shows the queue beside the page. */
export async function queueSong(row: Locator): Promise<void> {
	await row.getByTestId('track-more').click();
	const page = row.page();
	await page.getByRole('menuitem', { name: 'Add to queue', exact: true }).click();
	await openQueue(page);
}

/** The shell queue starts closed after every load; phones use /queue instead. */
export async function openQueue(page: Page): Promise<void> {
	if ((page.viewportSize()?.width ?? 0) < 800) return;
	const toggle = page.locator('#nt-player-queue');
	if (await toggle.getAttribute('aria-pressed') !== 'true') await toggle.click();
}

/** Runs an entry of the page's ⋯ menu, e.g. "Refresh" or "Add all to queue". */
export async function pageAction(page: Page, name: string): Promise<void> {
	await page.getByRole('main').getByRole('button', { name: 'More options', exact: true }).click();
	await page.getByRole('menuitem', { name, exact: true }).click();
}

/** The player bar's repeat button cycles off, queue, one. */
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

/** Queue row controls only take space while the row is hovered or focused. */
export async function queueClick(button: Locator): Promise<void> {
	await button.locator('xpath=ancestor::*[@data-testid="queue-item"]').hover();
	await button.click();
}

export function nextButton(page: Page): Locator {
	return page.getByRole('region', { name: 'Player', exact: true }).getByRole('button', { name: 'Next track', exact: true });
}

/** A client-side visit to New on NNTune, which the shell does not link to yet. */
export async function visitNewSongs(page: Page): Promise<void> {
	await page.getByRole('main').evaluate((main) => {
		const link = Object.assign(document.createElement('a'), { href: '/library/tracks', textContent: 'Visit new songs' });
		main.append(link);
	});
	await page.getByRole('link', { name: 'Visit new songs', exact: true }).click();
}
