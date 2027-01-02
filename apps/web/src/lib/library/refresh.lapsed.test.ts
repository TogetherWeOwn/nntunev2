import { afterEach, describe, expect, it } from 'vitest';
import { onPaywall, type PaywallModel } from '../billing/planLimit.js';
import type { SnapshotStorage } from './cache.js';
import { createLibraryRefresher, LIBRARY_LAPSED_MESSAGE } from './refresh.js';

const storage = (): SnapshotStorage => {
	const values = new Map<string, string>();
	return { getItem: (k) => values.get(k) ?? null, setItem: (k, v) => void values.set(k, v), removeItem: (k) => void values.delete(k) };
};

let stop = () => {};
afterEach(() => stop());

describe('library read for a member whose plan has ended', () => {
	it('shows the billing paywall and says why, instead of a generic failure', async () => {
		const shown: PaywallModel[] = [];
		stop = onPaywall((model) => shown.push(model));
		const refresher = createLibraryRefresher({ sessionStorage: storage, invalidateLibraryCache: () => {}, timeoutMs: 5_000 });
		const body = { code: 'subscription_required', reason: 'lapsed', upgrade_url: '/pricing' };
		await refresher.refresh((async () => new Response(JSON.stringify(body), {
			status: 402, headers: { 'content-type': 'application/json' }
		})) as typeof fetch);

		expect(shown).toHaveLength(1);
		expect(shown[0]).toMatchObject({ status: 402, code: 'subscription_required', ctaHref: '/account/billing' });
		expect(refresher.state).toMatchObject({ loading: false, items: [], loadError: LIBRARY_LAPSED_MESSAGE });
		refresher.dispose();
	});
});
