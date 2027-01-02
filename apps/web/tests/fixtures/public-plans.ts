import type { Page } from '@playwright/test';

// /pricing renders only what /v1/plans returns, so specs that open it serve the public plans.
export const PUBLIC_PLANS = [
	{ id: 'plus', priceCents: 800, streamHoursMonth: 100, maxConcurrentStreams: 1, selectable: true },
	{ id: 'pro', priceCents: 1500, streamHoursMonth: 300, maxConcurrentStreams: 1, selectable: true },
	{ id: 'max', priceCents: 2500, streamHoursMonth: 750, maxConcurrentStreams: 1, selectable: true }
];

export async function servePublicPlans(page: Page, plans: unknown[] = PUBLIC_PLANS): Promise<void> {
	await page.route('**/v1/plans', (route) => route.fulfill({ json: { plans } }));
}
