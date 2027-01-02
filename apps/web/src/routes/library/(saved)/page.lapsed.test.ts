import { render } from 'svelte/server';
import { beforeEach, expect, test, vi } from 'vitest';
import { toPaywallModel } from '#lib/billing/planLimit.js';
import contractRaw from '../../../../../../workers/api/tests/fixtures/api-web-contract.json?raw';

const store = vi.hoisted(() => ({ state: { kind: 'loaded', playlists: [], folders: [] }, playlists: [], folders: [], paywall: null as unknown, get: () => undefined, load: async () => {} }));
vi.mock('$app/state', () => ({ page: { url: new URL('https://example.test/library') } }));
vi.mock('#lib/library/member-playlists.svelte.js', () => ({ memberPlaylists: store }));
vi.mock('#lib/library/playlist-menu.js', () => ({ createFolder() {}, createPlaylistAndOpen() {}, folderActions: () => [], playlistActions: () => [] }));

const page = async () => render((await import('./+page.svelte')).default, { props: { data: { shellSidebar: null, shellSearch: null, shellPlayer: null, unresolvedAlbum: false }, params: {} } }).body;
beforeEach(() => { store.paywall = null; });

test('a member whose plan has ended reads that the library is paused, not that nothing was saved', async () => {
	const { status, body } = (JSON.parse(contractRaw) as { refusals: Record<string, { status: number; body: unknown }> }).refusals['lapsed']!;
	store.paywall = toPaywallModel({ status, headers: new Headers(), body });
	const html = await page();
	expect(html).toContain('Your subscription has lapsed');
	expect(html).toContain('href="/account/billing"');
	expect(html).not.toContain('Save something to start your library');
});

test('a member who has saved nothing yet is still invited to start', async () => {
	expect(await page()).toContain('Save something to start your library');
});
