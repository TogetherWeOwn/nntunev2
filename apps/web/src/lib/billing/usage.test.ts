import { describe, expect, it } from 'vitest';
import { getPlan, type Plan } from './plans';
import { evaluateUsage, remainingStreamMinutes } from './usage';

const plus = getPlan('plus')!;

/**
 * Synthetic cap chosen so every boundary is an exact integer:
 * stream cap = 10h = 36000s (soft at 28800s).
 */
const exact = {
	id: 'test-exact',
	name: 'Test',
	priceCents: 0,
	streamHoursMonth: 10,
	maxConcurrentStreams: 1,
	selectable: true,
	blurb: ''
} satisfies Plan;

const STREAM_CAP = 10 * 3600;
const SOFT_STREAM = Math.round(STREAM_CAP * 0.8);

describe('evaluateUsage', () => {
	it('nudges softly at 80%+ of stream hours with the next tier as upgrade', () => {
		const s = evaluateUsage(plus, { streamSecondsMonth: 85 * 3600 });
		expect(s.state).toBe('soft');
		expect(s.upgradeTo).toBe('pro');
		expect(s.headline).toContain('85%');
	});

	it('soft threshold: just below 80% is ok, at 80% is soft', () => {
		const okState = evaluateUsage(exact, { streamSecondsMonth: SOFT_STREAM - 1 });
		expect(okState.state).toBe('ok');
		expect(okState.streamHardCapped).toBe(false);

		const softState = evaluateUsage(exact, { streamSecondsMonth: SOFT_STREAM });
		expect(softState.state).toBe('soft');
		expect(softState.streamHardCapped).toBe(false);
		expect(softState.streamFraction).toBeCloseTo(0.8);
	});

	it('hard cap: cap-1 second is soft, at cap is hard', () => {
		const near = evaluateUsage(exact, { streamSecondsMonth: STREAM_CAP - 1 });
		expect(near.streamHardCapped).toBe(false);
		expect(near.state).toBe('soft');

		const capped = evaluateUsage(exact, { streamSecondsMonth: STREAM_CAP });
		expect(capped.streamHardCapped).toBe(true);
		expect(capped.state).toBe('hard');
	});

	it('a 0-hour plan (reserved free row) is at cap by definition', () => {
		const free = getPlan('free')!;
		const s = evaluateUsage(free, { streamSecondsMonth: 0 });
		expect(s.state).toBe('hard');
		expect(s.streamHardCapped).toBe(true);
	});

	it('has no upgrade left at the top tier, hard or soft', () => {
		const top = getPlan('max')!;
		const hard = evaluateUsage(top, { streamSecondsMonth: 751 * 3600 });
		expect(hard.state).toBe('hard');
		expect(hard.upgradeTo).toBeNull();

		const soft = evaluateUsage(top, { streamSecondsMonth: 700 * 3600 });
		expect(soft.state).toBe('soft');
		expect(soft.upgradeTo).toBeNull();
		expect(soft.detail).toBe('Heads up before you reach the cap.');
	});
});

describe('remainingStreamMinutes', () => {
	it('floors at zero past the cap', () => {
		expect(remainingStreamMinutes(plus, 0)).toBe(6000);
		expect(remainingStreamMinutes(plus, 100 * 3600 + 5000)).toBe(0);
	});
});
