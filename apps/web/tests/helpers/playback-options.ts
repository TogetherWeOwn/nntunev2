import { expect, type Page } from '@playwright/test';

export async function openPlaybackOptions(page: Page) {
	const panel = page.getByRole('group', { name: 'Playback options', exact: true });
	if (!(await panel.isVisible())) await page.getByRole('button', { name: 'Playback options', exact: true }).click();
	await expect(panel).toBeVisible();
	return panel;
}

export async function closePlaybackOptions(page: Page) {
	const panel = page.getByRole('group', { name: 'Playback options', exact: true });
	if (!(await panel.isVisible())) return;
	await page.keyboard.press('Escape');
	await expect(panel).toBeHidden();
}
