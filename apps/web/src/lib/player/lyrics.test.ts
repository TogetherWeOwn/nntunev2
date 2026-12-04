import { describe, expect, it } from 'vitest';
import { activeLyricIndex, normalizeLyrics } from './lyrics.js';

const trackId = 'c0ddcdda-1f93-4a55-9f08-77cf932eb00e';
const plain = { track_id: trackId, source: 'LRCLIB', fetched_at: '2026-12-04T23:30:00Z', synced: null, instrumental: false, plain: 'First\nSecond' };

describe('lyrics API results', () => {
	it('accepts plain text and honors instrumental results', () => {
		expect(normalizeLyrics(trackId, plain)).toEqual({ lines: [], instrumental: false, plain: plain.plain });
		expect(normalizeLyrics(trackId, { ...plain, instrumental: true })).toEqual({
			lines: [], instrumental: true, plain: null
		});
	});

	it('rejects a result for another track and malformed timing', () => {
		expect(normalizeLyrics(trackId, { ...plain, track_id: 'stale' })).toBeNull();
		expect(normalizeLyrics(trackId, { ...plain, synced: [{ t_ms: -1, text: 'Wrong' }] })).toBeNull();
	});

	it('changes the highlight at cue time and clears it during an instrumental break', () => {
		const lyrics = normalizeLyrics(trackId, { ...plain, synced: [
			{ t_ms: 2000, text: 'First' }, { t_ms: 2750, text: '' }, { t_ms: 4000, text: 'Second' }
		] });
		expect(lyrics).not.toBeNull();
		const lines = lyrics!.lines;
		const active = (ms: number) => lines[activeLyricIndex(lines, ms)]?.text;
		expect([active(1999), active(2000), active(2750), active(4400), active(2150)]).toEqual([
			undefined, 'First', '', 'Second', 'First'
		]);
	});
});
