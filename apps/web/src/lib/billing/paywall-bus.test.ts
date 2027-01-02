import { afterEach, expect, test, vi } from 'vitest';
import { onPaywall, paywallFromResponse, withdrawPaywall } from './planLimit.js';
import { PLAYER_PAYWALL } from './paywall-bus.js';

afterEach(() => {
	withdrawPaywall();
	vi.unstubAllGlobals();
});

test.each([true, false])('a queued action prompt survives a piece refusal (buffered: %s) and recovery', (piecePlaying) => {
	vi.stubGlobal('window', {});
	const action = paywallFromResponse({ status: 402, headers: new Headers() });
	paywallFromResponse({ status: 429, headers: new Headers(), piecePlaying });
	withdrawPaywall(PLAYER_PAYWALL);

	const shown = vi.fn();
	onPaywall(shown)();
	expect(shown).toHaveBeenCalledExactlyOnceWith(action);
});

test('recovery withdraws a queued player prompt', () => {
	vi.stubGlobal('window', {});
	paywallFromResponse({ status: 429, headers: new Headers(), piecePlaying: false });
	withdrawPaywall(PLAYER_PAYWALL);

	const shown = vi.fn();
	onPaywall(shown)();
	expect(shown).not.toHaveBeenCalled();
});
