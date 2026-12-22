import { describe, expect, it } from 'vitest';
import {
	buildShareQuery,
	parseTimestampParam,
	resolveShareTarget
} from './shareTimestamp.js';

const CATALOGUE = ['demo-track', 'second-signal', 'third-light'];

describe('timestamp param parsing', () => {

	it.each([
		['1:30', 90],
		['01:30', 90],
		['10:00', 600],
		['0:05', 5]
	])('parses clock form %s as %s seconds', (input, expected) => {
		expect(parseTimestampParam(input)).toBe(expected);
	});

	it('trims surrounding whitespace', () => {
		expect(parseTimestampParam('  90  ')).toBe(90);
		expect(parseTimestampParam(' 1:30 ')).toBe(90);
	});

	it.each([
		[null],
		[undefined],
		[''],
		['   '],
		['abc'],
		['-5'],
		['-1:30'],
		['NaN'],
		['Infinity'],
		['1:99'],
		['1:60'],
		['1:2:3:4'],
		['1:'],
		[':30'],
		['1::30'],
		['1:3x'],
		['1.5:30'],
		['01:02:99']
	])('rejects %s as null', (input) => {
		expect(parseTimestampParam(input)).toBeNull();
	});
});

describe('share target resolution', () => {
	it('resolves a known track with a plain-seconds timestamp', () => {
		expect(resolveShareTarget({ track: 'second-signal', t: '90' }, CATALOGUE)).toEqual({
			trackId: 'second-signal',
			seconds: 90
		});
	});

	it.each([[null], [''], ['unknown-track'], [' Demo-Track ']])(
		'returns null for unresolvable track %s even with a valid t',
		(track) => {
			expect(resolveShareTarget({ track, t: '90' }, CATALOGUE)).toBeNull();
		}
	);
});

describe('share query building', () => {
	it('renders track and floored seconds', () => {
		expect(buildShareQuery('demo-track', 90)).toBe('track=demo-track&t=90');
		expect(buildShareQuery('second-signal', 90.9)).toBe('track=second-signal&t=90');
		expect(buildShareQuery('demo-track', 0)).toBe('track=demo-track&t=0');
	});

	it.each([[''], ['  ']])('throws RangeError for blank track id %s', (trackId) => {
		expect(() => buildShareQuery(trackId, 10)).toThrow(RangeError);
	});

	it.each([[Number.NaN], [Number.POSITIVE_INFINITY], [-1]])(
		'throws RangeError for seconds %s',
		(seconds) => {
			expect(() => buildShareQuery('demo-track', seconds)).toThrow(RangeError);
		}
	);
});
