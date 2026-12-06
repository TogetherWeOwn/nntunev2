import { describe, expect, it } from 'vitest';
import { actionForKey } from './shortcuts.js';

/**
 * Acceptance-owned (SHUFREP-KEYS): `s` shuffles upcoming, `r` cycles repeat.
 * Builder continues this test-only branch; do not edit these assertions to get GREEN.
 *
 * Run from repo root:
 * pnpm --dir apps/web test src/lib/player/shortcuts.shufrep-keys.acceptance.test.ts
 * Browser companion: apps/web/tests/shufrep-keys.spec.ts (mocked demo browser).
 *
 * Contract: actionForKey('s') === 'shuffle-upcoming' and actionForKey('r') ===
 * 'cycle-repeat', matched case-insensitively like every other letter binding.
 * SHORTCUT_ROWS gains one row per key (labels naming shuffle / repeat) while
 * keeping all eight existing rows. The page reuses its existing guarded
 * shortcut path (typing-target + modal guards — no new guard semantics), so
 * guard behavior is pinned in the browser companion, not here.
 *
 * Baseline RED is a failing assertion on the returned action or the row list,
 * never a missing import: both names already exist on current main. SHUFREP-Uxx
 * fail pre-implementation; SHUFREP-C01 is a GREEN control pinning the existing
 * map against remaps (the sibling `0` RESTART lane stays deliberately unpinned).
 */

/** Widen the action union so the new bindings typecheck pre-implementation. */
function actionOf(key: string): unknown {
	return actionForKey(key);
}

describe('shufrep-keys action bindings', () => {
	it('SHUFREP-U01 maps s to the shuffle-upcoming action', () => {
		expect(actionOf('s')).toBe('shuffle-upcoming');
	});

	it('SHUFREP-U02 maps r to the cycle-repeat action, distinct from shuffle', () => {
		expect(actionOf('r')).toBe('cycle-repeat');
		expect(actionOf('r')).not.toBe(actionOf('s'));
	});
});
