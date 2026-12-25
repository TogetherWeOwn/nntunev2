import { describe, expect, it, vi } from 'vitest';
import { createTestListener } from '../listener/testing.js';
import { parseDaylist, readDaylist } from './daylist.js';

const A = '11111111-1111-4111-8111-111111111111';
const B = '22222222-2222-4222-8222-222222222222';

describe('daylist', () => {
	it('keeps playable rows, drops bad ones and falls back to a plain title', () => {
		const list = parseDaylist({
			slot: '2026-12-09-morning', part: 'morning', subtitle: 'Aurora and more', reason: null,
			tracks: [{ mbid: A, title: 'Drift', available: true, track_id: B }, { mbid: B, title: 'Gone', available: false }, { mbid: 'bad', title: 'Bad', available: true }, null]
		});
		expect(list.title).toBe('Daylist');
		expect(list.tracks.map((row) => row.mbid)).toEqual([A]);
		expect(parseDaylist({ tracks: 'x', reason: 'no_history' })).toMatchObject({ tracks: [], reason: 'no_history', slot: '' });
		expect(() => parseDaylist([])).toThrow('Invalid daylist');
	});

	it('sends the UTC offset and refuses one the API would reject', async () => {
		const get = vi.fn().mockResolvedValue({ title: 'Wednesday morning', tracks: [] });
		const { owner } = createTestListener({ get });
		const signal = new AbortController().signal;
		await readDaylist(owner, -300, signal);
		expect(get).toHaveBeenCalledWith('/v1/me/daylist?utc_offset=-300', undefined, signal);
		await expect(readDaylist(owner, 900, signal)).rejects.toThrow('Invalid UTC offset');
	});
});
