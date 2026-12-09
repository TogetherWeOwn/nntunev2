import { expect, type Page } from '@playwright/test';

/** Opens the player bar's Playback options menu (desktop and tablet) and returns its panel. */
export async function openPlaybackOptions(page: Page) {
	const panel = page.getByRole('group', { name: 'Playback options', exact: true });
	if (!(await panel.isVisible())) await page.getByRole('button', { name: 'Playback options', exact: true }).click();
	await expect(panel).toBeVisible();
	return panel;
}

/** The open menu floats over the right edge of the page, so close it before clicking the page behind it. */
export async function closePlaybackOptions(page: Page) {
	const panel = page.getByRole('group', { name: 'Playback options', exact: true });
	if (!(await panel.isVisible())) return;
	await page.keyboard.press('Escape');
	await expect(panel).toBeHidden();
}
