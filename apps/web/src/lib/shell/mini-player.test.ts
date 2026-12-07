import { afterEach, describe, expect, it } from 'vitest';
import {
	clearMiniPlayerHint,
	onMiniPlayerHint,
	readMiniPlayerHint,
	setMiniPlayerHint,
	type MiniPlayerHint
} from './mini-player.js';

const HINT: MiniPlayerHint = { trackId: 'track-1', title: 'Harbor Song', artist: 'Echo' };

afterEach(() => {
	clearMiniPlayerHint();
});

describe('mini-player hint', () => {

	it('a throwing listener breaks nothing', () => {
		const seen: Array<MiniPlayerHint | null> = [];
		onMiniPlayerHint(() => {
			throw new Error('listener boom');
		});
		onMiniPlayerHint((hint) => seen.push(hint));
		setMiniPlayerHint(HINT);
		expect(readMiniPlayerHint()).toEqual(HINT);
		expect(seen).toEqual([null, HINT]);
	});
});
