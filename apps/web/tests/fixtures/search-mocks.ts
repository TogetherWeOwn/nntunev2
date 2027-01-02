import type { Page } from '@playwright/test';
import { installApprovedDesignFixture } from './approved-design.js';
import { albums, artists, catalogueSessionBinding, installCatalogueMocks } from './catalogue-mocks.js';

export const authContext = 'approved-design-fixture';

/** A signed-in member whose library holds the fixture albums and artists, plus the catalogue routes. */
export async function installSearchMocks(page: Page, options: { library?: boolean; recent?: string[] } = {}): Promise<void> {
	const { library = true, recent = [] } = options;
	await installApprovedDesignFixture(page, catalogueSessionBinding);
	await installCatalogueMocks(page);
	await page.addInitScript(({ key, recent }) => localStorage.setItem(key, JSON.stringify(recent)), { key: `nntune.library.recent-finds.v1.${authContext}`, recent });
	await page.route('**/v1/releases', (route) => route.fulfill({ json: library
		? albums.map((row) => ({ mbid: row.release_mbid, title: row.title, release_type: 'Album', artist: row.artist, art_url: `/v1/releases/${row.release_mbid}/art` }))
		: [] }));
	await page.route('**/v1/artists', (route) => route.fulfill({ json: library
		? artists.map((row) => ({ mbid: row.mbid, name: row.name, image_url: `/v1/artists/${row.mbid}/image` }))
		: [] }));
}
