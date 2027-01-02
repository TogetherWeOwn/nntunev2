import { PRIVATE_MUSIC } from '../../e2e/helpers/private-music-journey.js';
import type { BrowserContext } from './playwright.ts';
import type { AccountId, FaultMode, JourneyMap, WriteEvent } from './model.ts';
import { createSyntheticLibraryRouter, SESSION_BINDING_HEADER } from './synthetic-api-core.ts';

export interface SyntheticApiHandle {
	readonly writes: readonly WriteEvent[];
	readonly unexpectedRequests: readonly string[];
	readonly likedIdsFor: (accountId: AccountId) => string[];
}

export async function wireSyntheticLibraryApi(
	context: BrowserContext,
	origin: string,
	map: JourneyMap,
	fault: FaultMode = { kind: 'none' }
): Promise<SyntheticApiHandle> {
	const router = createSyntheticLibraryRouter(origin, map, fault, PRIVATE_MUSIC.library.api);

	await context.route('**/*', async (route) => {
		const request = route.request();
		let jsonBody: unknown = null;
		if (request.method() === 'POST' && request.postData()) {
			try {
				jsonBody = request.postDataJSON();
			} catch {
				jsonBody = null;
			}
		}
		const decision = router.handle({
			url: request.url(),
			method: request.method(),
			resourceType: request.resourceType(),
			cookieHeader: await request.headerValue('cookie'),
			bindingHeader: await request.headerValue(SESSION_BINDING_HEADER),
			jsonBody
		});
		if (decision.action === 'continue') return route.continue();
		if (decision.action === 'abort') return route.abort();
		return route.fulfill({
			status: decision.status,
			...(decision.headers ? { headers: decision.headers } : {}),
			...(decision.json !== undefined ? { json: decision.json } : {})
		});
	});

	return {
		writes: router.writes,
		unexpectedRequests: router.unexpectedRequests,
		likedIdsFor: router.likedIdsFor
	};
}
