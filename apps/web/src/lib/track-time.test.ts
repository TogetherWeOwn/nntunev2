import { describe, expect, it } from 'vitest';
import * as format from './format';

type TrackTime = { elapsed: string; remaining: string | null; duration: string | null };
const deriveTrackTime = (format as unknown as {
	deriveTrackTime?: (currentTime: number, duration: number) => TrackTime;
}).deriveTrackTime;

describe('TRACK-TIME finite media-time derivation', () => {
	const cases: [string, number, number, TrackTime][] = [
		['TT-U01 ordinary fractional elapsed', 61.9, 240, { elapsed: '1:01', remaining: '2:58', duration: '4:00' }],
		['TT-U02 hour-long track', 3661.9, 7322, { elapsed: '1:01:01', remaining: '1:01:00', duration: '2:02:02' }],
		['TT-U03 below hour boundary', 3599.9, 3600, { elapsed: '59:59', remaining: '0:00', duration: '1:00:00' }],
		['TT-U04 at hour boundary', 3600, 7200, { elapsed: '1:00:00', remaining: '1:00:00', duration: '2:00:00' }],
		['TT-U05 negative elapsed clamps', -20.5, 240, { elapsed: '0:00', remaining: '4:00', duration: '4:00' }],
		['TT-U06 overrun clamps', 241, 240, { elapsed: '4:00', remaining: '0:00', duration: '4:00' }],
		['TT-U07 real zero duration', 20, 0, { elapsed: '0:00', remaining: '0:00', duration: '0:00' }],
		['TT-U08 unknown NaN duration', 61.9, NaN, { elapsed: '1:01', remaining: null, duration: null }],
		['TT-U09 infinite duration', 61, Infinity, { elapsed: '1:01', remaining: null, duration: null }],
		['TT-U10 negative infinite duration', 61, -Infinity, { elapsed: '1:01', remaining: null, duration: null }],
		['TT-U11 negative duration', 61, -1, { elapsed: '1:01', remaining: null, duration: null }],
		['TT-U12 NaN elapsed', NaN, 240, { elapsed: '0:00', remaining: '4:00', duration: '4:00' }],
		['TT-U13 infinite elapsed', Infinity, 240, { elapsed: '0:00', remaining: '4:00', duration: '4:00' }],
		['TT-U14 negative infinite elapsed', -Infinity, 240, { elapsed: '0:00', remaining: '4:00', duration: '4:00' }],
		['TT-U15 both unknown', NaN, NaN, { elapsed: '0:00', remaining: null, duration: null }],
		['TT-U16 floor after subtracting fractions', 0.1, 60.9, { elapsed: '0:00', remaining: '1:00', duration: '1:00' }],
		['TT-U17 fractional overrun', 60.95, 60.9, { elapsed: '1:00', remaining: '0:00', duration: '1:00' }],
		['TT-U18 fractional finite duration', 0, 0.9, { elapsed: '0:00', remaining: '0:00', duration: '0:00' }]
	];

	it.each(cases)('%s', (_id, currentTime, duration, expected) => {
		expect(deriveTrackTime?.(currentTime, duration)).toEqual(expected);
	});
});
