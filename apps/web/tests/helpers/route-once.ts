import type { BrowserContext, Page, Route } from '@playwright/test';

/**
 * Answers the next matching request only. The route stays and lets later requests through. Playwright's own `times: 1`
 * removes it, and when no other route is left, a reply that arrives at that moment can stay hidden from the test.
 */
export function routeOnce(on: Page | BrowserContext, url: string | RegExp | ((url: URL) => boolean), answer: (route: Route) => unknown) {
	let used = false;
	return on.route(url, (route) => {
		if (used) return route.fallback();
		used = true;
		return answer(route);
	});
}
