import { describe, expect, it } from 'vitest';
import {  resolveShareTarget } from '../player/shareTimestamp.js';

/** Library-shaped ids (never the demo catalogue): reuse must be id-agnostic. */
const LIBRARY_IDS = ['share-coral', 'share-pine', 'share-ember'];

describe('reused helper contract with library-shaped ids (controls: pass now, must stay green)', () => {

	it('LIBSHARE-U10 resolveShareTarget is never partial against loaded ids', () => {
		expect(resolveShareTarget({ track: 'share-pine', t: '1:30' }, LIBRARY_IDS)).toEqual({
			trackId: 'share-pine',
			seconds: 90
		});
		// Fractional input keeps its fraction on open (demo inbound parity).
		expect(resolveShareTarget({ track: 'share-pine', t: '77.8' }, LIBRARY_IDS)).toEqual({
			trackId: 'share-pine',
			seconds: 77.8
		});
		// Unknown ids never resolve, even with a valid t — including ids from
		// outside the loaded library (demo catalogue, other accounts).
		for (const track of [null, '', 'no-such-track', 'demo-track', ' Share-Pine ']) {
			expect(resolveShareTarget({ track, t: '90' }, LIBRARY_IDS)).toBeNull();
		}
		// Unparsable or missing t never resolves, even with a valid track.
		for (const t of [null, '', 'soon', '-3']) {
			expect(resolveShareTarget({ track: 'share-coral', t }, LIBRARY_IDS)).toBeNull();
		}
		expect(resolveShareTarget({ track: 'share-coral', t: '90' }, [])).toBeNull();
	});
});
