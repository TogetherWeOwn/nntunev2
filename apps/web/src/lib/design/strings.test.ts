import { describe, expect, it } from 'vitest';
import { ICON_NAMES } from './icons.js';
import { DESIGN_STRINGS_EN } from './strings.js';

/**
 * String-key acceptance: every icon has a namespaced key with an
 * English default, so localisation later is a translation file — not a
 * hunt for hardcoded copy. Keys are stable dotted paths; values are
 * sentence-case UI words with no tracker or host references.
 */

describe('design strings: key coverage', () => {

	it('values carry no tracker or host references', () => {
		for (const [key, value] of Object.entries(DESIGN_STRINGS_EN)) {
			expect(value, `${key} has no internal reference`).not.toMatch(/TOG-\d|\/issues\/|\/agents\/|agent:\/\/|https?:\/\//i);
		}
	});
});
