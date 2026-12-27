import type { Expect, Page } from '@playwright/test';

export const discographyAlbumLinks = (page: Page) => page.locator('main article a.title[href^="/album/"]');

/**
 * Verifies discography list/filter/grid switching and ensures every discography card links to a distinct URL.
 */
export async function verifyArtistDiscography(page: Page, artistPath: string, expect: Expect): Promise<string[]> {
  await page.goto(`${artistPath}/discography`);
  const sort = page.getByRole('button', { name: 'Sort and view' });
  await sort.click();
  await page.getByRole('menuitemcheckbox', { name: 'List' }).click();
  await expect(page.locator('main article ol').first()).toBeVisible();
  const releaseType = page.getByRole('button', { name: /^Release type:/ });
  await releaseType.click();
  await page.getByRole('menuitemcheckbox', { name: 'Albums', exact: true }).click();
  await sort.click();
  await page.getByRole('menuitemcheckbox', { name: 'Grid' }).click();
  const links = discographyAlbumLinks(page);
  await expect(links.first()).toBeVisible();
  await releaseType.click();
  await page.getByRole('menuitemcheckbox', { name: 'All', exact: true }).click();
  await expect(page.getByRole('button', { name: 'Release type: All', exact: true })).toBeVisible();
  await expect(links.first()).toBeVisible();
  const hrefs = await links.evaluateAll((all) => all.map((a) => a.getAttribute('href') ?? ''));
  expect(new Set(hrefs).size).toBe(hrefs.length);
  return hrefs;
}
