import { describe, expect, it } from 'vitest';
import { countryName, creditGroups, formatPartialDate, releaseFacts } from './TrackCredits.svelte';
import type { ReleaseInfo, TrackCredits } from './client.js';

const MBID = (n: number) => `00000000-0000-4000-8000-${String(n).padStart(12, '0')}`;

describe('formatPartialDate', () => {
	it('keeps the precision MusicBrainz has', () => {
		expect(formatPartialDate('1997')).toBe('1997');
		expect(formatPartialDate('1973-03')).toBe('March 1973');
		expect(formatPartialDate('1973-03-01')).toBe('March 1, 1973');
		expect(formatPartialDate(null)).toBeNull();
	});
});

describe('countryName', () => {
	it('names MusicBrainz special areas and ISO codes', () => {
		expect(countryName('XW')).toBe('Worldwide');
		expect(countryName('XE')).toBe('Europe');
		expect(countryName('GB')).toBe('United Kingdom');
		expect(countryName(null)).toBeNull();
	});
});

describe('creditGroups', () => {
	const credits: TrackCredits = {
		recording_mbid: MBID(1),
		roles: [
			{ role: 'producer', people: [{ artist: { mbid: MBID(2), name: 'Nigel' }, detail: null }] },
			{ role: 'instrument', people: [{ artist: { mbid: MBID(3), name: 'Jonny' }, detail: 'guitar' }] },
			{ role: 'mix', people: [{ artist: { mbid: MBID(2), name: 'Nigel' }, detail: null }] }
		],
		works: [{ mbid: MBID(9), name: 'Song', type: 'Song', writers: [
			{ role: 'composer', artist: { mbid: MBID(4), name: 'Thom' } }, { role: 'lyricist', artist: { mbid: MBID(4), name: 'Thom' } }
		] }]
	};

	it('groups people once with their roles, in reading order', () => {
		expect(creditGroups(credits)).toEqual([
			{ title: 'Performers', people: [{ mbid: MBID(3), name: 'Jonny', note: 'Guitar' }] },
			{ title: 'Written by', people: [{ mbid: MBID(4), name: 'Thom', note: 'Composer, Lyricist' }] },
			{ title: 'Produced by', people: [{ mbid: MBID(2), name: 'Nigel', note: null }] },
			{ title: 'Engineering', people: [{ mbid: MBID(2), name: 'Nigel', note: 'Mixing' }] }
		]);
	});

	it('is empty when nothing is credited', () => {
		expect(creditGroups(null)).toEqual([]);
	});
});

describe('releaseFacts', () => {
	const info: ReleaseInfo = {
		release_group: { mbid: MBID(1), primary_type: 'Album', secondary_types: [], first_release_date: '1997', first_release_sort: '1997-01-01' },
		release: { mbid: MBID(2), date: '1997-05-21', country: 'GB', labels: [{ mbid: MBID(3), name: 'Parlophone', catalogue_number: 'PRL2-552294' }] },
		genres: []
	};

	it('shows date, country, label with its catalogue number, and a phonographic line', () => {
		expect(releaseFacts(info)).toEqual({
			date: 'May 21, 1997', country: 'United Kingdom',
			labels: [{ name: 'Parlophone', catalogueNumber: 'PRL2-552294' }], phonographic: '℗ 1997 Parlophone'
		});
	});

	it('has no footer when the mirror knows nothing', () => {
		expect(releaseFacts(null)).toBeNull();
		expect(releaseFacts({ ...info, release: null, release_group: { ...info.release_group, first_release_date: null } })).toBeNull();
	});
});
