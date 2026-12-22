import { describe, expect, it } from 'vitest';
import { ICON_NAMES } from './icons.js';
import { DESIGN_STRINGS_EN } from './strings.js';

describe('design strings: key coverage', () => {

	it('values carry no tracker or host references', () => {
		for (const [key, value] of Object.entries(DESIGN_STRINGS_EN)) {
			expect(value, `${key} has no internal reference`).not.toMatch(/TOG-\d|\/issues\/|\/agents\/|agent:\/\/|https?:\/\//i);
		}
	});
});
